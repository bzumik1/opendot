use micprobe::frame::{Capture, UL9_RATE};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::SeqCst},
};
use voice_input::{
    CAPACITY, Captured, Clock, Input, Read, Session, State, Tap,
    simulation::{
        Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, Switch, policy as synthetic,
    },
};

const LEVELS: [i32; 6] = [
    0x5ac3_1200,
    0x4b2d_3400,
    0x3a97_5600,
    0x6e51_7800,
    0x2f19_9a00,
    0x7d0b_bc00,
];
const SLOTS: usize = 512;
const READ: usize = 160;
const HISTORY: usize = 240;
const FILTER_BUFFERS: [usize; 8] = [HISTORY, 241, 321, 801, 1920, 2160, 4800, 5040];
const PERIOD_BUFFERS: [usize; 4] = [320, 800, 1920, 4800];
const LARGEST_OTHER_BYTES: usize = 511;

thread_local! {
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    static LINE: Cell<usize> = const { Cell::new(usize::MAX) };
    static LIVE: [Cell<Buffer>; SLOTS] = const { [const { Cell::new(NOTHING) }; SLOTS] };
    static FREED: [Cell<usize>; SLOTS] = const { [const { Cell::new(0) }; SLOTS] };
    static UNKNOWN: Cell<usize> = const { Cell::new(0) };
}

struct Scanning;

#[global_allocator]
static ALLOCATOR: Scanning = Scanning;

#[derive(Clone, Copy)]
struct Buffer {
    start: usize,
    width: usize,
    len: usize,
}

const NOTHING: Buffer = Buffer {
    start: 0,
    width: 0,
    len: 0,
};

impl Buffer {
    fn of_samples(start: usize, layout: Layout) -> Option<Buffer> {
        let width = layout.align();
        let len = layout.size() / width;
        let samples = match width {
            2 => len == CAPACITY,
            4 => PERIOD_BUFFERS.contains(&len) || len.is_multiple_of(LINE.get()),
            8 => FILTER_BUFFERS.contains(&len),
            _ => false,
        };
        samples.then_some(Buffer { start, width, len })
    }

    unsafe fn count(self) -> usize {
        (0..self.len)
            .filter(|&at| match self.width {
                2 => is_pcm(unsafe { std::ptr::read_volatile((self.start as *const i16).add(at)) }),
                4 => {
                    is_word(unsafe { std::ptr::read_volatile((self.start as *const u32).add(at)) })
                }
                _ => is_near(
                    unsafe { std::ptr::read_volatile((self.start as *const f64).add(at)) },
                    1e-6,
                ),
            })
            .count()
    }
}

fn is_pcm(value: i16) -> bool {
    LEVELS
        .iter()
        .any(|&level| i32::from(value) == (level + 0x8000) >> 16)
}

fn is_word(bits: u32) -> bool {
    LEVELS.contains(&bits.cast_signed()) || is_near(f64::from(f32::from_bits(bits)), 1e-5)
}

fn is_near(value: f64, within: f64) -> bool {
    LEVELS.iter().any(|&level| {
        let expected = f64::from(level) / 2_147_483_648.0;
        ((value - expected) / expected).abs() < within
    })
}

unsafe impl GlobalAlloc for Scanning {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if TRACKING.get() {
            if let Some(buffer) = Buffer::of_samples(pointer as usize, layout) {
                LIVE.with(|live| {
                    let Some(slot) = live.iter().find(|slot| slot.get().start == 0) else {
                        std::process::abort();
                    };
                    slot.set(buffer);
                });
            } else if layout.size() > LARGEST_OTHER_BYTES {
                UNKNOWN.set(layout.size());
            }
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.with(|live| {
            if let Some(slot) = live
                .iter()
                .find(|slot| slot.get().start == pointer as usize)
            {
                let samples = unsafe { slot.get().count() };
                if samples > 0 {
                    FREED.with(|freed| {
                        if let Some(entry) = freed.iter().find(|entry| entry.get() == 0) {
                            entry.set(samples);
                        }
                    });
                }
                slot.set(NOTHING);
            }
        });
        unsafe { System.dealloc(pointer, layout) }
    }
}

