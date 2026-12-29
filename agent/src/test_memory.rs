use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ffi::c_void,
    mem::MaybeUninit,
    panic::{self, AssertUnwindSafe},
    ptr, thread,
};

pub const MARK: [u8; 16] = [
    0x5a, 0xc3, 0x4b, 0x2d, 0x3a, 0x97, 0x6e, 0x51, 0x2f, 0x19, 0x7d, 0x0b, 0x61, 0xa4, 0xd8, 0x36,
];
const REMNANT: usize = 64;
pub const TRACE: usize = REMNANT - MARK.len();
static MARKS: [u8; TRACE] = {
    let mut marks = [0; TRACE];
    let mut at = 0;
    while at < TRACE {
        marks[at] = MARK[at % MARK.len()];
        at += 1;
    }
    marks
};
const STACK: usize = 4 << 20;
const SLOTS: usize = 64;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
    static SCANNING: Cell<bool> = const { Cell::new(false) };
    static FREED: [Cell<usize>; SLOTS] = const { [const { Cell::new(0) }; SLOTS] };
}

struct Heap;

#[global_allocator]
static HEAP: Heap = Heap;

fn note(change: isize) {
    let _ = LIVE.try_with(|live| {
        let now = live.get().wrapping_add(change);
        live.set(now);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
    });
}

fn scanning() -> bool {
    SCANNING.try_with(Cell::get).unwrap_or(false)
}

unsafe fn holds(start: *const u8, len: usize, trace: &[u8; TRACE]) -> bool {
    let found = unsafe { libc::memmem(start.cast(), len, trace.as_ptr().cast(), TRACE) };
    !found.is_null()
}

unsafe fn scan(start: *const u8, size: usize) {
    if scanning() && unsafe { holds(start, size, &MARKS) } {
        let _ = FREED.try_with(|freed| {
            if let Some(slot) = freed.iter().find(|slot| slot.get() == 0) {
                slot.set(size);
            }
        });
    }
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size().cast_signed());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, old: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note(size.cast_signed() - layout.size().cast_signed());
        let grown = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        let new = unsafe { System.alloc_zeroed(grown) };
        if !new.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(old, new, layout.size().min(size));
                scan(old, layout.size());
                System.dealloc(old, layout);
            }
        }
        new
    }

    unsafe fn dealloc(&self, old: *mut u8, layout: Layout) {
        note(-layout.size().cast_signed());
        unsafe {
            scan(old, layout.size());
            System.dealloc(old, layout);
        }
    }
}

#[cfg(feature = "announce")]
pub fn peak(work: impl FnOnce()) -> usize {
    let before = LIVE.get();
    PEAK.set(before);
    work();
    usize::try_from(PEAK.get() - before).unwrap_or(0)
}

struct Stack(*mut c_void);

impl Stack {
    fn new() -> Self {
        let start = unsafe {
            libc::mmap(
                ptr::null_mut(),
                STACK,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(start, libc::MAP_FAILED);
        Self(start)
    }

    fn holds(&self, trace: &[u8; TRACE]) -> bool {
        unsafe { holds(self.0.cast(), STACK, trace) }
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.0, STACK) };
    }
}

struct Job<F, T> {
    work: Option<F>,
    result: Option<(thread::Result<T>, Vec<usize>)>,
}

extern "C" fn run<F: FnOnce() -> T, T>(job: *mut c_void) -> *mut c_void {
    let job = unsafe { &mut *job.cast::<Job<F, T>>() };
    let work = job.work.take().unwrap();
    SCANNING.set(true);
    let result = panic::catch_unwind(AssertUnwindSafe(work));
    SCANNING.set(false);
    let freed = FREED.with(|freed| {
        let sizes = freed.iter().map(|slot| slot.replace(0));
        sizes.filter(|&size| size != 0).collect()
    });
    job.result = Some((result, freed));
    ptr::null_mut()
}

pub struct Left<T> {
    pub value: T,
    pub freed: Vec<usize>,
    stack: Stack,
}

impl<T> Left<T> {
    pub fn stack_holds(&self, trace: &[u8; TRACE]) -> bool {
        self.stack.holds(trace)
    }

    #[track_caller]
    pub fn assert_no_marks(self, label: &str) -> T {
        assert_eq!(self.freed, [0; 0], "{label}: marks in freed blocks");
        assert!(!self.stack_holds(&MARKS), "{label}: marks on the stack");
        self.value
    }
}

