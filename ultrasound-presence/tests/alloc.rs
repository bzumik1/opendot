use opendot_ultrasound_presence::{
    Capture, Conditions, Config, Mute, Rate, Session, Speaker, Status, Variant,
    simulation::{Room, Scene},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    time::Duration,
};

struct Counting;

thread_local! {
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    let _ = CALLS.try_with(|calls| calls.set(calls.get() + 1));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn calls(work: impl FnOnce()) -> usize {
    let before = CALLS.get();
    work();
    CALLS.get() - before
}

#[test]
fn the_counter_sees_allocations() {
    assert!(calls(|| drop(std::hint::black_box(vec![1u8; 64]))) >= 2);
}

#[test]
fn a_whole_session_allocates_nothing() {
    for rate in Rate::ALL {
        let good = Conditions {
            opt_in: true,
            playback_enabled: true,
            playback_disabled: false,
            variant: Variant::Known,
            mute: Mute::Unmuted,
            capture: Capture::Healthy,
            speaker: Speaker::Idle,
            safe_mode: true,
        };
        let muted = Conditions {
            mute: Mute::Muted,
            ..good
        };
        let mut session = Session::<3>::new(&Config::standard(rate));
        let mut room = Room::<3>::new(rate, 1);
        let mut out = [0.0; 960];
        let mut heard = [[0.0; 3]; 960];
        let steps = rate.hz() / 960;
        let mut seen = [false; 3];
        let allocations = calls(|| {
            for step in 0..14 * steps {
                if step == 8 * steps {
                    room.set(Scene::Walk);
                }
                let now = Duration::from_secs(1) / steps * step;
                session.update(now, if step > 12 * steps { &muted } else { &good });
                session.render(now, &mut out);
                room.hear(&out, &mut heard);
                session.capture(now, &heard);
                match session.status() {
                    Status::Clear => seen[0] = true,
                    Status::Occupied => seen[1] = true,
                    Status::Blocked(_) if step > 12 * steps => seen[2] = true,
                    _ => {}
                }
            }
        });
        assert_eq!(allocations, 0);
        assert_eq!(seen, [true; 3]);
    }
}
