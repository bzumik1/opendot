mod common;

use common::{AGE_DRIFT, ROUNDING, anchor_after, at};
use micprobe::frame::{Layout, Sku};
use micprobe::mute::{Closed, Event, Gate, MuteReading, Policy, SW_MUTE_DEVICE};
use micprobe::mute_sensor::{
    EV_SW, MuteSensor, Opener, Polarity, ReadingQueue, Status, SwitchDevice, eviocgbit, eviocgname,
    eviocgsw,
};
use micprobe::synth::{Scene, render};
use micprobe::timeline::{Anchor, TimedReading};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;

#[derive(Default)]
struct World {
    open_errors: VecDeque<io::ErrorKind>,
    types: Vec<u8>,
    codes: Vec<u8>,
    state: Vec<u8>,
    query_errors: VecDeque<io::ErrorKind>,
    capability_error: bool,
    queries: u32,
}

fn bits(n: &[usize], len: usize) -> Vec<u8> {
    let mut b = vec![0u8; len];
    for &i in n {
        b[i / 8] |= 1 << (i % 8);
    }
    b
}

impl World {
    fn mute_capable() -> World {
        World {
            types: bits(&[0, EV_SW], 4),
            codes: bits(&[SW_MUTE_DEVICE], 4),
            state: bits(&[], 4),
            ..World::default()
        }
    }
}

struct FakeDevice(Rc<RefCell<World>>);
struct FakeOpener(Rc<RefCell<World>>);

fn copy(src: &[u8], dst: &mut [u8]) -> usize {
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
    src.len()
}

impl SwitchDevice for FakeDevice {
    fn name(&mut self) -> io::Result<String> {
        Ok("gpio-keys".to_string())
    }
    fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0.borrow().capability_error {
            return Err(io::ErrorKind::Other.into());
        }
        Ok(copy(&self.0.borrow().types, buf))
    }
    fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Ok(copy(&self.0.borrow().codes, buf))
    }
    fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut w = self.0.borrow_mut();
        w.queries += 1;
        if let Some(k) = w.query_errors.pop_front() {
            return Err(io::Error::from(k));
        }
        Ok(copy(&w.state, buf))
    }
}

impl Opener for FakeOpener {
    type Device = FakeDevice;
    fn open(&mut self) -> io::Result<FakeDevice> {
        if let Some(k) = self.0.borrow_mut().open_errors.pop_front() {
            return Err(io::Error::from(k));
        }
        Ok(FakeDevice(self.0.clone()))
    }
}

fn sensor(world: World, polarity: Polarity) -> (Rc<RefCell<World>>, MuteSensor<FakeOpener>) {
    let w = Rc::new(RefCell::new(world));
    (w.clone(), MuteSensor::new(FakeOpener(w), polarity))
}

fn set(w: &Rc<RefCell<World>>, on: bool) {
    w.borrow_mut().state = if on {
        bits(&[SW_MUTE_DEVICE], 4)
    } else {
        bits(&[], 4)
    };
}

#[test]
fn ioctl_requests_match_the_kernel_encoding() {
    assert_eq!(eviocgsw(8), 0x8008_451b);
    assert_eq!(eviocgbit(EV_SW as u32, 8), 0x8008_4525);
    assert_eq!(eviocgbit(0, 8), 0x8008_4520);
    assert_eq!(eviocgname(256), 0x8100_4506);
}

#[test]
fn unverified_polarity_never_gives_a_state() {
    let (w, mut s) = sensor(World::mute_capable(), Polarity::Unverified);
    for on in [false, true] {
        set(&w, on);
        let r = s.read();
        assert_eq!(r.reading, MuteReading::Unknown);
        assert_eq!(r.raw, Some(on));
        assert_eq!(r.status, Status::PolarityUnverified);
    }
    assert_eq!(s.device_name(), Some("gpio-keys"));
}

