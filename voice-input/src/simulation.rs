pub use micprobe::mute::SYNTHETIC_LATENCY_MS;

use crate::{Captured, Clock, Polarity, SimulatedSwitch, input::sealed::Sealed};
use micprobe::{
    frame::{UL9_CHANNELS, UL9_RATE},
    mute::{Policy, SW_MUTE_DEVICE},
    mute_events::{EVENT_BYTES, EventDevice, InputEvent},
    mute_sensor::{EV_SW, Opener, SwitchDevice},
};
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

pub const START_NS: u64 = 10_000_000_000;
pub const LONGEST_BLOCK: u64 = 1500;
pub const POLARITY: Polarity = Polarity::SetMeansMuted;

pub const MAX_DRIFT_PPM: i32 = 10_000;

const NS: u128 = 1_000_000_000;
const MILLION: u128 = 1_000_000;
const ENODEV: i32 = 19;
const SYN_DROPPED: u16 = 3;
const PRESSED: i32 = 0x6000_0000;
const REFERENCE: i32 = -0x6000_0000;
const UNWIRED: i32 = 0x3333_3300;
const SPEECH_FACTOR: u64 = 6;
const SPEECH_SCALE: i32 = 1 << 16;

pub fn policy(latency_ms: u32) -> Policy {
    Policy::synthetic_with_latency(UL9_RATE, latency_ms)
}

#[derive(Clone, Copy)]
struct Segment {
    frame: u64,
    ns: u64,
    ppm: i32,
}

impl Segment {
    fn rate_millionths(self) -> u128 {
        u128::from(UL9_RATE) * u128::from(1_000_000_u32.saturating_add_signed(self.ppm))
    }

    fn ns(self, frame: u64) -> u64 {
        let frames = u128::from(frame.saturating_sub(self.frame));
        self.ns + (frames * NS * MILLION).div_ceil(self.rate_millionths()) as u64
    }

    fn frame(self, ns: u64) -> u64 {
        let elapsed = u128::from(ns.saturating_sub(self.ns));
        self.frame + (elapsed * self.rate_millionths() / (NS * MILLION)) as u64
    }
}

#[derive(Clone)]
pub struct Timebase(Arc<Mutex<Segment>>);

impl Default for Timebase {
    fn default() -> Timebase {
        Timebase(Arc::new(Mutex::new(Segment {
            frame: 0,
            ns: START_NS,
            ppm: 0,
        })))
    }
}

impl Timebase {
    fn lock(&self) -> MutexGuard<'_, Segment> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn ns(&self, frame: u64) -> u64 {
        self.lock().ns(frame)
    }

    pub fn frame(&self, ns: u64) -> u64 {
        self.lock().frame(ns)
    }

    fn drift(&self, frame: u64, ppm: i32) {
        let mut segment = self.lock();
        *segment = Segment {
            frame,
            ns: segment.ns(frame),
            ppm: ppm.clamp(-MAX_DRIFT_PPM, MAX_DRIFT_PPM),
        };
    }
}

pub fn sample(frame: u64, channel: usize, pressed: bool) -> i32 {
    let mut x =
        (frame as u32).wrapping_mul(0x9E37_79B1) ^ (channel as u32 + 1).wrapping_mul(0x85EB_CA6B);
    x = (x ^ (x >> 15)).wrapping_mul(0x2C1B_3C6D);
    x = (x ^ (x >> 12)).wrapping_mul(0x297A_2D39);
    x ^= x >> 15;
    let noise = ((x >> 11) as i32 - (1 << 20)) << 8;
    match channel {
        0..3 if pressed => noise + PRESSED,
        0..3 => noise,
        3 => noise + UNWIRED,
        _ => noise + REFERENCE,
    }
}

#[derive(Default)]
struct Kernel {
    state: bool,
    edges: VecDeque<(u64, bool)>,
    queue: VecDeque<InputEvent>,
    gone_until_ns: u64,
}

impl Kernel {
    fn report(&mut self, at_ns: u64, kind: u16, code: u16, value: i32) {
        for (kind, code, value) in [(kind, code, value), (0, 0, 0)] {
            self.queue.push_back(InputEvent {
                sec: (at_ns / 1_000_000_000) as i64,
                usec: (at_ns % 1_000_000_000 / 1_000) as i64,
                kind,
                code,
                value,
            });
        }
    }

    fn deliver(&mut self, now_ns: u64) {
        while let Some((at_ns, value)) = self.edges.pop_front_if(|e| e.0 <= now_ns) {
            if self.state != value {
                self.state = value;
                self.report(at_ns, EV_SW as u16, SW_MUTE_DEVICE as u16, i32::from(value));
            }
        }
    }
}

#[derive(Clone)]
pub struct Switch {
    kernel: Arc<Mutex<Kernel>>,
    clock: Clock,
}

pub struct Device {
    switch: Switch,
    opened_ns: u64,
}

impl Switch {
    fn lock(&self) -> MutexGuard<'_, Kernel> {
        self.kernel.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn schedule_edge(&self, at_ns: u64, value: bool) {
        let mut kernel = self.lock();
        let after = kernel
            .edges
            .back()
            .map_or(0, |edge| edge.0.saturating_add(1));
        kernel.edges.push_back((at_ns.max(after), value));
    }

    pub fn lose_events(&self) {
        let now_ns = (self.clock)();
        self.lock().report(now_ns, 0, SYN_DROPPED, 0);
    }

    pub fn unplug(&self, ns: u64) {
        self.lock().gone_until_ns = (self.clock)() + ns;
    }
}

impl Sealed for Switch {}

impl SimulatedSwitch for Switch {}

impl Opener for Switch {
    type Device = Device;

