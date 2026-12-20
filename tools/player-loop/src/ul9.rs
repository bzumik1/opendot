#[path = "ul9_status.rs"]
mod status;

use super::require_guest;
use std::{
    ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void},
    fs,
    io::Write,
    process::{Command, Stdio},
    ptr, thread,
    time::Duration,
};
use voice_input::{
    capture::{self, CapturePcm, Fault},
    pointer::Observation,
};

const PERIOD: usize = 1920;
const FRAME: usize = 24;
const BYTES: usize = FRAME * PERIOD;
const CAPTURE: c_int = 1;
const NONBLOCK: c_int = 1;
const S32_LE: c_int = 10;
const INTERLEAVED: c_int = 3;

#[link(name = "asound")]
unsafe extern "C" {
    fn snd_pcm_open(
        pcm: *mut *mut c_void,
        name: *const c_char,
        stream: c_int,
        mode: c_int,
    ) -> c_int;
    fn snd_pcm_close(pcm: *mut c_void) -> c_int;
    fn snd_pcm_type(pcm: *mut c_void) -> c_int;
    fn snd_pcm_set_params(
        pcm: *mut c_void,
        format: c_int,
        access: c_int,
        channels: c_uint,
        rate: c_uint,
        resample: c_int,
        latency: c_uint,
    ) -> c_int;
    fn snd_pcm_start(pcm: *mut c_void) -> c_int;
    fn snd_pcm_wait(pcm: *mut c_void, ms: c_int) -> c_int;
    fn snd_pcm_readi(pcm: *mut c_void, data: *mut c_void, frames: c_ulong) -> c_long;
    fn snd_pcm_drop(pcm: *mut c_void) -> c_int;
}

fn pcm_error(code: i32) -> Fault {
    if code == -libc::EPIPE {
        Fault::Xrun
    } else {
        Fault::Errno(code)
    }
}

struct Backend {
    pcm: *mut c_void,
    monitor: status::Monitor,
}

impl CapturePcm for Backend {
    fn wait(&mut self, limit: Duration) -> Result<bool, Fault> {
        match unsafe { snd_pcm_wait(self.pcm, limit.as_millis() as c_int) } {
            0 => Ok(false),
            1 => Ok(true),
            n if n < 0 => Err(pcm_error(n)),
            _ => Err(Fault::State),
        }
    }

    fn status(&mut self) -> Result<Observation, Fault> {
        self.monitor.status(self.pcm)
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, Fault> {
        let frames = bytes.len() / FRAME;
        let rc = unsafe { snd_pcm_readi(self.pcm, bytes.as_mut_ptr().cast(), frames as c_ulong) };
        usize::try_from(rc).map_err(|_| pcm_error(rc as i32))
    }

    fn halt(&mut self) -> Result<(), Fault> {
        match unsafe { snd_pcm_drop(self.pcm) } {
            0 => Ok(()),
            rc => Err(pcm_error(rc)),
        }
    }
}

struct Reader {
    pcm: *mut c_void,
    inner: capture::Reader<Backend>,
    count: u64,
    max_error: u64,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.inner.halt();
        if !self.pcm.is_null() {
            unsafe { snd_pcm_close(self.pcm) };
        }
    }
}

impl Reader {
    fn open() -> Self {
        require_guest();
        let line = fs::read_to_string("/proc/cmdline").unwrap();
        let mut keys = line
            .split_whitespace()
            .filter(|s| s.starts_with("opendot.ul9_loop"));
        assert_eq!(keys.next(), Some("opendot.ul9_loop=1"));
        assert!(keys.next().is_none());
        for sub in ["pcm0p", "pcm1c"] {
            let path = format!("/proc/asound/card0/{sub}/sub0/status");
            assert_eq!(fs::read_to_string(path).unwrap().trim(), "closed");
        }
        let monitor = status::Monitor::new();
        let mut handle = ptr::null_mut();
        assert_eq!(
            unsafe { snd_pcm_open(&raw mut handle, c"hw:0,1,0".as_ptr(), CAPTURE, NONBLOCK) },
            0
        );
        let reader = Self {
            pcm: handle,
            inner: capture::Reader::new(
                Backend {
                    pcm: handle,
                    monitor,
                },
                PERIOD,
                4 * PERIOD,
            )
            .unwrap(),
            count: 0,
            max_error: 0,
        };
        assert_eq!(unsafe { snd_pcm_type(handle) }, 0);
        assert_eq!(
            unsafe { snd_pcm_set_params(handle, S32_LE, INTERLEAVED, 6, 96000, 0, 80000) },
            0
        );
        let params = fs::read_to_string("/proc/asound/card0/pcm1c/sub0/hw_params").unwrap();
        for field in [
            "access: RW_INTERLEAVED",
            "format: S32_LE",
            "channels: 6",
            "rate: 96000 (96000/1)",
            "period_size: 1920",
            "buffer_size: 7680",
        ] {
            assert!(params.lines().any(|line| line == field), "{params}");
        }
        status::configure(handle);
        assert_eq!(unsafe { snd_pcm_start(handle) }, 0);
        reader
    }

