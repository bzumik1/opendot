use crate::proto::Message;
use std::{
    io::{self, Write},
    os::unix::net::UnixStream,
    sync::{Mutex, MutexGuard, PoisonError},
};

const LIST_BINARY_SENSOR: u32 = 12;
const LIST_TEXT_SENSOR: u32 = 18;
const BINARY_SENSOR_STATE: u32 = 21;
const TEXT_SENSOR_STATE: u32 = 27;
const DIAGNOSTIC: u64 = 2;
const RING_PROBLEM: &str = "ring_problem";
const VOICE_CONTROL: &str = "voice_control";
const VOICE_NOTICE: &str = "voice_notice";
const NO_NOTICE: &str = "none";
const CHECK_THE_RESULT: &str = "The last request was cancelled, check its result";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(feature = "simulated-peripherals"), allow(dead_code))]
pub enum Control {
    Muted,
    #[default]
    MuteUnknown,
    Blocked,
    Verifying,
    Ready,
}

impl Control {
    pub fn name(self) -> &'static str {
        match self {
            Self::Muted => "muted",
            Self::MuteUnknown => "mute_unknown",
            Self::Blocked => "blocked",
            Self::Verifying => "verifying",
            Self::Ready => "ready",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub problem: Option<bool>,
    pub control: Control,
    pub notice: bool,
}

#[cfg(feature = "simulated-peripherals")]
impl Report {
    pub fn problem_name(self) -> &'static str {
        match self.problem {
            None => "unknown",
            Some(true) => "yes",
            Some(false) => "no",
        }
    }
}

#[derive(Default)]
struct Inner {
    report: Report,
    revision: u64,
    next_id: u64,
    listeners: Vec<(u64, UnixStream)>,
}

#[derive(Default)]
pub struct Diagnostics {
    notice_only: bool,
    inner: Mutex<Inner>,
}

impl Diagnostics {
    pub fn notice_only() -> Self {
        Self {
            notice_only: true,
            ..Self::default()
        }
    }

    pub fn publish_notice(&self, notice: bool) {
        self.publish(Report {
            notice,
            ..Report::default()
        });
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn publish(&self, report: Report) {
        let mut inner = self.lock();
        if inner.report == report {
            return;
        }
        inner.report = report;
        inner.revision += 1;
        for (_, waker) in &inner.listeners {
            let _ = (&*waker).write(&[0]);
        }
    }

    pub fn attach(&self) -> io::Result<Link<'_>> {
        let (wake, waker) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        let mut inner = self.lock();
        inner.next_id += 1;
        let id = inner.next_id;
        inner.listeners.push((id, waker));
        Ok(Link {
            diagnostics: self,
            id,
            wake,
            subscribed: false,
            reported: None,
        })
    }
}

pub struct Link<'a> {
    diagnostics: &'a Diagnostics,
    id: u64,
    pub wake: UnixStream,
    subscribed: bool,
    reported: Option<u64>,
}

impl Link<'_> {
    pub fn subscribe(&mut self) {
        self.subscribed = true;
        self.reported = None;
    }

    pub fn pending(&self) -> Option<(u64, Report)> {
        let inner = self.diagnostics.lock();
        (self.subscribed && self.reported != Some(inner.revision))
            .then_some((inner.revision, inner.report))
    }

    pub fn reported(&mut self, revision: u64) {
        self.reported = Some(revision);
    }
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        self.diagnostics
            .lock()
            .listeners
            .retain(|(id, _)| *id != self.id);
    }
}

type Packet = (u32, Vec<u8>);

