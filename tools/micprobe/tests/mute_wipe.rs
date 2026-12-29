use micprobe::mute::{Closed, Event, Gate, MuteReading, Policy};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

const RATE: u32 = 96_000;
const BLOCK: u64 = 960;
const MARKER: u32 = 0x5ac3;
const TRACKED: usize = 64;

thread_local! {
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    static LINE: Cell<usize> = const { Cell::new(0) };
    static LIVE: [Cell<(usize, usize)>; TRACKED] = const { [const { Cell::new((0, 0)) }; TRACKED] };
    static FREED_DIRTY: Cell<usize> = const { Cell::new(0) };
    static UNKNOWN: Cell<usize> = const { Cell::new(0) };
}

struct Scanning;

#[global_allocator]
static ALLOCATOR: Scanning = Scanning;

unsafe fn marked(start: usize, size: usize) -> usize {
    (0..size / size_of::<i32>())
        .filter(|&at| {
            let value = unsafe { std::ptr::read_volatile((start as *const i32).add(at)) } as u32;
            value >> 16 == MARKER && value & 1 == 1
        })
        .count()
}

unsafe impl GlobalAlloc for Scanning {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if TRACKING.get() && layout.align() == align_of::<i32>() {
            if !layout.size().is_multiple_of(LINE.get()) {
                UNKNOWN.set(UNKNOWN.get() + 1);
                return pointer;
            }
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
                if unsafe { marked(pointer as usize, layout.size()) } > 0 {
                    FREED_DIRTY.set(FREED_DIRTY.get() + 1);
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

fn delay_lines() -> usize {
    LIVE.with(|live| live.iter().filter(|slot| slot.get().0 != 0).count())
}

fn new_gate(policy: Policy, mics: &[usize]) -> Gate {
    let mics = mics.to_vec();
    LINE.set(policy.retention().max(1) * size_of::<i32>());
    tracked(|| Gate::new(policy, mics))
}

fn leak_and_count(gate: Gate) -> usize {
    std::mem::forget(gate);
    assert_eq!(UNKNOWN.get(), 0, "a buffer that is no delay line");
    LIVE.with(|live| {
        live.iter()
            .map(|slot| slot.replace((0, 0)))
            .filter(|&(start, _)| start != 0)
            .map(|(start, size)| unsafe { marked(start, size) })
            .sum()
    })
}

fn samples(n: u64, silent: &[usize]) -> Vec<Vec<i32>> {
    (0..6)
        .map(|channel| {
            (0..n)
                .map(|i| {
                    if silent.contains(&channel) {
                        0
                    } else {
                        ((MARKER << 16) | (channel as u32) << 12 | (i as u32 & 0xfff) | 1) as i32
                    }
                })
                .collect()
        })
        .collect()
}

fn policy() -> Policy {
    Policy::for_rate(RATE)
}

fn feed(gate: &mut Gate, n: u64, read: bool, silent: &[usize]) {
    TRACKING.set(false);
    let mut block = samples(n, silent);
    tracked(|| {
        if read {
            gate.observe(MuteReading::Unmuted);
        }
        gate.process(&mut block);
    });
}

#[derive(Clone, Copy, Debug)]
enum Age {
    JustOpened,
    PartOfTheDelay,
    PastTheDelay,
}

fn open_gate(mics: &[usize], age: Age) -> Gate {
    let policy = policy();
    let mut gate = new_gate(policy, mics);
    for _ in 1..policy.open_hold as u64 / BLOCK {
        feed(&mut gate, BLOCK, true, &[]);
    }
    for _ in 0..2 * BLOCK {
        if gate.is_open() {
            break;
        }
        feed(&mut gate, 1, true, &[]);
    }
    assert!(gate.is_open(), "never opened");
    let more = match age {
        Age::JustOpened => 0,
        Age::PartOfTheDelay => 1237,
        Age::PastTheDelay => 2 * policy.retention() as u64 + 37,
    };
    for _ in 0..more / BLOCK {
        feed(&mut gate, BLOCK, true, &[]);
    }
    if more % BLOCK > 0 {
        feed(&mut gate, more % BLOCK, true, &[]);
    }
    assert!(gate.is_open());
    assert_eq!(delay_lines(), mics.len());
    gate
}

fn until_closed(gate: &mut Gate, read: bool, silent: &[usize]) {
    for _ in 0..100 {
        if !gate.is_open() {
            return;
        }
        feed(gate, BLOCK, read, silent);
    }
    panic!("never closed");
}

type Close = fn(&mut Gate);

fn closings() -> [(&'static str, Closed, Close); 5] {
    [
        ("switch muted", Closed::Muted, |g| {
            g.observe(MuteReading::Muted);
            feed(g, BLOCK, false, &[]);
        }),
        ("switch unknown", Closed::Unknown, |g| {
            g.observe(MuteReading::Unknown);
            feed(g, BLOCK, false, &[]);
        }),
        ("fault", Closed::Fault, Gate::fault),
        ("no readings", Closed::Stale, |g| {
            until_closed(g, false, &[])
        }),
        ("every microphone silent", Closed::SuspectCut, |g| {
            until_closed(g, true, &[0, 1, 2, 3])
        }),
    ]
}

fn last_reason(gate: &Gate) -> Option<Closed> {
    gate.events().iter().rev().find_map(|event| match *event {
        Event::Closed { reason, .. } => Some(reason),
        _ => None,
    })
}

#[test]
fn an_open_gate_holds_the_samples_of_its_delay() {
    let line = policy().retention();
    for mics in [vec![0], vec![0, 1, 2, 3]] {
        let held = |age| leak_and_count(open_gate(&mics, age));
        assert_eq!(held(Age::JustOpened), mics.len());
        assert_eq!(held(Age::PartOfTheDelay), 1238 * mics.len());
        assert_eq!(held(Age::PastTheDelay), line * mics.len());
    }
}

#[test]
fn no_microphone_sample_stays_after_any_close() {
    let mut cases = 0;
    let mut dirty = Vec::new();
    for mics in [vec![0], vec![0, 1, 2, 3]] {
        for age in [Age::JustOpened, Age::PartOfTheDelay, Age::PastTheDelay] {
            for (name, reason, close) in closings() {
                FREED_DIRTY.set(0);
                let mut gate = open_gate(&mics, age);
                tracked(|| close(&mut gate));
                assert_eq!(last_reason(&gate), Some(reason), "{name}");
                assert!(!gate.is_open(), "{name}");
                cases += 1;
                let freed = FREED_DIRTY.get();
                let held = leak_and_count(gate);
                if held + freed > 0 {
                    dirty.push(format!(
                        "{name}, {} mics, {age:?}: {held} held, {freed} freed",
                        mics.len()
                    ));
                }
            }
        }
    }
    assert!(
        dirty.is_empty(),
        "{} of {cases} cases:\n{}",
        dirty.len(),
        dirty.join("\n")
    );
}

#[test]
fn dropping_an_open_gate_frees_no_microphone_sample() {
    FREED_DIRTY.set(0);
    drop(open_gate(&[0, 1, 2, 3], Age::PastTheDelay));
    assert_eq!(FREED_DIRTY.get(), 0);
}
