use crate::{
    Error, Result,
    files::{self, Files, Writes},
    json,
    tap::{self, Debounce, EventSource, Monitor, Next, TapKind},
};
use std::{io, io::Write, time::Duration};

const KINDS: [TapKind; 2] = [TapKind::Single, TapKind::Double];

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub count: Option<u64>,
    pub debounce: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            count: None,
            debounce: Debounce::DEFAULT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Count,
    Timeout,
    Signal,
}

impl Stop {
    pub fn as_str(self) -> &'static str {
        match self {
            Stop::Count => "count",
            Stop::Timeout => "timeout",
            Stop::Signal => "signal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub stop: Stop,
    pub events: u64,
    pub ignored: u64,
    pub debounced: u64,
}

fn line(out: &mut impl Write, text: &str) -> Result<()> {
    writeln!(out, "{text}")
        .and_then(|()| out.flush())
        .map_err(|e| Error::Io("stdout".into(), e))
}

fn enable(
    files: &dyn Files,
    writes: &dyn Writes,
    device: &str,
    wanted: [bool; 2],
    enabled: &mut Vec<String>,
) -> Result<()> {
    for (kind, wanted) in KINDS.into_iter().zip(wanted) {
        if !wanted {
            continue;
        }
        let path = tap::path(device, kind);
        match files::text(files, &path)?.as_str() {
            "0" => {
                enabled.push(path.clone());
                writes
                    .write(&path, "1")
                    .map_err(|e| Error::Io(path.clone(), e))?;
            }
            "1" => {}
            other => {
                return Err(Error::invalid(path, format!("unexpected value {other:?}")));
            }
        }
    }
    Ok(())
}

fn listen<S: EventSource>(
    source: &mut S,
    out: &mut impl Write,
    options: &Options,
) -> Result<Summary> {
    let mut monitor = Monitor::new(source, Debounce::new(options.debounce));
    let mut events = 0;
    let stop = loop {
        if options.count.is_some_and(|count| events >= count) {
            break Stop::Count;
        }
        match monitor.step()? {
            Next::Event(event) => {
                line(out, &json::tap_event(&event))?;
                events += 1;
            }
            Next::Timeout => break Stop::Timeout,
            Next::Stopped => break Stop::Signal,
        }
    };
    Ok(Summary {
        stop,
        events,
        ignored: monitor.ignored,
        debounced: monitor.debounced,
    })
}

fn restore(writes: &dyn Writes, enabled: &[String]) -> Option<(Vec<String>, io::Error)> {
    let mut failed = Vec::new();
    let mut first = None;
    for path in enabled {
        if let Err(e) = writes.write(path, "0") {
            failed.push(path.clone());
            first.get_or_insert(e);
        }
    }
    first.map(|e| (failed, e))
}

pub fn run<S: EventSource>(
    files: &dyn Files,
    writes: &dyn Writes,
    device: &str,
    open: impl FnOnce() -> Result<S>,
    out: &mut impl Write,
    options: &Options,
) -> Result<Summary> {
    let support = tap::support(files, device)?;
    if !support.any() {
        return Err(Error::Unsupported);
    }
    let mut source = open()?;
    let mut enabled = Vec::new();
    let outcome = enable(
        files,
        writes,
        device,
        [support.single, support.double],
        &mut enabled,
    )
    .and_then(|()| listen(&mut source, out, options));
    let failed = restore(writes, &enabled);
    drop(source);
    match (outcome, failed) {
        (Ok(summary), None) => {
            line(out, &json::summary(&summary))?;
            Ok(summary)
        }
        (Err(e), None) => Err(e),
        (Err(Error::Gone), Some((_, e))) if e.kind() == io::ErrorKind::NotFound => Err(Error::Gone),
        (outcome, Some((paths, source))) => Err(Error::Restore {
            paths,
            source,
            earlier: outcome.err().map(|e| e.to_string()),
        }),
    }
}
