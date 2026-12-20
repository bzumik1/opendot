mod common;

use bootctl::confirm::{SIGNATURE_BYTES, SIGNED_STATEMENT_BYTES};
use bootctl::control::Outcome;
use bootctl::mem::{MemStore, OpKind};
use bootctl::remote::{self, Error};
use bootctl::{
    BootReason, ConfirmError, Confirmer, ControlError, Controller, Ledger, Order, Reply,
    RunningSystem, Slot, Snapshot,
};
use common::{boot_id, build, controller_key, device_key, info, record, running};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

fn sockets() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let server = listener.accept().unwrap().0;
    for stream in [&client, &server] {
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
    }
    (client, server)
}

fn setup(name: &str) -> (Controller, Order, RunningSystem, MemStore) {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("remote-{name}"));
    let _ = std::fs::remove_file(&path);
    let mut controller = Controller::new(controller_key(), Ledger::create(&path).unwrap());
    let system = running(&info(Slot::B, BootReason::Trial, 7), &boot_id(2), build(2));
    let order = Order {
        device: device_key(1).verifying_key().to_bytes(),
        from_boot: boot_id(1),
        slot: Slot::B,
        seq: 7,
        build: *system.build(),
    };
    controller.begin(&order).unwrap();
    let raw = record(7, Slot::A, [build(1), build(2)]).encode().unwrap();
    (
        controller,
        order,
        system,
        MemStore::with_copies(raw.clone(), raw),
    )
}

#[test]
fn observing_an_ordered_trial_never_confirms_it() {
    let (mut controller, order, system, mut store) = setup("observe");
    for passive in [true, false] {
        let (client, server) = sockets();
        let worker = thread::spawn(move || {
            let proof = remote::answer(
                server,
                &device_key(1),
                &controller_key().verifying_key(),
                &system,
                &mut store,
            )
            .unwrap();
            assert_eq!(proof.is_some(), !passive);
            store
        });
        if passive {
            assert_eq!(
                remote::observe(client, &mut controller, &order.device)
                    .unwrap()
                    .running,
                system
            );
        } else {
            assert!(matches!(
                remote::decide(client, &mut controller, &order.device),
                Ok(Reply::Confirm(_))
            ));
        }
        store = worker.join().unwrap();
        assert_eq!(controller.ledger().attempts()[0].outcome, Outcome::Started);
        assert!(store.log.iter().all(|op| op.kind == OpKind::Read));
    }
}

#[test]
fn a_truncated_or_extended_signed_reply_cannot_close_an_order() {
    let (mut controller, order, system, mut store) = setup("framing");
    let after = record(8, Slot::B, [build(1), build(2)]).encode().unwrap();
    store.lebs = [after.clone(), after];
    for length in [
        0,
        1,
        SIGNED_STATEMENT_BYTES - 1,
        SIGNED_STATEMENT_BYTES + 1,
        SIGNED_STATEMENT_BYTES,
    ] {
        let (client, mut server) = sockets();
        let snapshot = Snapshot::load(&mut store);
        let worker = thread::spawn(move || {
            let mut query = [0; 40];
            server.read_exact(&mut query).unwrap();
            assert_eq!(&query[..8], b"ODBOOT2\n");
            let mut signer = Confirmer::new(device_key(1), controller_key().verifying_key());
            let signed = signer
                .statement(
                    &system,
                    &snapshot,
                    query[8..].try_into().unwrap(),
                    Instant::now(),
                )
                .unwrap();
            let mut data = signed.to_vec();
            data.resize(length, 0);
            for chunk in data.chunks(7) {
                server.write_all(chunk).unwrap();
            }
            server.shutdown(Shutdown::Write).unwrap();
            let mut answer = Vec::new();
            server.read_to_end(&mut answer).unwrap();
            if length == SIGNED_STATEMENT_BYTES {
                assert_eq!(answer, [0]);
            } else {
                assert!(answer.is_empty());
            }
            signed
        });
        let result = remote::decide(client, &mut controller, &order.device);
        let signed = worker.join().unwrap();
        if length == SIGNED_STATEMENT_BYTES {
            assert_eq!(result.unwrap(), Reply::Committed);
            assert_eq!(
                controller.ledger().attempts()[0].outcome,
                Outcome::Committed
            );
        } else {
            assert!(result.is_err());
            assert_eq!(controller.ledger().attempts()[0].outcome, Outcome::Started);
        }
        assert!(matches!(
            controller.receive(&order.device, &signed, Instant::now()),
            Err(ControlError::NoQuery)
        ));
    }
}

