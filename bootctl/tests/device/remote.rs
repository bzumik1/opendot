use crate::common;
use bootctl::control::Outcome;
use bootctl::{Controller, Ledger, Order, RecordStore, RemoteConfirmation, Reply, RunningSystem};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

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
    let controller_side =
        TcpStream::connect_timeout(&listener.local_addr().unwrap(), timeout).unwrap();
    let (device_side, peer) = listener.accept().unwrap();
    assert_eq!(peer, controller_side.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let device = common::device_key(1).verifying_key().to_bytes();
        let mut controller = Controller::new(
            common::controller_key(),
            Ledger::open(Path::new(LEDGER)).unwrap(),
        );
        let reply = bootctl::remote::decide(controller_side, &mut controller, &device).unwrap();
        if let Some(expected) = expected {
            assert_eq!(reply, expected);
        } else {
            assert!(matches!(reply, Reply::Confirm(_)));
        }
    });
    let confirmation = bootctl::remote::answer(
        device_side,
        &common::device_key(1),
        &common::controller_key().verifying_key(),
        running,
        store,
    )
    .unwrap();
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
    assert_eq!(confirmation.is_none(), expected.is_some());
    confirmation
}

pub(crate) fn confirm(running: &RunningSystem, store: &mut dyn RecordStore) -> RemoteConfirmation {
    exchange(running, store, None).unwrap()
}

pub(crate) fn check(running: &RunningSystem, store: &mut dyn RecordStore, expected: Reply) {
    assert!(exchange(running, store, Some(expected)).is_none());
    println!("LAB controller reply={expected:?} ledger=reopened");
}