#[test]
fn declared_polarity_maps_the_bit() {
    let (w, mut s) = sensor(World::mute_capable(), Polarity::SetMeansMuted);
    set(&w, true);
    assert_eq!(s.read().reading, MuteReading::Muted);
    set(&w, false);
    assert_eq!(s.read().reading, MuteReading::Unmuted);
    let (w, mut s) = sensor(World::mute_capable(), Polarity::SetMeansUnmuted);
    set(&w, true);
    assert_eq!(s.read().reading, MuteReading::Unmuted);
    set(&w, false);
    assert_eq!(s.read().reading, MuteReading::Muted);
}

#[test]
fn input_without_switch_events_or_mute_switch_is_refused() {
    let mut no_sw = World::mute_capable();
    no_sw.types = bits(&[0, 1], 4);
    let (_, mut s) = sensor(no_sw, Polarity::SetMeansMuted);
    assert_eq!(s.read().status, Status::NoSwitchEvents);
    let mut other = World::mute_capable();
    other.codes = bits(&[0x05], 4);
    let (_, mut s) = sensor(other, Polarity::SetMeansMuted);
    let r = s.read();
    assert_eq!(
        (r.reading, r.status),
        (MuteReading::Unknown, Status::NoMuteSwitch)
    );
    let mut short = World::mute_capable();
    short.codes = vec![0xff];
    let (_, mut s) = sensor(short, Polarity::SetMeansMuted);
    assert_eq!(s.read().status, Status::NoMuteSwitch);
}

#[test]
fn excessive_bitmap_lengths_never_authorize_unmuted() {
    for index in 0..3 {
        let mut world = World::mute_capable();
        let reply = match index {
            0 => &mut world.types,
            1 => &mut world.codes,
            _ => &mut world.state,
        };
        reply.resize(micprobe::mute_sensor::BITMAP_BYTES + 1, 0);
        let (_, mut s) = sensor(world, Polarity::SetMeansMuted);
        let r = s.read();
        let expected = if index == 2 {
            Status::QueryFailed(io::ErrorKind::InvalidData)
        } else {
            Status::CapabilityFailed(io::ErrorKind::InvalidData)
        };
        assert_eq!((r.reading, r.status), (MuteReading::Unknown, expected));
    }
}

#[test]
fn short_state_bitmap_is_unknown() {
    let (w, mut s) = sensor(World::mute_capable(), Polarity::SetMeansMuted);
    w.borrow_mut().state = vec![0xff];
    let r = s.read();
    assert_eq!(
        (r.reading, r.status),
        (MuteReading::Unknown, Status::ShortBitmap)
    );
}

#[test]
fn open_failure_is_unknown_and_recovers_on_a_later_read() {
    let mut world = World::mute_capable();
    world.open_errors = VecDeque::from([io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied]);
    let (_, mut s) = sensor(world, Polarity::SetMeansMuted);
    assert_eq!(s.read().status, Status::OpenFailed(io::ErrorKind::NotFound));
    assert_eq!(
        s.read().status,
        Status::OpenFailed(io::ErrorKind::PermissionDenied)
    );
    let r = s.read();
    assert_eq!((r.reading, r.status), (MuteReading::Unmuted, Status::Ok));
    assert_eq!((s.opens(), s.failures()), (1, 2));
}

#[test]
fn query_error_drops_the_device_and_reopens() {
    let mut world = World::mute_capable();
    world.query_errors = VecDeque::from([io::ErrorKind::Other]);
    let (w, mut s) = sensor(world, Polarity::SetMeansMuted);
    let r = s.read();
    assert_eq!(r.reading, MuteReading::Unknown);
    assert_eq!(r.status, Status::QueryFailed(io::ErrorKind::Other));
    set(&w, true);
    assert_eq!(s.read().reading, MuteReading::Muted);
    assert_eq!(s.opens(), 2);
    assert_eq!(s.read().reading, MuteReading::Muted);
    assert_eq!(s.opens(), 2);
}