fn tracked<T>(run: impl FnOnce() -> T) -> T {
    TRACKING.set(true);
    let value = run();
    TRACKING.set(false);
    value
}

fn leak_and_count(rig: Rig) -> (Vec<usize>, Vec<usize>) {
    std::mem::forget(rig);
    let mut queued = Vec::new();
    let mut others = Vec::new();
    LIVE.with(|live| {
        for buffer in live.iter().map(|slot| slot.replace(NOTHING)) {
            let samples = unsafe { buffer.count() };
            if samples == 0 {
                continue;
            }
            if buffer.width == size_of::<i16>() {
                queued.push(samples);
            } else {
                others.push(samples);
            }
        }
    });
    others.sort_unstable();
    (queued, others)
}

fn freed() -> Vec<usize> {
    FREED.with(|freed| {
        freed
            .iter()
            .map(|entry| entry.replace(0))
            .filter(|&samples| samples != 0)
            .collect()
    })
}

struct Rig {
    now: Arc<AtomicU64>,
    microphones: Microphones,
    input: Option<Input<Switch>>,
    tap: Tap,
    session: Option<Session>,
    delay_frames: usize,
}

impl Rig {
    fn new() -> Rig {
        let now = Arc::new(AtomicU64::new(START_NS));
        let read = Arc::clone(&now);
        let clock: Clock = Arc::new(move || read.load(SeqCst));
        let microphones = Microphones::new(clock.clone(), 7);
        let switch = microphones.switch();
        let policy = synthetic(SYNTHETIC_LATENCY_MS);
        LINE.set(policy.retention());
        let (input, tap) =
            tracked(|| Input::ul9(switch, POLARITY, 0, policy, clock)).expect("the input");
        Rig {
            now,
            microphones,
            delay_frames: input.retention_frames(),
            input: Some(input),
            tap,
            session: None,
        }
    }

    fn input(&mut self) -> &mut Input<Switch> {
        self.input.as_mut().unwrap()
    }

    fn block(&mut self, frames: u64, silent: bool) -> (Vec<Vec<i32>>, Captured) {
        let (mut block, captured) = self.microphones.block_of(frames);
        for (channel, samples) in block.iter_mut().enumerate() {
            samples.fill(if silent { 0 } else { LEVELS[channel] });
        }
        self.now
            .store(self.now.load(SeqCst).max(captured.mono_ns), SeqCst);
        (block, captured)
    }

    fn period(&mut self, frames: u64, silent: bool) -> (Vec<u8>, Captured) {
        let (channels, captured) = self.block(frames, silent);
        let capture = Capture {
            rate: UL9_RATE,
            channels,
        };
        (capture.to_s32le(), captured)
    }

    fn give(&mut self, bytes: &[u8], captured: Captured) -> State {
        let input = self.input();
        tracked(|| input.period(bytes, captured))
    }

    fn step(&mut self, frames: u64, silent: bool) -> State {
        let (bytes, captured) = self.period(frames, silent);
        self.give(&bytes, captured)
    }

    fn open(&mut self) {
        for _ in 0..200 {
            if self.step(1920, false) == State::Open {
                for frames in [4800, 4800, 1920, 7, 1, 960, 1920, 4800, 1920, 1920] {
                    assert_eq!(self.step(frames, false), State::Open);
                }
                for _ in 0..2 * self.delay_frames / 1920 {
                    assert_eq!(self.step(1920, false), State::Open);
                }
                return;
            }
        }
        panic!("never opened");
    }

    fn listen(&mut self) {
        let tap = self.tap.clone();
        self.session = tracked(|| tap.start(usize::MAX));
        assert!(self.session.is_some());
        for _ in 0..30 {
            assert_eq!(self.step(1920, false), State::Open);
        }
    }

    fn until_closed(&mut self, silent: bool) {
        for _ in 0..200 {
            if self.step(1920, silent) != State::Open {
                return;
            }
        }
        panic!("never closed");
    }

