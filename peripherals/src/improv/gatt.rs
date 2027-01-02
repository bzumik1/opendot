use super::{Attempt, Error, Session, Settings, State, discovery};
use crate::input::Event;
use std::time::Duration;

pub(super) const MTU: usize = 247;
const MAX_PACKET: usize = 100;
const REPEAT: Duration = Duration::from_secs(30);
const STATE: u16 = 7;
const ERROR: u16 = 10;
const COMMAND: u16 = 13;
const RESULT: u16 = 15;
const CAPABILITIES: u16 = 18;

pub const SCAN_RESPONSE: &[u8] = b"\x08\x09OpenDot";

pub fn advertisement(state: State) -> [u8; 31] {
    let mut data = [0; 31];
    data[..5].copy_from_slice(&[2, 1, 6, 17, 7]);
    data[5..21].copy_from_slice(&discovery::IMPROV_SERVICE);
    data[21..25].copy_from_slice(&[9, 0x16, 0x77, 0x46]);
    data[25..].copy_from_slice(&state.service_data());
    data
}

#[derive(Default)]
struct Prepared {
    bytes: Vec<u8>,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        self.bytes.fill(0);
        std::hint::black_box(&self.bytes);
    }
}

pub struct Connection<'a> {
    session: &'a mut Session,
    state: Option<State>,
    error: u8,
    mtu: usize,
    exchanged: bool,
    subscribed: [bool; 3],
    prepared: Prepared,
    traffic: Duration,
}

fn index(handle: u16) -> Option<usize> {
    [STATE, ERROR, RESULT].iter().position(|&id| id == handle)
}

fn failure(op: u8, handle: u16, error: u8) -> Vec<u8> {
    let [lo, hi] = handle.to_le_bytes();
    vec![1, op, lo, hi, error]
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        self.session.close();
    }
}

impl<'a> Connection<'a> {
    pub fn accept(session: &'a mut Session, now: Duration) -> Option<Self> {
        let state = session.poll(now)?;
        if state == State::Provisioning {
            return None;
        }
        Some(Self {
            session,
            state: Some(state),
            error: 0,
            mtu: 23,
            exchanged: false,
            subscribed: [false; 3],
            prepared: Prepared::default(),
            traffic: now,
        })
    }

    pub fn state(&self) -> Option<State> {
        self.state
    }

    fn notify(&self, out: &mut Vec<Vec<u8>>, handle: u16, value: &[u8]) {
        if index(handle).is_some_and(|i| self.subscribed[i]) {
            let mut pdu = vec![0x1b, handle as u8, 0];
            pdu.extend_from_slice(value);
            out.push(pdu);
        }
    }

    fn report(&mut self, out: &mut Vec<Vec<u8>>, error: u8) {
        if error != 0 || self.error != 0 {
            self.error = error;
            self.notify(out, ERROR, &[error]);
        }
    }

    fn refresh(&mut self, now: Duration, out: &mut Vec<Vec<u8>>) {
        let next = self.session.poll(now);
        if next == self.state {
            if let Some(state @ (State::AuthorizationRequired | State::Authorized)) = next
                && now.saturating_sub(self.traffic) >= REPEAT
            {
                self.traffic = now;
                self.notify(out, STATE, &[state as u8]);
            }
            return;
        }
        self.traffic = now;
        self.prepared = Prepared::default();
        if let Some(state) = next {
            if self.state == Some(State::Provisioning) {
                self.report(out, Error::UnableToConnect as u8);
            }
            self.notify(out, STATE, &[state as u8]);
        }
        self.state = next;
    }