#[test]
fn only_an_exact_fresh_confirmation_yields_a_proof() {
    let (mut controller, order, system, mut store) = setup("proof");
    let mut old = None;
    for case in [
        "split",
        "replay",
        "cut",
        "extra",
        "invalid",
        "lost",
        "stop-extra",
        "unknown",
    ] {
        let (mut client, server) = sockets();
        let worker = thread::spawn(move || {
            let result = remote::answer(
                server,
                &device_key(1),
                &controller_key().verifying_key(),
                &system,
                &mut store,
            );
            (result, store)
        });
        let nonce = controller.query(&order.device, Instant::now()).unwrap();
        client.write_all(b"ODBOOT2\n").unwrap();
        client.write_all(&nonce).unwrap();
        let mut signed = Vec::new();
        client.read_to_end(&mut signed).unwrap();
        let Reply::Confirm(signature) = controller
            .receive(&order.device, &signed, Instant::now())
            .unwrap()
        else {
            panic!()
        };
        let mut response = vec![1];
        response.extend_from_slice(&signature);
        match case {
            "split" => old = Some(signature),
            "replay" => response[1..].copy_from_slice(&old.unwrap()),
            "cut" => response.truncate(SIGNATURE_BYTES),
            "extra" => response.push(0),
            "invalid" => response[1] ^= 1,
            "lost" => response.clear(),
            "stop-extra" => response = vec![0, 0],
            "unknown" => response = vec![2],
            _ => unreachable!(),
        }
        for chunk in response.chunks(3) {
            client.write_all(chunk).unwrap();
        }
        client.shutdown(Shutdown::Write).unwrap();
        let result;
        (result, store) = worker.join().unwrap();
        match case {
            "split" => assert!(result.unwrap().is_some()),
            "replay" | "invalid" => assert!(matches!(
                result,
                Err(Error::Confirmation(ConfirmError::BadSignature))
            )),
            "cut" | "lost" => assert!(matches!(result, Err(Error::Transport(_)))),
            _ => assert!(matches!(result, Err(Error::Protocol))),
        }
        assert_eq!(controller.ledger().attempts()[0].outcome, Outcome::Started);
        assert!(store.log.iter().all(|op| op.kind == OpKind::Read));
    }
}

#[test]
fn unknown_version_or_short_query_does_not_read_storage() {
    let (_, _, system, mut store) = setup("header");
    for bytes in [b"ODBOOT1\n".as_slice(), b"ODBOOT2\nshort"] {
        let (mut client, server) = sockets();
        client.write_all(bytes).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        assert!(
            remote::answer(
                server,
                &device_key(1),
                &controller_key().verifying_key(),
                &system,
                &mut store
            )
            .is_err()
        );
        assert!(store.log.is_empty());
    }
}

#[test]
fn slow_fragments_share_one_deadline() {
    let (mut controller, order, _, _) = setup("deadline");
    let (client, mut server) = sockets();
    let worker = thread::spawn(move || {
        let start = Instant::now();
        let reply = remote::decide(client, &mut controller, &order.device);
        (reply, start.elapsed(), controller)
    });
    let mut query = [0; 40];
    server.read_exact(&mut query).unwrap();
    for _ in 0..4 {
        std::thread::sleep(Duration::from_secs(2));
        if server.write_all(&[1]).is_err() {
            break;
        }
    }
    let (reply, elapsed, controller) = worker.join().unwrap();
    assert!(
        matches!(reply, Err(Error::Transport(e)) if matches!(e.kind(),std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock))
    );
    assert!(elapsed < Duration::from_secs(16), "{elapsed:?}");
    assert_eq!(controller.ledger().attempts()[0].outcome, Outcome::Started);
}

fn diagnostic(system: RunningSystem, snapshot: Snapshot, nonce: [u8; 32]) -> Vec<u8> {
    let (mut client, server) = sockets();
    let worker = thread::spawn(move || remote::report(server, &device_key(1), &system, &snapshot));
    client.write_all(b"ODREAD2\n").unwrap();
    client.write_all(&nonce).unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let mut signed = Vec::new();
    client.read_to_end(&mut signed).unwrap();
    worker.join().unwrap().unwrap();
    assert_eq!(signed.len(), SIGNED_STATEMENT_BYTES);
    signed
}

#[test]
fn diagnostics_cannot_close_a_trial_or_be_replayed() {
    let (mut control, order, system, mut store) = setup("diagnostic");
    let raw = record(8, Slot::B, [build(1), build(2)]).encode().unwrap();
    store.lebs = [raw.clone(), raw];
    let nonce = control.query(&order.device, Instant::now()).unwrap();
    let signed = diagnostic(system, Snapshot::load(&mut store), nonce);
    assert!(matches!(
        control.receive(&order.device, &signed, Instant::now()),
        Err(ControlError::BadStatement)
    ));
    assert_eq!(control.ledger().attempts()[0].outcome, Outcome::Started);
    let (client, mut server) = sockets();
    let worker = thread::spawn(move || {
        let mut query = Vec::new();
        server.read_to_end(&mut query).unwrap();
        assert_eq!(query.len(), 40);
        assert_ne!(query[8..], nonce);
        server.write_all(&signed).unwrap();
    });
    assert!(matches!(
        remote::probe(client, &order.device),
        Err(Error::Control(ControlError::AnotherNonce))
    ));
    worker.join().unwrap();
}