#[test]
fn queue_overflow_inserts_unknown_before_the_survivors() {
    let mut q = ReadingQueue::new(3);
    q.push(at(1, MuteReading::Unmuted));
    q.push(at(2, MuteReading::Unmuted));
    assert_eq!(
        q.drain(),
        vec![at(1, MuteReading::Unmuted), at(2, MuteReading::Unmuted)]
    );
    for (k, r) in [
        MuteReading::Unmuted,
        MuteReading::Muted,
        MuteReading::Unmuted,
        MuteReading::Unmuted,
        MuteReading::Unmuted,
    ]
    .into_iter()
    .enumerate()
    {
        q.push(at(10 + k, r));
    }
    assert_eq!(q.overflows(), 2);
    assert_eq!(
        q.drain(),
        vec![
            at(11, MuteReading::Unknown),
            at(12, MuteReading::Unmuted),
            at(13, MuteReading::Unmuted),
            at(14, MuteReading::Unmuted)
        ]
    );
    assert!(q.drain().is_empty());
}

fn run_gate(
    readings_per_block: impl Fn(usize) -> Vec<TimedReading>,
    seconds: f64,
) -> (Gate, Vec<i32>, Vec<i32>) {
    let cap = render(&Scene::playback(Sku::Tlv320adc5140, seconds)).capture;
    let mut g = Gate::new(
        Policy::synthetic(96_000),
        Layout::ul9(Sku::Tlv320adc5140).mics(),
    );
    let mut out = Vec::new();
    for (k, mut block) in common::chunks(&cap, 960).into_iter().enumerate() {
        g.anchor(anchor_after(g.frames(), block[0].len()));
        for r in readings_per_block(k) {
            g.observe(r);
        }
        g.process(&mut block);
        out.extend_from_slice(&block[0]);
    }
    let input = cap.channels[0].clone();
    (g, out, input)
}

#[test]
fn overflow_that_swallowed_a_mute_still_closes_and_retracts() {
    let p = Policy::synthetic(96_000);
    let q = RefCell::new(ReadingQueue::new(2));
    let (g, out, _) = run_gate(
        |k| {
            let mut q = q.borrow_mut();
            if k == 61 {
                q.push(at(k * 960 - 2, MuteReading::Muted));
                q.push(at(k * 960 - 1, MuteReading::Unmuted));
                q.push(at(k * 960, MuteReading::Unmuted));
            } else {
                q.push(at(k * 960, MuteReading::Unmuted));
            }
            q.drain()
        },
        1.5,
    );
    let close = 61 * 960;
    assert!(
        g.events()
            .iter()
            .any(|e| matches!(e, Event::Closed { frame, retracted, .. }
            if *frame == close as u64 && *retracted == p.retention())),
        "{:?}",
        g.events()
    );
    assert!(g.events().contains(&Event::Opened {
        frame: (close + p.open_hold) as u64
    }));
    assert!(
        out[close..close + p.open_hold + p.retention()]
            .iter()
            .all(|&v| v == 0)
    );
}

#[test]
fn sensor_errors_close_the_gate_and_recovery_needs_a_new_hold() {
    let p = Policy::synthetic(96_000);
    let (w, s) = sensor(World::mute_capable(), Polarity::SetMeansMuted);
    let s = RefCell::new(s);
    let (g, out, input) = run_gate(
        |k| {
            if k == 61 {
                w.borrow_mut().query_errors.push_back(io::ErrorKind::Other);
            }
            vec![
                s.borrow_mut()
                    .read_timed(|| Anchor::nominal(k as u64 * 960, 96_000).mono_ns),
            ]
        },
        1.5,
    );
    let fail = 61 * 960;
    assert!(g.events().contains(&Event::Closed {
        frame: fail as u64,
        reason: Closed::Unknown,
        retracted: p.retention()
    }));
    let reopen = 62 * 960 + p.open_hold + ROUNDING;
    assert!(
        g.events().contains(&Event::Opened {
            frame: reopen as u64
        }),
        "{:?}",
        g.events()
    );
    assert!(out[fail..reopen + p.retention()].iter().all(|&v| v == 0));
    assert_eq!(out[reopen + p.retention()], input[reopen]);
}