    pub fn poll(&mut self, now: Duration) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        self.refresh(now, &mut out);
        out
    }

    pub fn input(&mut self, now: Duration, event: Event) -> Vec<Vec<u8>> {
        self.inputs(now, &[(now, event)])
    }

    pub(super) fn inputs(&mut self, now: Duration, events: &[(Duration, Event)]) -> Vec<Vec<u8>> {
        let mut out = self.poll(now);
        if self.state.is_some() {
            let _ = self.session.route_batch(now, events);
            self.refresh(now, &mut out);
        }
        out
    }

    pub fn active(&mut self, now: Duration, attempt: &Attempt) -> bool {
        self.session.active(now, attempt)
    }

    pub fn finish(&mut self, now: Duration, attempt: Attempt, persisted: bool) -> Vec<Vec<u8>> {
        let mut out = self.poll(now);
        if let Ok((state, result)) = self.session.finish(now, attempt, persisted) {
            self.notify(&mut out, STATE, &[state as u8]);
            self.notify(&mut out, RESULT, &result);
            self.state = None;
        } else {
            self.refresh(now, &mut out);
        }
        out
    }

    fn value(&self, handle: u16, state: State) -> Option<Vec<u8>> {
        match handle {
            STATE => Some(vec![state as u8]),
            ERROR => Some(vec![self.error]),
            COMMAND => None,
            RESULT => Some(Vec::new()),
            CAPABILITIES => Some(vec![0]),
            8 | 11 | 16 => Some(vec![self.subscribed[index(handle - 1)?] as u8, 0]),
            _ => discovery::fixed(handle),
        }
    }

    fn read(&self, handle: u16, state: State) -> Vec<u8> {
        let Some(value) = self.value(handle, state) else {
            return failure(10, handle, if handle == COMMAND { 2 } else { 1 });
        };
        let mut response = vec![0x0b];
        response.extend(value);
        response
    }

    fn prepare(&mut self, pdu: &[u8], handle: u16) -> Vec<u8> {
        let error = if pdu.len() < 5 {
            4
        } else if handle != COMMAND {
            write_error(handle)
        } else if self.state != Some(State::Authorized) || self.session.pressed.is_some() {
            8
        } else if usize::from(u16::from_le_bytes([pdu[3], pdu[4]])) != self.prepared.bytes.len() {
            7
        } else if pdu.len() == 5 || self.prepared.bytes.len() + pdu.len() - 5 > MAX_PACKET {
            13
        } else {
            if self.prepared.bytes.is_empty() {
                self.prepared.bytes.reserve_exact(MAX_PACKET);
            }
            self.prepared.bytes.extend_from_slice(&pdu[5..]);
            let mut response = pdu.to_vec();
            response[0] = 0x17;
            return response;
        };
        self.prepared = Prepared::default();
        failure(0x16, handle, error)
    }

    fn command(
        &mut self,
        now: Duration,
        bytes: &[u8],
        out: &mut Vec<Vec<u8>>,
        start: impl FnOnce(Attempt, Settings<'_>),
    ) {
        match self.session.begin(now, bytes) {
            Ok((attempt, settings)) => {
                self.report(out, 0);
                self.refresh(now, out);
                start(attempt, settings);
            }
            Err(error) => self.report(out, error as u8),
        }
    }

    pub fn request(
        &mut self,
        now: Duration,
        pdu: &[u8],
        start: impl FnOnce(Attempt, Settings<'_>),
    ) -> Vec<Vec<u8>> {
        self.traffic = now;
        let mut out = self.poll(now);
        let (Some(state), Some(&op)) = (self.state, pdu.first()) else {
            return out;
        };
        if op & 0x40 != 0 {
            return out;
        }
        let handle = pdu
            .get(1..3)
            .map_or(0, |h| u16::from_le_bytes([h[0], h[1]]));
        let reply = if pdu.len() > self.mtu {
            self.prepared = Prepared::default();
            failure(op, 0, 4)
        } else {
            match op {
                2 if self.exchanged => failure(op, 0, 6),
                2 if pdu.len() == 3 && handle >= 23 => {
                    self.mtu = MTU.min(usize::from(handle));
                    self.exchanged = true;
                    vec![3, MTU as u8, 0]
                }
                4 | 6 | 8 | 16 => discovery::discover(pdu, self.mtu, |h| self.value(h, state)),
                10 if pdu.len() == 3 => self.read(handle, state),
                0x12 if pdu.len() >= 3 => {
                    if handle == COMMAND {
                        if !self.prepared.bytes.is_empty() {
                            self.prepared = Prepared::default();
                            failure(op, handle, 0x0e)
                        } else {
                            self.command(now, &pdu[3..], &mut out, start);
                            vec![0x13]
                        }
                    } else if let Some(i) = handle.checked_sub(1).and_then(index) {
                        match pdu[3..] {
                            [bit @ 0..=1, 0] => {
                                self.subscribed[i] = bit == 1;
                                vec![0x13]
                            }
                            [_, _] => failure(op, handle, 0x13),
                            _ => failure(op, handle, 13),
                        }
                    } else {
                        failure(op, handle, write_error(handle))
                    }
                }
                0x16 => self.prepare(pdu, handle),
                0x18 => {
                    let queued = std::mem::take(&mut self.prepared);
                    match pdu {
                        [_, 0] => vec![0x19],
                        [_, 1] => {
                            if !queued.bytes.is_empty() {
                                self.command(now, &queued.bytes, &mut out, start);
                            }
                            vec![0x19]
                        }
                        _ => failure(op, 0, 4),
                    }
                }
                2 | 10 | 0x12 => failure(op, 0, 4),
                _ => failure(op, 0, 6),
            }
        };
        out.insert(0, reply);
        out
    }
}

fn write_error(handle: u16) -> u8 {
    if (1..=18).contains(&handle) { 3 } else { 1 }
}
