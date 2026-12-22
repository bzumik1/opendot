mod common;

use common::*;
use opendot_speaker_dsp::{Layout, Rate, Start, Tuning};
use std::{
    alloc::{GlobalAlloc, Layout as Memory, System},
    cell::Cell,
    hint::black_box,
    time::Instant,
};

thread_local! {
    static CALLS: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    let _ = CALLS.try_with(|calls| calls.set(calls.get() + 1));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Memory) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Memory) -> *mut u8 {
        count();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Memory, size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(at, layout, size) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Memory) {
        count();
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn calls() -> u64 {
    CALLS.with(Cell::get)
}

#[test]
fn the_counter_sees_allocations() {
    let before = calls();
    drop(black_box(Box::new(1_u8)));
    assert_eq!(calls() - before, 2);
}

#[test]
fn a_running_engine_never_touches_the_heap() {
    let mut filters = String::from("step 40\npeak 500 -3 1\nstep 100\n");
    for n in 1..=32 {
        filters.push_str(&format!("peak {} -1 2\n", 200 * n));
    }
    for rate in Rate::ALL {
        for tuning in [unprofiled(rate), Tuning::load(Ok(sealed(&filters)), rate)] {
            let now = Instant::now();
            let mut engine = cool(tuning, -12, LOUD, now);
            let mut dice = Dice(0x0bad_cafe_0bad_cafe);
            let mut floats: Vec<f32> = (0..9_600)
                .map(|_| f32::from_bits(dice.next() as u32))
                .collect();
            let mut integers: Vec<i16> = (0..9_600).map(|_| dice.next() as i16).collect();
            let mut pairs: Vec<[u8; 2]> = vec![[0xff, 0x7f]; 9_600];
            let mut bytes = vec![0x7f_u8; 9_600];
            let before = calls();
            for round in 0..40_u8 {
                engine.set_level(round * 3, round % 7 == 0);
                engine.set_temperature(Some(f64::from(round) * 3.0), now);
                black_box(engine.process(&mut floats, Layout::Mono, now)).unwrap();
                black_box(engine.process(&mut integers, Layout::Stereo, now)).unwrap();
                black_box(engine.process(&mut pairs, Layout::Stereo, now)).unwrap();
                black_box(engine.process_s16le(&mut bytes, Layout::Stereo, now)).unwrap();
                assert!(
                    engine
                        .process(&mut integers[..3], Layout::Stereo, now)
                        .is_err()
                );
                engine.begin(
                    Start {
                        percent: round * 5 % 101,
                        muted: false,
                        bypass: round % 2 == 0,
                    },
                    now,
                );
            }
            assert_eq!(calls() - before, 0);
        }
    }
}