#[test]
fn a_sensor_that_stops_answering_goes_stale() {
    let (_, s) = sensor(World::mute_capable(), Polarity::SetMeansMuted);
    let s = RefCell::new(s);
    let p = Policy::synthetic(96_000);
    let (g, out, _) = run_gate(
        |k| {
            if k < 62 {
                vec![
                    s.borrow_mut()
                        .read_timed(|| Anchor::nominal(k as u64 * 960, 96_000).mono_ns),
                ]
            } else {
                Vec::new()
            }
        },
        1.0,
    );
    let last = 61 * 960;
    let stale = last + p.max_reading_age - AGE_DRIFT;
    assert!(
        g.events().contains(&Event::Closed {
            frame: stale as u64,
            reason: Closed::Stale,
            retracted: p.retention()
        }),
        "{:?}",
        g.events()
    );
    assert!(out[stale..].iter().all(|&v| v == 0));
}

#[test]
fn unverified_polarity_keeps_the_gate_closed_whatever_the_switch_says() {
    let (w, s) = sensor(World::mute_capable(), Polarity::Unverified);
    let s = RefCell::new(s);
    let (g, out, _) = run_gate(
        |k| {
            set(&w, k % 2 == 0);
            vec![
                s.borrow_mut()
                    .read_timed(|| Anchor::nominal(k as u64 * 960, 96_000).mono_ns),
            ]
        },
        1.0,
    );
    assert_eq!(g.open_frames(), 0);
    assert!(out.iter().all(|&v| v == 0));
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux {
    use micprobe::evdev::{EvdevOpener, linux::Kernel};
    use micprobe::mute::MuteReading;
    use micprobe::mute_sensor::{MuteSensor, Polarity, Status};
    use std::io;

    #[test]
    fn missing_input_is_unknown() {
        let mut s = MuteSensor::new(
            EvdevOpener {
                sys: Kernel,
                path: "/nonexistent/input/event99".into(),
            },
            Polarity::SetMeansMuted,
        );
        let r = s.read();
        assert_eq!(
            (r.reading, r.status),
            (
                MuteReading::Unknown,
                Status::OpenFailed(io::ErrorKind::NotFound)
            )
        );
    }

    #[test]
    fn regular_file_is_refused_before_any_ioctl() {
        let path = std::env::temp_dir().join(format!("micprobe-not-evdev-{}", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        let mut s = MuteSensor::new(
            EvdevOpener {
                sys: Kernel,
                path: path.clone(),
            },
            Polarity::SetMeansMuted,
        );
        let r = s.read();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            (r.reading, r.status),
            (
                MuteReading::Unknown,
                Status::OpenFailed(io::ErrorKind::InvalidInput)
            )
        );
    }

    #[test]
    fn a_fifo_without_a_writer_is_refused_without_waiting() {
        let path = std::env::temp_dir().join(format!("micprobe-fifo-{}", std::process::id()));
        let made = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success());
        let (done, result) = std::sync::mpsc::channel();
        let opened = path.clone();
        std::thread::spawn(move || {
            let mut s = MuteSensor::new(
                EvdevOpener {
                    sys: Kernel,
                    path: opened,
                },
                Polarity::SetMeansMuted,
            );
            let _ = done.send(s.read());
        });
        let r = result.recv_timeout(std::time::Duration::from_secs(10));
        std::fs::remove_file(&path).unwrap();
        let r = r.expect("the open waits for a writer");
        assert_eq!(
            (r.reading, r.status),
            (
                MuteReading::Unknown,
                Status::OpenFailed(io::ErrorKind::InvalidInput)
            )
        );
    }

    #[test]
    fn another_character_device_is_refused_before_any_ioctl() {
        let mut s = MuteSensor::new(
            EvdevOpener {
                sys: Kernel,
                path: "/dev/null".into(),
            },
            Polarity::SetMeansMuted,
        );
        let r = s.read();
        assert_eq!(r.reading, MuteReading::Unknown);
        assert_eq!(r.status, Status::OpenFailed(io::ErrorKind::InvalidInput));
        assert_eq!(s.opens(), 0);
    }
}

#[test]
fn failed_capability_query_is_unknown() {
    let mut w = World::mute_capable();
    w.capability_error = true;
    let (_, mut s) = sensor(w, Polarity::SetMeansMuted);
    let r = s.read();
    assert_eq!(r.reading, MuteReading::Unknown);
    assert!(matches!(r.status, Status::CapabilityFailed(_)), "{r:?}");
}
