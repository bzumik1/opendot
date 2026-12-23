mod common;

use common::{Spec, Sys};
use opendot_accel::{
    Error, Result,
    files::{Tree, Writes},
    tap::{EventSource, RECORD, Wake},
    watch::{self, Options, Stop},
};
use std::{cell::RefCell, collections::VecDeque, io, time::Duration};

fn record(kind: u64, timestamp_ms: i64) -> Vec<u8> {
    let id = 7u64 << 56 | kind << 48 | 3u64 << 32;
    let mut out = id.to_ne_bytes().to_vec();
    out.extend((timestamp_ms * 1_000_000).to_ne_bytes());
    out
}

struct Script(VecDeque<Result<Wake>>);

impl EventSource for Script {
    fn wait(&mut self) -> Result<Wake> {
        self.0.pop_front().unwrap_or(Ok(Wake::Timeout))
    }
}

fn script(steps: Vec<Result<Wake>>) -> Script {
    Script(steps.into())
}

fn events(records: &[Vec<u8>]) -> Result<Wake> {
    Ok(Wake::Events(records.concat()))
}

struct Log {
    inner: Tree,
    writes: RefCell<Vec<(String, String)>>,
    fail_on: Option<(&'static str, &'static str)>,
}

impl Writes for Log {
    fn write(&self, path: &str, value: &str) -> io::Result<()> {
        self.writes.borrow_mut().push((path.into(), value.into()));
        if let Some((suffix, wanted)) = self.fail_on
            && path.ends_with(suffix)
            && value == wanted
        {
            return Err(io::Error::other("refused"));
        }
        self.inner.write(path, value)
    }
}

fn setup(single: Option<&str>, double: Option<&str>) -> (Sys, Log) {
    let sys = Sys::new();
    let device = sys.sensor(0, "lis2dh12_accel", &Spec::default());
    assert_eq!(device, "iio:device0");
    sys.taps(&device, single, double);
    let log = Log {
        inner: Tree::new(sys.sys()),
        writes: RefCell::new(Vec::new()),
        fail_on: None,
    };
    (sys, log)
}

const SINGLE: &str = "bus/iio/devices/iio:device0/events/in_accel_gesture_singletap_en";
const DOUBLE: &str = "bus/iio/devices/iio:device0/events/in_accel_gesture_doubletap_en";

fn run(log: &Log, source: Script, options: &Options) -> (Result<watch::Summary>, String) {
    let mut out = Vec::new();
    let result = watch::run(
        &log.inner,
        log,
        "iio:device0",
        || Ok(source),
        &mut out,
        options,
    );
    (result, String::from_utf8(out).unwrap())
}

#[test]
fn no_events_attributes_means_unsupported_and_nothing_is_written_or_opened() {
    let (_sys, log) = setup(None, None);
    let mut opened = false;
    let mut out = Vec::new();
    let result = watch::run(
        &log.inner,
        &log,
        "iio:device0",
        || {
            opened = true;
            Ok(script(vec![]))
        },
        &mut out,
        &Options::default(),
    );
    assert!(matches!(result, Err(Error::Unsupported)));
    assert!(!opened);
    assert!(out.is_empty());
    assert!(log.writes.borrow().is_empty());
}

#[test]
fn count_reached_delivers_events_and_restores_only_what_it_enabled() {
    let (sys, log) = setup(Some("0"), Some("1"));
    let source = script(vec![events(&[
        record(4, 1000),
        record(4, 1100),
        record(5, 1150),
        record(1, 1200),
        record(4, 1400),
    ])]);
    let options = Options {
        count: Some(3),
        debounce: Duration::from_millis(200),
    };
    let (result, out) = run(&log, source, &options);
    let summary = result.unwrap();
    assert_eq!(summary.stop, Stop::Count);
    assert_eq!(
        (summary.events, summary.ignored, summary.debounced),
        (3, 1, 1)
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        [
            r#"{"event":"tap","kind":"single","timestamp_ns":1000000000}"#,
            r#"{"event":"tap","kind":"double","timestamp_ns":1150000000}"#,
            r#"{"event":"tap","kind":"single","timestamp_ns":1400000000}"#,
            r#"{"stopped":"count","events":3,"ignored":1,"debounced":1}"#,
        ]
    );
    assert_eq!(
        *log.writes.borrow(),
        [
            (SINGLE.to_string(), "1".to_string()),
            (SINGLE.to_string(), "0".to_string())
        ]
    );
    assert_eq!(sys.get(SINGLE), "0");
    assert_eq!(sys.get(DOUBLE), "1");
}