    fn period(&mut self, bytes: &mut [u8]) -> Result<voice_input::Captured, Fault> {
        let timing = self.inner.period(bytes)?;
        self.count += 1;
        self.max_error = self.max_error.max(timing.residual_ns.unsigned_abs());
        Ok(timing.end)
    }

    fn close(mut self) {
        let stopped = self.inner.halt();
        let handle = std::mem::replace(&mut self.pcm, ptr::null_mut());
        let closed = unsafe { snd_pcm_close(handle) };
        assert_eq!((stopped, closed), (Ok(()), 0));
        println!(
            "UL9 clock checked={} peak_avail={} max_abs_ns={}",
            self.count,
            self.inner.peak_avail(),
            self.max_error
        );
    }
}

pub(crate) fn roundtrip(source: &[u8]) -> Vec<u8> {
    let mut clip = Vec::with_capacity(source.len());
    stream(source, None, |part| clip.extend_from_slice(part.unwrap())).unwrap();
    clip
}

fn skip_period(reader: &Reader, bytes: &mut [u8]) {
    assert_eq!(bytes.len(), BYTES);
    assert_eq!(unsafe { snd_pcm_wait(reader.pcm, 500) }, 1);
    assert_eq!(
        unsafe { snd_pcm_readi(reader.pcm, bytes.as_mut_ptr().cast(), PERIOD as c_ulong) },
        PERIOD as c_long
    );
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Interruption {
    Overrun,
    Missed,
}

fn play(write: impl FnOnce(&mut std::process::ChildStdin) -> std::io::Result<()>) {
    let mut child = Command::new("/usr/bin/aplay")
        .args([
            "-q",
            "--fatal-errors",
            "-D",
            "hw:0,0,0",
            "-t",
            "raw",
            "-f",
            "S32_LE",
            "-r",
            "96000",
            "-c",
            "6",
            "--period-size=1920",
            "--buffer-size=7680",
        ])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let written = input
        .write_all(&[0x5a; BYTES])
        .and_then(|_| write(&mut input))
        .and_then(|_| input.write_all(&[0; BYTES]));
    drop(input);
    assert!(child.wait().unwrap().success());
    written.unwrap();
}

pub(crate) fn stream(
    source: &[u8],
    interruption: Option<Interruption>,
    mut deliver: impl FnMut(Result<&[u8], Fault>),
) -> Result<(), Fault> {
    assert_eq!(source.len(), 96000 * FRAME);
    let mut buffer = vec![0; BYTES];
    let mut aligned = Vec::with_capacity(BYTES);
    let mut offset = None;
    let mut frames = 0;
    let mut sent = 0;
    let mut reader = Reader::open();
    let result = thread::scope(|scope| {
        let writer = scope.spawn(|| play(|input| input.write_all(source)));
        for _ in 0..80 {
            reader
                .period(&mut buffer)
                .inspect_err(|&err| deliver(Err(err)))
                .unwrap();
            for frame in buffer.as_chunks::<FRAME>().0 {
                let pos = frames;
                frames += 1;
                if offset.is_none() && *frame == [0; FRAME] {
                    continue;
                }
                let first = *offset.get_or_insert(pos);
                if pos - first < PERIOD {
                    assert!(*frame == [0x5a; FRAME]);
                } else if sent < source.len() {
                    aligned.extend_from_slice(frame);
                    if aligned.len() == BYTES {
                        assert!(
                            aligned == source[sent..sent + BYTES],
                            "capture mismatch after {sent} bytes"
                        );
                        deliver(Ok(&aligned));
                        sent += BYTES;
                        aligned.fill(0);
                        std::hint::black_box(&aligned);
                        aligned.clear();
                    }
                } else {
                    assert!(*frame == [0; FRAME]);
                }
            }
            if interruption.is_some()
                && offset.is_some_and(|first| frames >= first + 2 * PERIOD + source.len() / FRAME)
            {
                break;
            }
        }
        let result = if let Some(action) = interruption {
            match action {
                Interruption::Overrun => thread::sleep(Duration::from_millis(160)),
                Interruption::Missed => skip_period(&reader, &mut buffer),
            }
            buffer.fill(0x55);
            let result = reader
                .period(&mut buffer)
                .inspect_err(|&err| deliver(Err(err)));
            assert!(buffer.iter().all(|&b| b == 0));
            result.map(|_| ())
        } else {
            Ok(())
        };
        reader.close();
        writer.join().unwrap();
        result
    });
    let offset = offset.unwrap();
    assert_eq!(sent, source.len());
    assert!(frames >= offset + 2 * PERIOD + source.len() / FRAME);
    buffer.fill(0);
    std::hint::black_box(&buffer);
    println!(
        "UL9 loopback verified periods={} offset_frames={}",
        frames / PERIOD,
        offset
    );
    result
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn capture_overrun() {
    let mut reader = Reader::open();
    let mut bytes = vec![0x55; BYTES];
    reader.period(&mut bytes).unwrap();
    thread::sleep(Duration::from_millis(300));
    bytes.fill(0x55);
    assert_eq!(reader.period(&mut bytes), Err(Fault::Xrun));
    assert!(bytes.iter().all(|&v| v == 0));
    reader.close();
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn six_channel_order() {
    let bytes: Vec<_> = (0..96000i32 * 6)
        .flat_map(|i| i.wrapping_mul(65537).to_le_bytes())
        .collect();
    let captured = super::ul9_roundtrip(&bytes);
    assert!(captured == bytes);
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn delayed_capture() {
    let mut reader = Reader::open();
    let mut bytes = vec![0; BYTES];
    let first = reader.period(&mut bytes).unwrap();
    thread::sleep(Duration::from_millis(50));
    for n in 1..=5 {
        let end = reader.period(&mut bytes).unwrap();
        let delta = end.mono_ns - first.mono_ns;
        assert!(delta.abs_diff(n * 20_000_000) <= first.uncertainty_ns + end.uncertainty_ns);
        assert!(end.uncertainty_ns <= 5_000_000);
        println!(
            "UL9 delayed period={n} delta_ns={delta} uncertainty_ns={}",
            end.uncertainty_ns
        );
    }
    assert!(reader.inner.peak_avail() >= 2 * PERIOD as u64);
    assert_eq!(reader.count, 6);
    reader.close();
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn missed_period() {
    let mut reader = Reader::open();
    let mut bytes = vec![0; BYTES];
    reader.period(&mut bytes).unwrap();
    skip_period(&reader, &mut bytes);
    for _ in 0..2 {
        bytes.fill(0x55);
        assert!(matches!(reader.period(&mut bytes), Err(Fault::Clock(_))));
        assert!(bytes.iter().all(|&b| b == 0));
    }
    assert_eq!(reader.count, 1);
    reader.close();
}

pub(crate) fn monotonic() -> voice_input::Clock {
    use std::sync::Arc;
    Arc::new(|| {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) },
            0
        );
        status::nanos(now).unwrap()
    })
}

pub(crate) fn timed_stream<T>(
    source: &[u8],
    run: impl FnOnce(&mut dyn FnMut(&mut [u8]) -> voice_input::Captured) -> T,
) -> T {
    assert!(!source.is_empty() && source.len().is_multiple_of(BYTES));
    let mut reader = Reader::open();
    thread::scope(|scope| {
        let (stop, done) = std::sync::mpsc::channel::<()>();
        let writer = scope.spawn(move || {
            play(|pipe| {
                for period in source.as_chunks::<BYTES>().0.iter().cycle() {
                    if !matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                        break;
                    }
                    pipe.write_all(period)?;
                }
                Ok(())
            })
        });
        let result = run(&mut |bytes| reader.period(bytes).unwrap());
        assert!(reader.inner.peak_avail() >= 2 * PERIOD as u64);
        drop(stop);
        reader.close();
        writer.join().unwrap();
        result
    })
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn timed_gate() {
    use voice_input::{
        Input, Read, Reason, State,
        simulation::{Microphones, POLARITY, policy},
    };
    let clock = monotonic();
    let switch = Microphones::new(clock.clone(), 1).switch();
    let (mut input, tap) = Input::ul9(switch.clone(), POLARITY, 0, policy(250), clock).unwrap();
    let mut buffer = vec![0; BYTES];
    let mut source = vec![0; BYTES];
    for frame in source.as_chunks_mut::<FRAME>().0 {
        for (i, slot) in frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&(0x20000000_i32 >> i).to_le_bytes());
        }
    }
    timed_stream(&source, |read| {
        let mut warmup = 0;
        for _ in 0..1100 {
            warmup += 1;
            let end = read(&mut buffer);
            if input.period(&buffer, end) == State::Open {
                break;
            }
            assert!(tap.start(16000).is_none());
        }
        assert_eq!(input.state(), State::Open);

        let mut session = tap.start(16000).unwrap();
        let mut out = [0i16; 512];

        for n in 1..=42 {
            if n == 12 {
                thread::sleep(Duration::from_millis(50));
            }
            let end = read(&mut buffer);
            assert_eq!(input.period(&buffer, end), State::Open, "period {n}");
            if n <= 17 {
                assert_eq!(session.read(&mut out[..1]), Read::Pending);
            }
        }

        assert_eq!(session.read(&mut out), Read::Samples);
        assert!(
            out.iter().all(|&s| s == 8192),
            "channel zero never reached the tap"
        );
        switch.lose_events();
        let dropped = tap.dropped();
        let end = read(&mut buffer);
        let state = input.period_with(&buffer, end, |_| panic!("released after event loss"));
        assert!(
            matches!(
                state,
                State::Closed(Reason::Switch(micprobe::mute_sensor::Status::EventsLost))
            ),
            "{state:?}"
        );
        assert_eq!(session.read(&mut out), Read::Lost);
        assert!(tap.start(16000).is_none());
        assert!(tap.dropped() > dropped);
        println!(
            "UL9 timed gate warmup_periods={warmup} verified=512 dropped={} state={state:?}",
            tap.dropped() - dropped
        );
    });
}