impl Link<'_> {
    pub fn entities(&self, key: fn(&str) -> u32) -> Vec<Packet> {
        let text = |id, name| {
            (
                LIST_TEXT_SENSOR,
                Message::default()
                    .string(1, id)
                    .fixed32(2, key(id))
                    .string(3, name)
                    .uint(7, DIAGNOSTIC)
                    .into_bytes(),
            )
        };
        let mut packets = Vec::new();
        if !self.diagnostics.notice_only {
            let problem = Message::default()
                .string(1, RING_PROBLEM)
                .fixed32(2, key(RING_PROBLEM))
                .string(3, "Ring problem")
                .string(5, "problem")
                .uint(9, DIAGNOSTIC)
                .into_bytes();
            packets.push((LIST_BINARY_SENSOR, problem));
            packets.push(text(VOICE_CONTROL, "Voice control"));
        }
        packets.push(text(VOICE_NOTICE, "Voice notice"));
        packets
    }

    pub fn states(&self, key: fn(&str) -> u32, report: Report) -> Vec<Packet> {
        let text = |id, state| {
            (
                TEXT_SENSOR_STATE,
                Message::default()
                    .fixed32(1, key(id))
                    .string(2, state)
                    .into_bytes(),
            )
        };
        let mut packets = Vec::new();
        if !self.diagnostics.notice_only {
            let problem = Message::default()
                .fixed32(1, key(RING_PROBLEM))
                .bool(2, report.problem == Some(true))
                .bool(3, report.problem.is_none())
                .into_bytes();
            packets.push((BINARY_SENSOR_STATE, problem));
            packets.push(text(VOICE_CONTROL, report.control.name()));
        }
        packets.push(text(
            VOICE_NOTICE,
            if report.notice {
                CHECK_THE_RESULT
            } else {
                NO_NOTICE
            },
        ));
        packets
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Fields, Value};

    fn key(id: &str) -> u32 {
        id.len() as u32
    }

    #[test]
    fn notice_only_exposes_one_diagnostic_and_replays_its_current_value() {
        let diagnostics = Diagnostics::notice_only();
        let mut link = diagnostics.attach().unwrap();
        let notice_key = |id: &str| {
            assert_eq!(id, "voice_notice");
            42
        };
        let entities = link.entities(notice_key);
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].0, LIST_TEXT_SENSOR);
        for notice in [false, true, true, false] {
            diagnostics.publish_notice(notice);
            link.subscribe();
            let (revision, report) = link.pending().unwrap();
            let expected = if notice { CHECK_THE_RESULT } else { NO_NOTICE };
            let payload = Message::default()
                .fixed32(1, 42)
                .string(2, expected)
                .into_bytes();
            assert_eq!(
                link.states(notice_key, report),
                [(TEXT_SENSOR_STATE, payload)]
            );
            link.reported(revision);
            diagnostics.publish_notice(notice);
            assert!(link.pending().is_none());
        }
    }

    #[test]
    fn the_ring_problem_is_yes_no_or_unknown() {
        let diagnostics = Diagnostics::default();
        let link = diagnostics.attach().unwrap();
        for (problem, expected) in [
            (None, vec![(1, 12), (3, 1)]),
            (Some(false), vec![(1, 12)]),
            (Some(true), vec![(1, 12), (2, 1)]),
        ] {
            let report = Report {
                problem,
                ..Report::default()
            };
            let (kind, payload) = &link.states(key, report)[0];
            let fields: Vec<_> = Fields::new(payload)
                .map(|field| match field.unwrap() {
                    (field, Value::Fixed32(value)) => (field, u64::from(value)),
                    (field, Value::Varint(value)) => (field, value),
                    other => panic!("{other:?}"),
                })
                .filter(|(_, value)| *value != 0)
                .collect();
            assert_eq!((*kind, fields), (BINARY_SENSOR_STATE, expected));
        }
    }

    #[test]
    fn every_listener_gets_each_change_once_and_after_subscribing_again() {
        let diagnostics = Diagnostics::default();
        let mut links = [diagnostics.attach().unwrap(), diagnostics.attach().unwrap()];
        assert!(links.iter().all(|link| link.pending().is_none()));
        let ready = Report {
            problem: Some(false),
            control: Control::Ready,
            notice: false,
        };
        diagnostics.publish(ready);
        for link in &mut links {
            link.subscribe();
            let (revision, report) = link.pending().unwrap();
            assert_eq!(report, ready);
            link.reported(revision);
            assert!(link.pending().is_none());
        }
        diagnostics.publish(ready);
        assert!(links.iter().all(|link| link.pending().is_none()));
        diagnostics.publish(Report::default());
        assert!(links.iter().all(|link| link.pending().is_some()));
        links[0].subscribe();
        drop(links);
        assert!(diagnostics.lock().listeners.is_empty());
    }
}