pub fn left_by<T: Send, F: FnOnce() -> T + Send>(work: F) -> Left<T> {
    let stack = Stack::new();
    let mut job = Job {
        work: Some(work),
        result: None,
    };
    let mut attributes = MaybeUninit::uninit();
    let mut id = MaybeUninit::uninit();
    unsafe {
        assert_eq!(libc::pthread_attr_init(attributes.as_mut_ptr()), 0);
        let set = libc::pthread_attr_setstack(attributes.as_mut_ptr(), stack.0, STACK);
        assert_eq!(set, 0);
        let created = libc::pthread_create(
            id.as_mut_ptr(),
            attributes.as_ptr(),
            run::<F, T>,
            (&raw mut job).cast(),
        );
        assert_eq!(created, 0);
        assert_eq!(libc::pthread_join(id.assume_init(), ptr::null_mut()), 0);
        libc::pthread_attr_destroy(attributes.as_mut_ptr());
    }
    let (result, freed) = job.result.unwrap();
    Left {
        value: result.unwrap_or_else(|cause| panic::resume_unwind(cause)),
        freed,
        stack,
    }
}

pub fn mark(bytes: &mut [u8]) {
    bytes.as_chunks_mut().0.fill(MARK);
}

mod tests {
    use super::*;
    use crate::wiped::{Wiped, with_clean_stack};
    use std::hint::black_box;

    fn marked<const N: usize>() -> [u8; N] {
        let mut bytes = [0; N];
        mark(&mut bytes);
        bytes
    }

    #[test]
    fn the_search_finds_what_an_ordinary_buffer_leaves() {
        let mut marks = vec![0; 1040];
        mark(&mut marks);
        let source = &marks[..];

        let heap = left_by(|| drop(black_box(source.to_vec())));
        assert_eq!(
            (heap.freed.as_slice(), heap.stack_holds(&MARKS)),
            (&[1040][..], false)
        );

        let moved = left_by(|| {
            let mut bytes = Vec::with_capacity(source.len());
            bytes.extend_from_slice(source);
            bytes.reserve_exact(4096);
            bytes.fill(0);
            drop(black_box(bytes));
        });
        assert_eq!(moved.freed, [1040]);

        let stack = left_by(|| {
            let mut bytes = [0u8; 1040];
            bytes.copy_from_slice(source);
            black_box(&mut bytes);
        });
        assert_eq!((stack.freed.len(), stack.stack_holds(&MARKS)), (0, true));
    }

    #[test]
    fn the_search_finds_a_remnant_that_starts_anywhere_in_a_mark() {
        let marks = marked::<{ REMNANT + MARK.len() }>();
        for phase in 0..MARK.len() {
            let remnant = &marks[phase..][..REMNANT];
            for before in [0, 1, 7, 100] {
                let block = [&vec![0; before], remnant, &[0; 9]].concat();
                let size = block.len();
                let source = &block[..];
                let heap = left_by(|| drop(black_box(source.to_vec())));
                assert_eq!(heap.freed, [size], "phase {phase}, before {before}");
            }
            let stack = left_by(|| {
                let mut bytes = [0u8; 4096];
                bytes[..REMNANT].copy_from_slice(remnant);
                black_box(&mut bytes);
            });
            assert!(stack.stack_holds(&MARKS), "phase {phase}");
        }
    }

    #[test]
    fn a_wiped_buffer_leaves_nothing() {
        let marks = marked::<1040>();
        let source = &marks[..];
        let left = left_by(|| {
            let mut longer = source.to_vec();
            longer.truncate(8);
            drop(Wiped::new(longer));

            let mut sent = Wiped::new(source.to_vec());
            sent.consume(400);
            assert_eq!(**sent, source[400..]);
            sent.consume(640);
            assert_eq!((sent.len(), sent.capacity()), (0, 0));

            let mut bytes = Wiped::new([0u8; 1040]);
            bytes.copy_from_slice(source);
            black_box(&mut bytes);

            let mut samples = Wiped::new([0i16; 520]);
            for (sample, bytes) in samples.iter_mut().zip(source.as_chunks().0) {
                *sample = i16::from_le_bytes(*bytes);
            }
            black_box(&mut samples);

            with_clean_stack(|| {
                let mut bytes = [0u8; 1040];
                bytes.copy_from_slice(source);
                black_box(&mut bytes);
            });
        });
        left.assert_no_marks("wiped buffers");
    }
}