#[test]
fn timeout_and_signal_stop_and_restore() {
    for (step, stop) in [
        (Ok(Wake::Timeout), Stop::Timeout),
        (Ok(Wake::Stopped), Stop::Signal),
    ] {
        let (sys, log) = setup(Some("0"), Some("0"));
        let (result, out) = run(
            &log,
            script(vec![events(&[record(5, 5)]), step]),
            &Options::default(),
        );
        assert_eq!(result.unwrap().stop, stop);
        assert!(out.contains(r#""kind":"double""#));
        assert_eq!(sys.get(SINGLE), "0");
        assert_eq!(sys.get(DOUBLE), "0");
        assert_eq!(log.writes.borrow().len(), 4);
    }
}

#[test]
fn source_errors_restore_and_report_the_error() {
    let (sys, log) = setup(Some("0"), Some("0"));
    let (result, _) = run(&log, script(vec![Err(Error::Gone)]), &Options::default());
    assert!(matches!(result, Err(Error::Gone)));
    assert_eq!(sys.get(SINGLE), "0");
    assert_eq!(sys.get(DOUBLE), "0");
    assert_eq!(log.writes.borrow().len(), 4);
}

#[test]
fn short_record_is_an_error_and_restores() {
    let (sys, log) = setup(Some("0"), None);
    let mut bytes = record(4, 1);
    bytes.truncate(RECORD - 3);
    let (result, out) = run(
        &log,
        script(vec![Ok(Wake::Events(bytes))]),
        &Options::default(),
    );
    assert!(matches!(result, Err(Error::Invalid { .. })));
    assert!(out.is_empty());
    assert_eq!(sys.get(SINGLE), "0");
    assert_eq!(log.writes.borrow().len(), 2);
}

#[test]
fn failing_to_enable_the_second_restores_the_first() {
    let (sys, mut log) = setup(Some("0"), Some("0"));
    log.fail_on = Some(("doubletap_en", "1"));
    let (result, _) = run(&log, script(vec![]), &Options::default());
    match result {
        Err(Error::Io(path, _)) => assert!(path.ends_with("doubletap_en")),
        other => panic!("{other:?}"),
    }
    assert_eq!(sys.get(SINGLE), "0");
    assert_eq!(sys.get(DOUBLE), "0");
    let writes = log.writes.borrow();
    assert_eq!(writes.len(), 4);
    assert_eq!(writes[2], (SINGLE.to_string(), "0".to_string()));
}

#[test]
fn failed_restore_is_an_error_even_after_success() {
    let (_sys, mut log) = setup(Some("0"), Some("0"));
    log.fail_on = Some(("singletap_en", "0"));
    let (result, _) = run(&log, script(vec![Ok(Wake::Timeout)]), &Options::default());
    match result {
        Err(e @ Error::Restore { .. }) => {
            assert_eq!(e.kind(), "restore");
            assert!(e.to_string().contains("singletap_en"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(log.writes.borrow().last().unwrap().0, DOUBLE);
}

#[test]
fn failed_restore_keeps_the_earlier_error_in_its_message() {
    let (_sys, mut log) = setup(Some("0"), None);
    log.fail_on = Some(("singletap_en", "0"));
    let (result, _) = run(&log, script(vec![Err(Error::Gone)]), &Options::default());
    let message = result.unwrap_err().to_string();
    assert!(message.contains("went away"), "{message}");
}

struct Unplugged<'a>(&'a Sys);

impl EventSource for Unplugged<'_> {
    fn wait(&mut self) -> Result<Wake> {
        std::fs::remove_dir_all(self.0.sys().join("bus/iio/devices/iio:device0")).unwrap();
        Err(Error::Gone)
    }
}

#[test]
fn switches_that_vanish_with_the_device_are_not_a_restore_error() {
    let (sys, log) = setup(Some("0"), Some("0"));
    let result = watch::run(
        &log.inner,
        &log,
        "iio:device0",
        || Ok(Unplugged(&sys)),
        &mut Vec::new(),
        &Options::default(),
    );
    assert!(matches!(result, Err(Error::Gone)), "{result:?}");
}

struct Closed;

impl io::Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn closed_stdout_restores_without_panicking() {
    let (sys, log) = setup(Some("0"), Some("0"));
    let mut out = Closed;
    let source = script(vec![events(&[record(4, 1)])]);
    let result = watch::run(
        &log.inner,
        &log,
        "iio:device0",
        || Ok(source),
        &mut out,
        &Options::default(),
    );
    match result {
        Err(Error::Io(place, e)) => {
            assert_eq!(place, "stdout");
            assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(sys.get(SINGLE), "0");
    assert_eq!(sys.get(DOUBLE), "0");
}

#[test]
fn opening_failure_writes_nothing() {
    let (_sys, log) = setup(Some("0"), None);
    let mut out = Vec::new();
    let result = watch::run::<Script>(
        &log.inner,
        &log,
        "iio:device0",
        || Err(Error::Io("dev".into(), io::ErrorKind::NotFound.into())),
        &mut out,
        &Options::default(),
    );
    assert!(matches!(result, Err(Error::Io(..))));
    assert!(log.writes.borrow().is_empty());
}

#[test]
fn unexpected_enable_value_is_invalid() {
    let (_sys, log) = setup(Some("2"), None);
    let (result, _) = run(&log, script(vec![]), &Options::default());
    assert!(matches!(result, Err(Error::Invalid { .. })));
    assert!(log.writes.borrow().is_empty());
}
