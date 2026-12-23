mod common;

use common::Sysfs;
use opendot_peripherals::telemetry::{Interface, Reader};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNT.try_with(|count| count.set(count.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn looking_does_not_use_the_heap() {
    let root = Sysfs::new();
    root.telemetry();
    let interface = Interface::new("wlan0").unwrap();
    let mut reader = Reader::new(&root.0.join("sys"), &root.0.join("proc"));
    let before = COUNT.get();
    let good = reader.snapshot(&interface);
    let whole = COUNT.get();
    root.remove("sys");
    root.remove("proc");
    let removed = COUNT.get();
    let bad = reader.snapshot(&interface);
    let after = COUNT.get();
    assert!(good.temperature.is_ok() && good.signal.is_ok());
    assert!(good.passive_trip.is_ok() && good.cooling.is_ok() && good.frequency.current.is_ok());
    assert!(good.load.is_ok() && good.memory.is_ok() && good.uptime.is_ok());
    assert!(bad.temperature.is_err() && bad.signal.is_err());
    assert_eq!((whole - before, after - removed), (0, 0));
    drop(vec![0u8; 1]);
    assert!(COUNT.get() > after);
}
