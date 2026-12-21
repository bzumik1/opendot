mod common;

use bootctl::confirm::SIGNED_STATEMENT_BYTES;
use bootctl::{BootReason, remote};
use std::collections::HashSet;
use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const CYCLES: u8 = 20;
const WAIT: Duration = Duration::from_secs(120);
const MIN_OFF: Duration = Duration::from_secs(10);
type Reply = [u8; SIGNED_STATEMENT_BYTES];

enum Event {
    Off(u8),
    On(u8),
    Report(u8, Box<Reply>),
    Failed,
    End,
}

struct Series {
    events: Receiver<(Duration, Event)>,
    queries: Sender<[u8; 40]>,
    last: Option<Duration>,
    wait: Duration,
}

impl Series {
    fn next(&mut self) -> Option<Event> {
        let (at, event) = self.events.recv_timeout(self.wait).ok()?;
        if let Some(last) = self.last {
            let elapsed = at.checked_sub(last)?;
            if elapsed.is_zero() || elapsed > self.wait {
                return None;
            }
        }
        self.last = Some(at);
        Some(event)
    }

    fn check(mut self, pin: &[u8; 32]) -> Option<&'static str> {
        let mut baseline = None;
        let mut ids = HashSet::new();
        for cycle in 0..=CYCLES {
            if cycle != 0 {
                if !matches!(self.next()?, Event::Off(n) if n == cycle) {
                    return None;
                }
                let off = self.last?;
                if !matches!(self.next()?, Event::On(n) if n == cycle)
                    || self.last?.checked_sub(off)? < MIN_OFF
                {
                    return None;
                }
            }
            let start = Instant::now();
            let observation = remote::probe_via(pin, |query| {
                self.queries
                    .send(query)
                    .map_err(|_| io::ErrorKind::BrokenPipe)?;
                match self.next() {
                    Some(Event::Report(n, reply)) if n == cycle => Ok(*reply),
                    _ => Err(io::ErrorKind::InvalidData.into()),
                }
            })
            .ok()?;
            let record = observation.current?;
            let running = observation.seen.running;
            let boot = running.boot();
            if start.elapsed() > self.wait
                || !observation.seen.committed
                || boot.slot != record.active
                || boot.reason != BootReason::Normal
                || boot.trial
                || boot.fail_count != 0
                || boot.record_seq != record.seq
                || !running.build().is_complete()
                || *running.boot_id() == [0; 16]
                || !ids.insert(*running.boot_id())
            {
                return None;
            }
            let identity = (record, *running.build());
            if *baseline.get_or_insert(identity) != identity {
                return None;
            }
        }
        if !matches!(self.next()?, Event::End) {
            return None;
        }
        match self.events.recv_timeout(self.wait) {
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Some("consistent signed observations and witness sequence only")
            }
            _ => None,
        }
    }
}

use bootctl::{Snapshot, mem::MemStore};
use common::{boot_id, build, device_key, identity, info, record, running_as};
use std::thread;

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Reset,
    Short,
    Gap,
    Extra,
    Truncated,
    Missing,
    Reversed,
    Equal,
    AtLimit,
    Late,
    WrongCycle,
    EarlierFailure,
    Key,
    Replay,
    Corrupt,
    BaselineId,
    Duplicate,
    Trial,
    Fail,
    Manual,
    Stale,
    Sequence,
    Record,
    Slot,
    Uncommitted,
    Fit,
    Digest,
    Length,
    Incomplete,
}