    fn damaged(&mut self, damage: fn(&mut Vec<u8>)) {
        let (mut bytes, captured) = self.period(1920, false);
        damage(&mut bytes);
        assert_ne!(self.give(&bytes, captured), State::Open);
    }

    fn read_all(&mut self) {
        let session = self.session.as_mut().unwrap();
        let mut out = [0; READ];
        for _ in 0..=CAPACITY / READ {
            if tracked(|| session.read(&mut out)) != Read::Samples {
                return;
            }
        }
        panic!("never read to the end");
    }
}

type Event = fn(&mut Rig);

const EVENTS: [(&str, Event); 16] = [
    ("open between periods", |_| {}),
    ("run being read", Rig::read_all),
    ("run read, then xrun", |r| {
        r.read_all();
        let input = r.input();
        tracked(|| input.xrun());
    }),
    ("switch press", |r| {
        r.microphones.press(0);
        r.until_closed(false);
    }),
    ("xrun", |r| {
        let input = r.input();
        tracked(|| input.xrun());
    }),
    ("fault", |r| {
        let input = r.input();
        tracked(|| input.fault());
    }),
    ("cut frame", |r| {
        r.damaged(|bytes| {
            bytes.pop();
        })
    }),
    ("empty period", |r| r.damaged(Vec::clear)),
    ("oversized period", |r| {
        r.damaged(|bytes| bytes.resize(voice_input::MAX_PERIOD_BYTES + 24, 0))
    }),
    ("uneven planar block", |r| {
        let (mut block, captured) = r.block(960, false);
        block[2].pop();
        let input = r.input();
        assert_ne!(tracked(|| input.block(&block, captured)), State::Open);
    }),
    ("timestamp from the future", |r| {
        let (bytes, mut captured) = r.period(1920, false);
        captured.mono_ns += 10_000_000_000;
        assert_ne!(r.give(&bytes, captured), State::Open);
    }),
    ("lost frames", |r| {
        r.microphones.lose_frames(96_000);
        r.until_closed(false);
    }),
    ("silent microphones", |r| r.until_closed(true)),
    ("queue overflow", |r| r.until_closed(false)),
    ("run dropped", |r| {
        let session = r.session.take();
        tracked(|| drop(session));
        r.step(1920, false);
    }),
    ("input dropped while open", |r| {
        let input = r.input.take();
        tracked(|| drop(input));
    }),
];

fn rig_after(event: &str, apply: Event) -> Rig {
    let mut rig = Rig::new();
    rig.open();
    if !matches!(event, "open between periods" | "input dropped while open") {
        rig.listen();
    }
    assert_eq!(freed(), [0; 0], "{event}: freed before the event");
    apply(&mut rig);
    rig
}

#[test]
fn a_close_leaves_no_sample_and_a_drop_only_the_filter_history() {
    let mut wrong = Vec::new();
    let mut expect = |event: &str, what: &str, found: &[usize], wanted: &[usize]| {
        if found != wanted {
            wrong.push(format!("{event}: {found:?} samples {what}, not {wanted:?}"));
        }
    };
    for (event, apply) in EVENTS {
        let stays_open = matches!(event, "open between periods" | "run being read");
        let rig = rig_after(event, apply);
        let lost: &[usize] = if event == "input dropped while open" {
            &[HISTORY]
        } else {
            &[]
        };
        expect(event, "freed", &freed(), lost);
        drop(rig);
        let history: &[usize] = if stays_open { &[HISTORY] } else { &[] };
        expect(event, "freed by the final drop", &freed(), history);

        let rig = rig_after(event, apply);
        let line = rig.delay_frames;
        freed();
        let (queued, others) = leak_and_count(rig);
        if event == "run being read" {
            assert!(queued.iter().sum::<usize>() < READ, "{event}: {queued:?}");
        } else {
            expect(event, "queued", &queued, &[]);
        }
        let kept: &[usize] = if stays_open {
            &[HISTORY, line, line, line]
        } else {
            &[]
        };
        expect(event, "held", &others, kept);
        assert_eq!(
            UNKNOWN.get(),
            0,
            "{event}: bytes in a buffer the scan skips"
        );
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