#[test]
fn the_diagnostic_source_is_only_read_after_an_exact_query() {
    for (header, extra) in [
        (b"ODBOOT2\n", false),
        (b"ODREAD2\n", true),
        (b"ODREAD2\n", false),
    ] {
        let (mut client, server) = sockets();
        client.write_all(header).unwrap();
        client.write_all(&[5; 32]).unwrap();
        if extra {
            client.write_all(&[1; 65]).unwrap();
        }
        client.shutdown(Shutdown::Write).unwrap();
        let mut sampled = false;
        let result = remote::report_with(server, &device_key(1), || {
            sampled = true;
            Err(std::io::ErrorKind::InvalidData.into())
        });
        if extra || header != b"ODREAD2\n" {
            assert!(!sampled);
            assert!(matches!(result, Err(Error::Protocol)));
        } else {
            assert!(sampled);
            assert!(matches!(result, Err(Error::Source(_))));
            let mut out = Vec::new();
            client.read_to_end(&mut out).unwrap();
            assert!(out.is_empty());
        }
    }
}

fn gated_exchange(
    controller: &mut Controller,
    order: &Order,
    system: &RunningSystem,
    store: &mut MemStore,
    reach: impl FnOnce(&bootctl::identity::BootId) -> std::io::Result<()>,
) -> (Result<Reply, Error>, Option<bootctl::RemoteConfirmation>) {
    let (client, server) = sockets();
    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            remote::answer(
                server,
                &device_key(1),
                &controller_key().verifying_key(),
                system,
                store,
            )
        });
        let reply = remote::decide_with_reach(client, controller, &order.device, reach);
        let proof = worker.join().unwrap().unwrap();
        assert_eq!(controller.ledger().attempts()[0].outcome, Outcome::Started);
        (reply, proof)
    })
}

#[test]
fn a_reached_confirmation_carries_the_signed_trial_boot_id() {
    let (mut controller, order, system, mut store) = setup("reach-id");
    let mut reached = None;
    let (reply, proof) = gated_exchange(&mut controller, &order, &system, &mut store, |boot| {
        reached = Some(*boot);
        Ok(())
    });
    assert!(matches!(reply, Ok(Reply::Confirm(_))));
    assert_eq!(reached, Some(boot_id(2)));
    assert!(proof.is_some());
}

#[test]
fn a_failed_reach_withholds_the_proof_but_leaves_the_trial_open_to_retry() {
    let (mut controller, order, system, mut store) = setup("reach-retry");
    let (reply, proof) = gated_exchange(&mut controller, &order, &system, &mut store, |_| {
        Err(std::io::ErrorKind::BrokenPipe.into())
    });
    assert!(
        matches!(reply, Err(Error::Transport(e)) if e.kind() == std::io::ErrorKind::BrokenPipe)
    );
    assert!(proof.is_none());
    let (reply, proof) = gated_exchange(&mut controller, &order, &system, &mut store, |_| Ok(()));
    assert!(matches!(reply, Ok(Reply::Confirm(_))));
    assert!(proof.is_some());
}

#[test]
fn a_not_yet_reply_skips_the_reach_check() {
    let (mut controller, order, _, mut store) = setup("reach-skip");
    let system = running(&info(Slot::A, BootReason::Trial, 7), &boot_id(1), build(1));
    let (reply, proof) = gated_exchange(&mut controller, &order, &system, &mut store, |_| {
        panic!("unexpected reach")
    });
    assert_eq!(reply.unwrap(), Reply::NotYet);
    assert!(proof.is_none());
}

#[test]
fn an_unverifiable_statement_is_rejected_before_any_reach() {
    let (mut controller, order, system, mut store) = setup("reach-invalid");
    let (client, mut server) = sockets();
    let snapshot = Snapshot::load(&mut store);
    let worker = thread::spawn(move || {
        let mut query = [0; 40];
        server.read_exact(&mut query).unwrap();
        let mut signer = Confirmer::new(device_key(1), controller_key().verifying_key());
        let signed = signer
            .statement(
                &system,
                &snapshot,
                query[8..].try_into().unwrap(),
                Instant::now(),
            )
            .unwrap();
        let mut data = signed.to_vec();
        data[SIGNED_STATEMENT_BYTES - 1] ^= 1;
        server.write_all(&data).unwrap();
        server.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        server.read_to_end(&mut answer).unwrap();
        answer
    });
    let mut reached = false;
    let result = remote::decide_with_reach(client, &mut controller, &order.device, |_| {
        reached = true;
        Ok(())
    });
    let answer = worker.join().unwrap();
    assert!(!reached);
    assert!(matches!(
        result,
        Err(Error::Control(ControlError::BadStatement))
    ));
    assert!(answer.is_empty());
    assert_eq!(controller.ledger().attempts()[0].outcome, Outcome::Started);
}