fn fixture(fault: Fault, target: u8) -> bool {
    use Fault::*;
    let (send, events) = mpsc::channel();
    let (queries, receive) = mpsc::channel();
    let worker = thread::spawn(move || {
        let mut saved = Option::<Reply>::None;
        let emit = |ms, event| send.send((Duration::from_millis(ms), event)).ok();
        let mut delay = 0;
        for n in 0..=CYCLES {
            let f = if n == target { fault } else { None };
            let t = u64::from(n) * 20000 + delay;
            if f == EarlierFailure {
                emit(t, Event::Failed)?;
            }
            if n > 0 {
                if f != Missing {
                    emit(
                        t,
                        if f == Reversed {
                            Event::On(n)
                        } else {
                            Event::Off(n + u8::from(f == Gap))
                        },
                    )?;
                }
                let on = match f {
                    Reset => t - 1,
                    Short => t + 9999,
                    Equal => t,
                    _ => t + 10000,
                };
                emit(on, Event::On(n))?;
            }
            let query = receive.recv_timeout(WAIT).ok()?;
            let slot = if f == Slot {
                bootctl::Slot::B
            } else {
                bootctl::Slot::A
            };
            let seq = 7 + u32::from(f == Sequence);
            let mut rec = record(seq, slot, [build(1), build(2)]);
            if f == Record {
                rec.commit_time += 1;
            }
            if f == Uncommitted {
                rec.active = slot.other();
            }
            let raw = rec.encode().ok()?;
            let snapshot = Snapshot::load(&mut MemStore::with_copies(raw.clone(), raw));
            let reason = match f {
                Manual => BootReason::Manual,
                Trial => BootReason::Trial,
                _ => BootReason::Normal,
            };
            let mut boot = info(slot, reason, seq + u32::from(f == Stale));
            boot.fail_count = u32::from(f == Fail);
            let id = match f {
                BaselineId => 0,
                Duplicate => 1,
                _ => u32::from(n),
            };
            let mut image = identity(build(1 + slot.index()));
            match f {
                Fit => image.fit_sha256[31] ^= 1,
                Digest => image.system.sha256[31] ^= 1,
                Length => image.system.bytes *= 2,
                Incomplete => image.system.sha256[..8].fill(0),
                _ => {}
            }
            let running = running_as(&boot, &boot_id(id), &image);
            let mut reply =
                remote::report_query(&device_key(1 + u8::from(f == Key)), query, || {
                    Ok((running, snapshot))
                })
                .ok()?;
            if f == Replay {
                reply = saved?;
            }
            saved = Some(reply);
            if f == Corrupt {
                reply[0] ^= 1;
            }
            let extra = match f {
                AtLimit => 119000,
                Late => 119001,
                _ => 0,
            };
            delay += extra;
            let at = t + 11000 + extra;
            emit(
                at,
                Event::Report(n + u8::from(f == WrongCycle), Box::new(reply)),
            )?;
        }
        if fault != Truncated {
            emit(412000 + delay, Event::End)?;
        }
        if fault == Extra {
            emit(420000 + delay, Event::Off(21))?;
        }
        Some(())
    });
    let result = Series {
        events,
        queries,
        last: Option::None,
        wait: WAIT,
    }
    .check(&device_key(1).verifying_key().to_bytes());
    worker.join().unwrap();
    result.is_some()
}

#[test]
fn accepts_exact_series_at_minimum_off_interval() {
    assert!(fixture(Fault::None, 0));
}

#[test]
fn report_deadline_includes_the_last_millisecond() {
    assert!(fixture(Fault::AtLimit, 2));
    assert!(!fixture(Fault::Late, 2));
}

#[test]
fn rejects_broken_witness_or_attempt_history() {
    use Fault::*;
    for f in [
        Reset,
        Short,
        Gap,
        Extra,
        Truncated,
        Missing,
        Reversed,
        Equal,
        WrongCycle,
        EarlierFailure,
    ] {
        assert!(!fixture(f, 2));
    }
}

#[test]
fn rejects_changed_or_invalid_signed_observations() {
    use Fault::*;
    for f in [
        Key,
        Replay,
        Corrupt,
        BaselineId,
        Duplicate,
        Trial,
        Fail,
        Manual,
        Stale,
        Sequence,
        Record,
        Slot,
        Uncommitted,
        Fit,
        Digest,
        Length,
        Incomplete,
    ] {
        assert!(!fixture(f, 3));
    }
    assert!(!fixture(Fail, 0));
    assert!(!fixture(EarlierFailure, 0));
    assert!(!fixture(Corrupt, CYCLES));
}

#[test]
fn silent_source_times_out() {
    let (_send, events) = mpsc::channel();
    let (queries, _receive) = mpsc::channel();
    let series = Series {
        events,
        queries,
        last: None,
        wait: Duration::from_millis(10),
    };
    assert!(
        series
            .check(&device_key(1).verifying_key().to_bytes())
            .is_none()
    );
}
