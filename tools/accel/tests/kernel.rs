#![cfg(target_os = "linux")]

use opendot_accel::{
    Error,
    kernel::Reader,
    tap::{Debounce, EventSource, Monitor, Next, TapKind, Wake},
};
use std::{
    fs::File,
    io::Write,
    os::fd::{FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

fn pipe() -> (OwnedFd, File) {
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    unsafe { (OwnedFd::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
}

fn record(kind: u64, ns: i64) -> Vec<u8> {
    let id = 7u64 << 56 | kind << 48 | 3u64 << 32;
    let mut out = id.to_ne_bytes().to_vec();
    out.extend(ns.to_ne_bytes());
    out
}

fn bytes(wake: Wake) -> Vec<u8> {
    match wake {
        Wake::Events(b) => b,
        Wake::Timeout => panic!("timeout"),
        Wake::Stopped => panic!("stopped"),
    }
}

#[test]
fn delivers_what_was_written_then_times_out() {
    let (read, mut write) = pipe();
    let mut reader = Reader::from_fd(read, Some(Duration::from_millis(150))).unwrap();
    let mut data = record(4, 11);
    data.extend(record(5, 22));
    write.write_all(&data).unwrap();
    assert_eq!(bytes(reader.wait().unwrap()), data);
    let start = Instant::now();
    assert!(matches!(reader.wait().unwrap(), Wake::Timeout));
    assert!(start.elapsed() >= Duration::from_millis(100));
}

#[test]
fn timeout_without_data_waits_roughly_the_time_asked() {
    let (read, _write) = pipe();
    let mut reader = Reader::from_fd(read, Some(Duration::from_millis(200))).unwrap();
    let start = Instant::now();
    assert!(matches!(reader.wait().unwrap(), Wake::Timeout));
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(190) && took < Duration::from_secs(5),
        "{took:?}"
    );
}

#[test]
fn end_of_file_means_the_device_is_gone() {
    let (read, write) = pipe();
    let mut reader = Reader::from_fd(read, None).unwrap();
    drop(write);
    assert!(matches!(reader.wait(), Err(Error::Gone)));
}

#[test]
fn buffered_data_is_delivered_before_eof_is_noticed() {
    let (read, mut write) = pipe();
    let mut reader = Reader::from_fd(read, None).unwrap();
    write.write_all(&record(4, 5)).unwrap();
    drop(write);
    assert_eq!(bytes(reader.wait().unwrap()), record(4, 5));
    assert!(matches!(reader.wait(), Err(Error::Gone)));
}

#[test]
fn sigterm_stops_after_buffered_events_are_delivered() {
    let (read, mut write) = pipe();
    let mut reader = Reader::from_fd(read, None).unwrap();
    write.write_all(&record(4, 9)).unwrap();
    unsafe { libc::pthread_kill(libc::pthread_self(), libc::SIGTERM) };
    assert_eq!(bytes(reader.wait().unwrap()), record(4, 9));
    assert!(matches!(reader.wait().unwrap(), Wake::Stopped));
}

#[test]
fn sigint_or_sighup_alone_stops() {
    for signal in [libc::SIGINT, libc::SIGHUP] {
        let (read, _write) = pipe();
        let mut reader = Reader::from_fd(read, None).unwrap();
        unsafe { libc::pthread_kill(libc::pthread_self(), signal) };
        assert!(matches!(reader.wait().unwrap(), Wake::Stopped));
    }
}

#[test]
fn the_longest_timeout_does_not_panic() {
    let (read, mut write) = pipe();
    let mut reader = Reader::from_fd(read, Some(Duration::MAX)).unwrap();
    write.write_all(&record(4, 1)).unwrap();
    assert_eq!(bytes(reader.wait().unwrap()), record(4, 1));
}

#[test]
fn monitor_over_a_real_pipe_decodes_debounces_and_counts() {
    let (read, mut write) = pipe();
    let reader = Reader::from_fd(read, Some(Duration::from_millis(200))).unwrap();
    let mut monitor = Monitor::new(reader, Debounce::new(Duration::from_millis(200)));
    let mut data = Vec::new();
    data.extend(record(4, 1_000_000_000));
    data.extend(record(4, 1_100_000_000));
    data.extend(record(5, 1_100_000_000));
    data.extend(record(2, 1_200_000_000));
    write.write_all(&data).unwrap();
    let first = monitor.step().unwrap();
    let second = monitor.step().unwrap();
    assert!(
        matches!(first, Next::Event(e) if e.kind == TapKind::Single && e.timestamp_ns == 1_000_000_000)
    );
    assert!(
        matches!(second, Next::Event(e) if e.kind == TapKind::Double && e.timestamp_ns == 1_100_000_000)
    );
    assert_eq!(monitor.step().unwrap(), Next::Timeout);
    assert_eq!((monitor.ignored, monitor.debounced), (1, 1));
}

#[test]
fn monitor_rejects_a_partial_record() {
    let (read, mut write) = pipe();
    let reader = Reader::from_fd(read, Some(Duration::from_millis(200))).unwrap();
    let mut monitor = Monitor::new(reader, Debounce::new(Debounce::DEFAULT));
    write.write_all(&record(4, 1)[..15]).unwrap();
    assert!(matches!(monitor.step(), Err(Error::Invalid { .. })));
}

#[test]
fn opening_a_plain_file_as_an_event_device_fails_with_io() {
    let dir = std::env::temp_dir().join(format!("opendot-accel-open-{}", std::process::id()));
    std::fs::write(&dir, b"").unwrap();
    let result = Reader::open(&dir, None);
    std::fs::remove_file(&dir).unwrap();
    assert!(matches!(result, Err(Error::Io(..))));
}
