use super::*;
use crate::input::{Action, Button};
use std::{cell::Cell, os::fd::FromRawFd, rc::Rc, sync::RwLockReadGuard};

unsafe extern "C" {
    fn socketpair(domain: c_int, kind: c_int, protocol: c_int, fds: *mut c_int) -> c_int;
}

const WRITE: &[u8] = b"\x12\r\0\x01\r\x03lab\x08abcdefghl";
const PRESS: Event = Event::Button(Button::Action, Action::Press);
const RELEASE: Event = Event::Button(Button::Action, Action::Release);
const FINAL: [&[u8]; 2] = [&[27, 7, 0, 4], &[27, 15, 0, 1, 0, 1]];

#[derive(Default)]
struct Log {
    starts: Cell<u8>,
    restored: Cell<u8>,
    persisted: Cell<u8>,
    ready: Cell<bool>,
    fail: Cell<bool>,
    disconnect: Cell<Option<OwnedFd>>,
    persist_disconnect: Cell<Option<OwnedFd>>,
    _no_fork: Option<RwLockReadGuard<'static, ()>>,
}

struct Worker {
    log: Rc<Log>,
    committed: bool,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !self.committed {
            self.log.restored.set(self.log.restored.get() + 1);
        }
    }
}

impl Trial for Worker {
    fn ready(&mut self) -> io::Result<bool> {
        drop(self.log.disconnect.take());
        Ok(self.log.ready.get())
    }
    fn persist(mut self) -> io::Result<()> {
        if self.log.fail.get() {
            return Err(io::Error::other("storage"));
        }
        drop(self.log.persist_disconnect.take());
        self.committed = true;
        self.log.persisted.set(self.log.persisted.get() + 1);
        Ok(())
    }
}

fn at(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn pair(s: &mut Session) -> (Server<'_, Worker>, OwnedFd, Rc<Log>) {
    s.input(at(0), PRESS);
    s.input(at(5), RELEASE);
    let log = Log {
        _no_fork: Some(super::super::FORK.read().unwrap()),
        ..Log::default()
    };
    let mut fds = [-1; 2];
    assert_eq!(
        unsafe { socketpair(1, 5 | 0o2000000 | 0o4000, 0, fds.as_mut_ptr()) },
        0
    );
    let [server, client] = fds.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
    let server = Server {
        connection: Connection::accept(s, at(5)).unwrap(),
        bearer: Bearer::Attached(server),
        pending: None,
    };
    (server, client, Rc::new(log))
}

fn write(fd: &OwnedFd, pdu: &[u8]) {
    transmit(fd, vec![pdu.to_vec()]).unwrap();
}

fn expect(fd: &OwnedFd, pdu: &[u8]) {
    let mut data = [0; MTU + 1];
    let len = receive(fd, &mut data).unwrap().unwrap();
    assert_eq!(&data[..len], pdu);
}

fn start(log: &Rc<Log>, settings: Settings<'_>) -> io::Result<Worker> {
    assert_eq!(settings.ssid, b"lab");
    assert_eq!(settings.passphrase, b"abcdefgh");
    log.starts.set(log.starts.get() + 1);
    Ok(Worker {
        log: log.clone(),
        committed: false,
    })
}

fn step<'a>(
    server: Server<'a, Worker>,
    n: u64,
    events: &[(Duration, Event)],
    log: &Rc<Log>,
) -> Server<'a, Worker> {
    server
        .step(|| at(n), events, |settings| start(log, settings))
        .unwrap()
        .unwrap()
}

fn subscribed(s: &mut Session) -> (Server<'_, Worker>, OwnedFd, Rc<Log>) {
    let (mut server, fd, log) = pair(s);
    assert_eq!(server.advertising(), None);
    for h in [8, 11, 16] {
        write(&fd, &[18, h, 0, 1, 0]);
        server = step(server, 5, &[], &log);
        expect(&fd, &[19]);
    }
    (server, fd, log)
}

fn pending(s: &mut Session) -> (Server<'_, Worker>, OwnedFd, Rc<Log>) {
    let (mut server, fd, log) = subscribed(s);
    server = step(server, 6, &[(at(6), PRESS)], &log);
    server = step(server, 7, &[(at(7), RELEASE)], &log);
    expect(&fd, &[27, 7, 0, 2]);
    write(&fd, WRITE);
    server = step(server, 8, &[], &log);
    expect(&fd, &[19]);
    expect(&fd, &[27, 7, 0, 3]);
    assert_eq!(log.starts.get(), 1);
    (server, fd, log)
}

fn socket<'a>(server: &'a Server<'_, Worker>) -> &'a OwnedFd {
    let Bearer::Attached(socket) = &server.bearer else {
        panic!()
    };
    socket
}