    fn open(&mut self) -> io::Result<Device> {
        let opened_ns = (self.clock)();
        let mut kernel = self.lock();
        if opened_ns < kernel.gone_until_ns {
            return Err(io::ErrorKind::NotFound.into());
        }
        kernel.queue.clear();
        drop(kernel);
        Ok(Device {
            switch: self.clone(),
            opened_ns,
        })
    }
}

fn set_bit(n: usize, buf: &mut [u8]) -> usize {
    buf.fill(0);
    buf[n / 8] |= 1 << (n % 8);
    buf.len()
}

impl SwitchDevice for Device {
    fn name(&mut self) -> io::Result<String> {
        Ok("simulated switch".into())
    }

    fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Ok(set_bit(EV_SW, buf))
    }

    fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Ok(set_bit(SW_MUTE_DEVICE, buf))
    }

    fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let now_ns = (self.switch.clock)();
        let mut kernel = self.switch.lock();
        if self.opened_ns < kernel.gone_until_ns {
            return Err(io::Error::from_raw_os_error(ENODEV));
        }
        kernel.deliver(now_ns);
        let written = set_bit(SW_MUTE_DEVICE, buf);
        if !kernel.state {
            buf.fill(0);
        }
        Ok(written)
    }
}

impl EventDevice for Device {
    fn require_released_mute_key(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn use_monotonic_clock(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn read_events(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut kernel = self.switch.lock();
        if self.opened_ns < kernel.gone_until_ns {
            return Err(io::Error::from_raw_os_error(ENODEV));
        }
        let mut written = 0;
        for out in buf.as_chunks_mut::<EVENT_BYTES>().0 {
            let Some(event) = kernel.queue.pop_front() else {
                break;
            };
            *out = event.encode();
            written += EVENT_BYTES;
        }
        if written == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(written)
    }
}

pub struct Microphones {
    switch: Switch,
    timebase: Timebase,
    frame: u64,
    random: u64,
    presses: Vec<(u64, u64)>,
    clock_error_ns: u64,
    speech: Option<(u64, Arc<[i16]>)>,
}

impl Microphones {
    pub fn new(clock: Clock, seed: u64) -> Microphones {
        Microphones {
            switch: Switch {
                kernel: Arc::default(),
                clock,
            },
            timebase: Timebase::default(),
            frame: 0,
            random: seed | 1,
            presses: Vec::new(),
            clock_error_ns: 0,
            speech: None,
        }
    }

    pub fn switch(&self) -> Switch {
        self.switch.clone()
    }

    pub fn timebase(&self) -> Timebase {
        self.timebase.clone()
    }

    pub fn drift(&mut self, ppm: i32) {
        self.timebase.drift(self.frame, ppm);
    }

    pub fn frame(&self) -> u64 {
        self.frame
    }

    pub fn random(&mut self, below: u64) -> u64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        self.random % below
    }

    pub fn pressed(&self, frame: u64) -> bool {
        self.presses
            .iter()
            .any(|&(from, to)| (from..to).contains(&frame))
    }

    pub fn press(&mut self, latency: u64) -> (u64, u64) {
        let at = self.frame + self.random(LONGEST_BLOCK);
        self.presses.push((at, u64::MAX));
        self.edge(at + latency, true);
        (at, at + latency)
    }

    pub fn release(&mut self, after: u64) -> Option<u64> {
        let (from, to) = self.presses.last_mut().filter(|p| p.1 == u64::MAX)?;
        *to = self.frame.max(*from) + after;
        let at = *to;
        self.edge(at, false);
        Some(at)
    }

    fn edge(&mut self, frame: u64, value: bool) {
        let at_ns = self.timebase.ns(frame);
        self.switch.schedule_edge(at_ns, value);
    }

    pub fn lose_frames(&mut self, frames: u64) {
        self.frame += frames;
    }

    pub fn say(&mut self, speech: Arc<[i16]>) -> (u64, u64) {
        let end = self.frame + speech.len() as u64 * SPEECH_FACTOR;
        self.speech = Some((self.frame, speech));
        (self.frame, end)
    }

    fn spoken(&self, frame: u64) -> i32 {
        let Some((start, speech)) = &self.speech else {
            return 0;
        };
        let Some(at) = frame.checked_sub(*start) else {
            return 0;
        };
        let value = |index: u64| {
            let sample = speech.get(index as usize).copied().unwrap_or(0);
            i32::from(sample) * (SPEECH_SCALE / SPEECH_FACTOR as i32)
        };
        let (index, part) = (at / SPEECH_FACTOR, (at % SPEECH_FACTOR) as i32);
        value(index) * (SPEECH_FACTOR as i32 - part) + value(index + 1) * part
    }

    pub fn mistime(&mut self, ns: u64) {
        self.clock_error_ns = ns;
    }

    pub fn block(&mut self) -> (Vec<Vec<i32>>, Captured) {
        let longest = if self.random(8) == 0 {
            7
        } else {
            LONGEST_BLOCK
        };
        let frames = 1 + self.random(longest);
        self.block_of(frames)
    }

    pub fn block_of(&mut self, frames: u64) -> (Vec<Vec<i32>>, Captured) {
        let range = self.frame..self.frame + frames;
        let block = (0..UL9_CHANNELS)
            .map(|channel| {
                range
                    .clone()
                    .map(|frame| {
                        let spoken = if channel < 3 { self.spoken(frame) } else { 0 };
                        sample(frame, channel, self.pressed(frame)).saturating_add(spoken)
                    })
                    .collect()
            })
            .collect();
        self.frame += frames;
        let captured = Captured {
            mono_ns: self.timebase.ns(self.frame) - std::mem::take(&mut self.clock_error_ns),
            uncertainty_ns: 0,
        };
        (block, captured)
    }
}
