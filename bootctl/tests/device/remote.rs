use crate::common;
use bootctl::confirm::{SIGNATURE_BYTES, SIGNED_STATEMENT_BYTES};
use bootctl::control::Outcome;
use bootctl::{
    Confirmer, Controller, Ledger, Order, RecordStore, RemoteConfirmation, Reply, RunningSystem,
    Snapshot,
};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

const LEDGER: &str = "/tmp/board/controller";

pub(crate) fn begin(running: &RunningSystem) {
    let order = Order {
        device: common::device_key(1).verifying_key().to_bytes(),
        from_boot: common::boot_id(10),
        slot: running.boot().slot,
        seq: running.boot().record_seq,
        build: *running.build(),
    };
    assert_ne!(&order.from_boot, running.boot_id());
    let mut controller = Controller::new(
        common::controller_key(),
        Ledger::create(Path::new(LEDGER)).unwrap(),
    );
    controller.begin(&order).unwrap();
}

fn exchange(
    running: &RunningSystem,
    store: &mut dyn RecordStore,
    expected: Option<Reply>,
) -> Option<RemoteConfirmation> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let timeout = Duration::from_secs(5);
    let mut controller_side =
        TcpStream::connect_timeout(&listener.local_addr().unwrap(), timeout).unwrap();
    let (mut device_side, peer) = listener.accept().unwrap();
    assert_eq!(peer, controller_side.local_addr().unwrap());
    for socket in [&device_side, &controller_side] {
        socket.set_read_timeout(Some(timeout)).unwrap();
        socket.set_write_timeout(Some(timeout)).unwrap();
    }
    let worker = std::thread::spawn(move || {
        let device = common::device_key(1).verifying_key().to_bytes();
        let mut controller = Controller::new(
            common::controller_key(),
            Ledger::open(Path::new(LEDGER)).unwrap(),
        );
        let nonce = controller.query(&device, Instant::now()).unwrap();
        controller_side.write_all(&nonce).unwrap();
        let mut bytes = [0; SIGNED_STATEMENT_BYTES];
        controller_side.read_exact(&mut bytes).unwrap();
        let reply = controller.receive(&device, &bytes, Instant::now()).unwrap();
        if let Some(expected) = expected {
            assert_eq!(reply, expected);
        } else {
            let Reply::Confirm(signature) = reply else {
                panic!("no trial confirmation")
            };
            controller_side.write_all(&signature).unwrap();
        }
    });
    let mut confirmer = Confirmer::new(
        common::device_key(1),
        common::controller_key().verifying_key(),
    );
    let mut nonce = [0; 32];
    device_side.read_exact(&mut nonce).unwrap();
    let record = Snapshot::load(store);
    let statement = confirmer
        .statement(running, &record, nonce, Instant::now())
        .unwrap();
    device_side.write_all(&statement).unwrap();
    worker.join().unwrap();
    let ledger = Ledger::open(Path::new(LEDGER)).unwrap();
    assert_eq!(ledger.attempts().len(), 1);
    let committed = expected == Some(Reply::Committed);
    assert_eq!(
        ledger.attempts()[0].outcome,
        if committed {
            Outcome::Committed
        } else {
            Outcome::Started
        }
    );
    let mut response = Vec::new();
    device_side
        .take(SIGNATURE_BYTES as u64 + 1)
        .read_to_end(&mut response)
        .unwrap();
    if expected.is_some() {
        assert!(response.is_empty());
        None
    } else {
        Some(confirmer.accept(&response, Instant::now()).unwrap())
    }
}

pub(crate) fn confirm(running: &RunningSystem, store: &mut dyn RecordStore) -> RemoteConfirmation {
    exchange(running, store, None).unwrap()
}

pub(crate) fn check(running: &RunningSystem, store: &mut dyn RecordStore, expected: Reply) {
    assert!(exchange(running, store, Some(expected)).is_none());
    println!("LAB controller reply={expected:?} ledger=reopened");
}
