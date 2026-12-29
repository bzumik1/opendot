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
const HISTORY_BYTES: usize = 240 * size_of::<f64>();
const QUEUE_BYTES: usize = CAPACITY * size_of::<i16>();

thread_local! {
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    static LIVE: [Cell<(usize, usize)>; SLOTS] = const { [const { Cell::new((0, 0)) }; SLOTS] };
    static FREED: [Cell<usize>; SLOTS] = const { [const { Cell::new(0) }; SLOTS] };
}

struct Scanning;

#[global_allocator]
static ALLOCATOR: Scanning = Scanning;

fn is_sample(bytes: &[u8]) -> bool {
    let near = |value: f64, level: i32, within: f64| {
        let expected = f64::from(level) / 2_147_483_648.0;
        ((value - expected) / expected).abs() < within
    };
    LEVELS.iter().any(|&level| match *bytes {
        [a, b] => i32::from(i16::from_le_bytes([a, b])) == (level + 0x8000) >> 16,
        [a, b, c, d] => {
            let pcm = i32::from(i16::from_le_bytes([a, b]));
            ([a, b] == [c, d] && pcm == (level + 0x8000) >> 16)
                || i32::from_le_bytes([a, b, c, d]) == level
                || near(f64::from(f32::from_le_bytes([a, b, c, d])), level, 1e-5)
        }
        [a, b, c, d, e, f, g, h] => near(f64::from_le_bytes([a, b, c, d, e, f, g, h]), level, 1e-6),
        _ => false,
    })
}

unsafe fn marked(start: usize, size: usize) -> bool {
    let bytes = |at: usize, out: &mut [u8]| {
        for (k, byte) in out.iter_mut().enumerate() {
            *byte = unsafe { std::ptr::read_volatile((start + at + k) as *const u8) };
        }
    };
    let widths: &[usize] = if size == QUEUE_BYTES {
        &[2, 4, 8]
    } else {
        &[4, 8]
    };
    widths.iter().any(|&width| {
        (0..size / width).any(|word| {
            let mut read = [0u8; 8];
            bytes(word * width, &mut read[..width]);
            is_sample(&read[..width])
        })
    })
}

unsafe impl GlobalAlloc for Scanning {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if TRACKING.get() {
            LIVE.with(|live| {
                let Some(slot) = live.iter().find(|slot| slot.get().0 == 0) else {
                    std::process::abort();
                };
                slot.set((pointer as usize, layout.size()));
            });
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.with(|live| {
            if let Some(slot) = live.iter().find(|slot| slot.get().0 == pointer as usize) {
                if unsafe { marked(pointer as usize, layout.size()) } {
                    FREED.with(|freed| {
                        if let Some(entry) = freed.iter().find(|entry| entry.get() == 0) {
                            entry.set(layout.size());
                        }
                    });
                }
                slot.set((0, 0));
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

fn held() -> Vec<usize> {
    LIVE.with(|live| {
        live.iter()
            .map(Cell::get)
            .filter(|&(start, size)| start != 0 && unsafe { marked(start, size) })
            .map(|(_, size)| size)
            .collect()
    })
}

fn freed() -> Vec<usize> {
    FREED.with(|freed| {
        freed
            .iter()
            .map(|entry| entry.replace(0))
            .filter(|&size| size != 0)
            .collect()
    })
}

fn sorted(mut sizes: Vec<usize>) -> Vec<usize> {
    sizes.sort_unstable();
    sizes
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

    fn kept_while_open(&self, running: bool) -> Vec<usize> {
        let line = self.delay_frames * size_of::<i32>();
        let mut sizes = vec![line, line, line, HISTORY_BYTES];
        if running {
            sizes.push(QUEUE_BYTES);
        }
        sizes.sort_unstable();
        sizes
    }
}

type Event = fn(&mut Rig);

const EVENTS: [(&str, Event); 16] = [
    ("open between periods", |_| {}),
    ("run being read", |r| {
        let session = r.session.as_mut().unwrap();
        let mut out = [0; 160];
        tracked(|| while session.read(&mut out) == Read::Samples {});
    }),
    ("run read, then xrun", |r| {
        let session = r.session.as_mut().unwrap();
        let mut out = [0; 160];
        tracked(|| while session.read(&mut out) == Read::Samples {});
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

#[test]
fn a_close_leaves_no_sample_and_a_drop_only_the_filter_history() {
    for (event, apply) in EVENTS {
        freed();
        let mut rig = Rig::new();
        rig.open();
        if !matches!(event, "open between periods" | "input dropped while open") {
            rig.listen();
        }
        assert!(!held().is_empty(), "{event}: the scan sees nothing");
        assert_eq!(freed(), [0; 0], "{event}: freed before the event");
        apply(&mut rig);
        let held = sorted(held());
        let dropped = freed();
        let stays_open = matches!(event, "open between periods" | "run being read");
        if stays_open {
            assert_eq!(
                held,
                rig.kept_while_open(event == "run being read"),
                "{event}"
            );
        } else {
            assert_eq!(held, [0; 0], "{event}: held afterwards");
        }
        if event == "input dropped while open" {
            assert_eq!(
                dropped,
                [HISTORY_BYTES],
                "{event}: freed with samples in it"
            );
        } else {
            assert_eq!(dropped, [0; 0], "{event}: freed with samples in it");
        }
        let session = rig.session.take();
        let input = rig.input.take();
        tracked(|| {
            drop(session);
            drop(input);
        });
        let history = if stays_open {
            vec![HISTORY_BYTES]
        } else {
            vec![]
        };
        assert_eq!(freed(), history, "{event}: freed by the final drop");
    }
}