fn fill(socket: &OwnedFd, len: usize) -> usize {
    let mut queued = 0;
    loop {
        match transmit(socket, vec![vec![0; len]]) {
            Ok(()) => queued += 1,
            Err(e) => {
                assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
                return queued;
            }
        }
    }
}

fn drain(fd: &OwnedFd) -> (Vec<Vec<u8>>, io::ErrorKind) {
    let mut messages = Vec::new();
    loop {
        let mut data = [0; MTU + 1];
        match receive(fd, &mut data) {
            Ok(Some(len)) => messages.push(data[..len].to_vec()),
            Ok(None) => return (messages, io::ErrorKind::WouldBlock),
            Err(e) => return (messages, e.kind()),
        }
    }
}

#[test]
fn no_listener_without_a_window() {
    let mut s = Session::default();
    let Err(e) = Server::<Worker>::bind(&mut s, at(0), [0; 6]) else {
        panic!()
    };
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn success_preserves_message_boundaries_and_closes() {
    let mut s = Session::default();
    let (server, fd, log) = pending(&mut s);
    log.ready.set(true);
    assert!(server.step(|| at(9), &[], |_| panic!()).unwrap().is_none());
    expect(&fd, &[27, 7, 0, 4]);
    expect(&fd, &[27, 15, 0, 1, 0, 1]);
    let error = receive(&fd, &mut [0; MTU + 1]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(log.persisted.get(), 1);
    assert_eq!(log.restored.get(), 0);
    assert_eq!(s.poll(at(9)), None);
}

#[test]
fn duplicate_command_preserves_pending_trial() {
    let mut s = Session::default();
    let (server, fd, log) = pending(&mut s);

    write(&fd, WRITE);
    let server = step(server, 9, &[], &log);
    expect(&fd, &[19]);
    expect(&fd, &[27, 10, 0, 4]);
    assert!(receive(&fd, &mut [0; MTU + 1]).unwrap().is_none());
    assert_eq!(log.starts.get(), 1);
    assert_eq!(log.persisted.get(), 0);
    assert_eq!(log.restored.get(), 0);

    log.ready.set(true);
    assert!(server.step(|| at(10), &[], |_| panic!()).unwrap().is_none());
    expect(&fd, &[27, 7, 0, 4]);
    expect(&fd, &[27, 15, 0, 1, 0, 1]);
    let error = receive(&fd, &mut [0; MTU + 1]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(log.persisted.get(), 1);
    assert_eq!(log.restored.get(), 0);
}

#[test]
fn disconnect_before_or_during_final_check_cancels() {
    for during in [false, true] {
        let mut s = Session::default();
        let (server, fd, log) = pending(&mut s);
        if during {
            log.disconnect.set(Some(fd));
        } else {
            drop(fd);
        }
        log.ready.set(true);
        assert!(server.step(|| at(9), &[], |_| panic!()).is_err());
        assert_eq!(log.persisted.get(), 0);
        assert_eq!(log.restored.get(), 1);
        assert_eq!(s.poll(at(9)), None);
    }
}

#[test]
fn lost_input_takes_priority_over_ready_and_queued_messages() {
    let mut s = Session::default();
    let (server, fd, log) = pending(&mut s);
    write(&fd, WRITE);
    log.ready.set(true);
    assert!(
        server
            .step(|| at(9), &[(at(9), Event::Lost)], |_| panic!())
            .unwrap()
            .is_none()
    );
    assert_eq!(log.persisted.get(), 0);
    assert_eq!(log.restored.get(), 1);
}

#[test]
fn timeout_between_ready_and_commit_restores_and_allows_retry() {
    let mut s = Session::default();
    let (server, fd, log) = pending(&mut s);
    log.ready.set(true);
    let t = Cell::new(52);
    let server = server
        .step(|| at(t.replace(53)), &[], |_| panic!())
        .unwrap()
        .unwrap();
    expect(&fd, &[27, 10, 0, 3]);
    expect(&fd, &[27, 7, 0, 2]);
    assert_eq!(log.restored.get(), 1);
    assert_eq!(log.persisted.get(), 0);
    log.ready.set(false);
    write(&fd, WRITE);
    let server = step(server, 54, &[], &log);
    expect(&fd, &[19]);
    expect(&fd, &[27, 10, 0, 0]);
    expect(&fd, &[27, 7, 0, 3]);
    assert_eq!(log.starts.get(), 2);
    drop(server);
    assert_eq!(log.restored.get(), 2);
}

#[test]
fn storage_failure_never_reports_success() {
    let mut s = Session::default();
    let (server, fd, log) = pending(&mut s);
    log.ready.set(true);
    log.fail.set(true);
    let server = step(server, 9, &[], &log);
    expect(&fd, &[27, 10, 0, 3]);
    expect(&fd, &[27, 7, 0, 2]);
    assert_eq!(log.restored.get(), 1);
    assert_eq!(log.persisted.get(), 0);
    assert!(receive(&fd, &mut [0; MTU + 1]).unwrap().is_none());
    assert_eq!(log.starts.get(), 1);

    log.fail.set(false);
    log.ready.set(false);
    write(&fd, WRITE);
    let server = step(server, 10, &[], &log);
    expect(&fd, &[19]);
    expect(&fd, &[27, 10, 0, 0]);
    expect(&fd, &[27, 7, 0, 3]);
    assert!(receive(&fd, &mut [0; MTU + 1]).unwrap().is_none());
    assert_eq!(log.starts.get(), 2);
    assert_eq!(log.restored.get(), 1);
    assert_eq!(log.persisted.get(), 0);

    log.ready.set(true);
    assert!(server.step(|| at(11), &[], |_| panic!()).unwrap().is_none());
    expect(&fd, &[27, 7, 0, 4]);
    expect(&fd, &[27, 15, 0, 1, 0, 1]);
    let error = receive(&fd, &mut [0; MTU + 1]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(log.starts.get(), 2);
    assert_eq!(log.restored.get(), 1);
    assert_eq!(log.persisted.get(), 1);
    assert_eq!(s.poll(at(11)), None);
}

#[test]
fn truncated_packets_abort_without_starting() {
    let mut s = Session::default();
    let (server, fd, log) = pair(&mut s);
    let server = step(server, 6, &[(at(6), PRESS)], &log);
    let server = step(server, 7, &[(at(7), RELEASE)], &log);
    write(&fd, &[2, 247, 0]);
    let server = step(server, 8, &[], &log);
    expect(&fd, &[3, 247, 0]);
    let mut bytes = WRITE.to_vec();
    bytes.resize(512, 0);
    write(&fd, &bytes);
    let Err(e) = server.step(|| at(9), &[], |_| panic!()) else {
        panic!()
    };
    assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    assert_eq!(s.poll(at(9)), None);
}

#[test]
fn queued_request_after_disconnect_cannot_start_a_trial() {
    let mut s = Session::default();
    let (server, fd, log) = pair(&mut s);
    let server = step(server, 6, &[(at(6), PRESS)], &log);
    let server = step(server, 7, &[(at(7), RELEASE)], &log);
    write(&fd, WRITE);
    drop(fd);
    assert!(server.step(|| at(8), &[], |_| panic!()).is_err());
    assert_eq!(s.poll(at(9)), None);
}

#[test]
fn full_send_queue_releases_pending_trial() {
    let mut s = Session::default();
    let (server, fd, log) = pending(&mut s);
    let Bearer::Attached(socket) = &server.bearer else {
        panic!()
    };
    let error = loop {
        if let Err(e) = transmit(socket, vec![vec![0; MTU]]) {
            break e;
        }
    };
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    write(&fd, &[10, 7, 0]);
    let Err(error) = server.step(|| at(9), &[], |_| panic!()) else {
        panic!()
    };
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(log.restored.get(), 1);
    assert_eq!(s.poll(at(9)), None);
}

#[test]
fn full_send_queue_after_persist_drops_final_notifications_and_closes() {
    let mut s = Session::default();
    let (server, fd, log) = pending(&mut s);
    log.ready.set(true);
    let queued = fill(socket(&server), MTU);
    let Err(error) = server.step(|| at(9), &[], |_| panic!()) else {
        panic!()
    };
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(log.persisted.get(), 1);
    assert_eq!(log.restored.get(), 0);
    assert_eq!(s.poll(at(9)), None);
    let (messages, end) = drain(&fd);
    assert_eq!(messages, vec![vec![0; MTU]; queued]);
    assert_eq!(end, io::ErrorKind::UnexpectedEof);
    assert!(transmit(&fd, vec![WRITE.to_vec()]).is_err());
    assert_eq!(log.starts.get(), 1);
    assert_eq!(log.persisted.get(), 1);
    assert_eq!(log.restored.get(), 0);
    assert_eq!(s.poll(at(9)), None);
}

#[test]
fn partially_drained_send_queue_after_persist_keeps_final_notification_order() {
    for len in [MTU, 1] {
        let mut s = Session::default();
        let (server, fd, log) = pending(&mut s);
        log.ready.set(true);
        let queued = fill(socket(&server), len);
        expect(&fd, &vec![0; len]);
        let result = server
            .step(|| at(9), &[], |_| panic!())
            .map(|next| next.is_some());
        let (messages, end) = drain(&fd);
        let (fillers, finals) = messages.split_at(queued - 1);
        assert_eq!(fillers, vec![vec![0; len]; queued - 1]);
        assert!(finals.len() <= FINAL.len());
        assert_eq!(finals, &FINAL[..finals.len()]);
        match result {
            Ok(false) => assert_eq!(finals.len(), FINAL.len()),
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                assert!(finals.len() < FINAL.len());
            }
            Ok(true) => panic!(),
        }
        assert_eq!(end, io::ErrorKind::UnexpectedEof);
        assert_eq!(log.starts.get(), 1);
        assert_eq!(log.persisted.get(), 1);
        assert_eq!(log.restored.get(), 0);
        assert_eq!(s.poll(at(9)), None);
    }
}

#[test]
fn disconnect_inside_persist_keeps_the_commit_and_closes() {
    let mut s = Session::default();
    let (server, fd, log) = pending(&mut s);
    log.ready.set(true);
    log.persist_disconnect.set(Some(fd));
    let Err(error) = server.step(|| at(9), &[], |_| panic!()) else {
        panic!()
    };
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(log.starts.get(), 1);
    assert_eq!(log.persisted.get(), 1);
    assert_eq!(log.restored.get(), 0);
    assert_eq!(s.poll(at(9)), None);
}

#[test]
fn queued_tap_within_age_limit_authorizes_in_one_step() {
    let mut s = Session::default();
    let (server, fd, log) = subscribed(&mut s);
    write(&fd, WRITE);
    let tap = [(ms(6000), PRESS), (ms(6100), RELEASE)];
    let server = server
        .step(|| ms(6250), &tap, |settings| start(&log, settings))
        .unwrap()
        .unwrap();
    expect(&fd, &[27, 7, 0, 2]);
    expect(&fd, &[19]);
    expect(&fd, &[27, 7, 0, 3]);
    assert_eq!(log.starts.get(), 1);
    drop(server);
    assert_eq!(log.restored.get(), 1);
}

#[test]
fn rejected_tap_batch_closes_before_queued_write() {
    let batches: [&[(Duration, Event)]; 5] = [
        &[(ms(5900), PRESS), (ms(5999), RELEASE)],
        &[(ms(5999), PRESS), (ms(6100), RELEASE)],
        &[(ms(6100), PRESS), (ms(6300), RELEASE)],
        &[(ms(6100), PRESS), (ms(6050), RELEASE)],
        &[
            (ms(6050), PRESS),
            (ms(6100), RELEASE),
            (ms(6150), Event::Lost),
        ],
    ];
    for batch in batches {
        let mut s = Session::default();
        let (server, fd, log) = subscribed(&mut s);
        write(&fd, WRITE);
        assert!(
            server
                .step(|| ms(6250), batch, |_| panic!())
                .unwrap()
                .is_none()
        );
        assert_eq!(log.starts.get(), 0);
        assert_eq!(s.poll(ms(6250)), None);
        let error = receive(&fd, &mut [0; MTU + 1]).unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
        ));
    }
}

#[test]
fn stale_input_while_pending_aborts_before_persist() {
    let mut s = Session::default();
    let (server, _fd, log) = pending(&mut s);
    log.ready.set(true);
    assert!(
        server
            .step(|| ms(9000), &[(ms(8700), PRESS)], |_| panic!())
            .unwrap()
            .is_none()
    );
    assert_eq!(log.persisted.get(), 0);
    assert_eq!(log.restored.get(), 1);
    assert_eq!(s.poll(ms(9000)), None);
}

#[test]
fn mute_switch_in_tap_batch_prevents_authorization() {
    let batches: [&[(Duration, Event)]; 2] = [
        &[
            (ms(6000), PRESS),
            (ms(6050), Event::MuteSwitch(true)),
            (ms(6100), RELEASE),
        ],
        &[
            (ms(6000), PRESS),
            (ms(6100), RELEASE),
            (ms(6150), Event::MuteSwitch(false)),
        ],
    ];
    for batch in batches {
        let mut s = Session::default();
        let (server, fd, log) = subscribed(&mut s);
        write(&fd, WRITE);
        let server = server
            .step(|| ms(6250), batch, |_| panic!())
            .unwrap()
            .unwrap();
        expect(&fd, &[19]);
        expect(&fd, &[27, 10, 0, 4]);
        assert_eq!(log.starts.get(), 0);
        assert!(receive(&fd, &mut [0; MTU + 1]).unwrap().is_none());
        drop(server);
    }
}

#[test]
fn a_subscriber_that_reads_nothing_keeps_the_window_to_its_end_only() {
    let mut s = Session::default();
    let (mut server, fd, log) = subscribed(&mut s);
    for t in 6..305 {
        server = step(server, t, &[], &log);
    }
    assert!(
        server
            .step(|| at(305), &[], |_| panic!())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        drain(&fd),
        (vec![vec![27, 7, 0, 1]; 9], io::ErrorKind::UnexpectedEof)
    );
}
