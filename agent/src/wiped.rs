use std::{
    mem::MaybeUninit,
    ops::{Deref, DerefMut},
    ptr,
    sync::atomic::{Ordering, compiler_fence},
};

const STACK_BELOW: usize = 8 * 1024;

pub trait Wipe {
    fn wipe(&mut self);
}

unsafe fn zero(start: *mut u8, len: usize) {
    for at in 0..len {
        unsafe { ptr::write_volatile(start.add(at), 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

impl Wipe for Vec<u8> {
    fn wipe(&mut self) {
        unsafe { zero(self.as_mut_ptr(), self.capacity()) };
    }
}

impl<const N: usize> Wipe for [u8; N] {
    fn wipe(&mut self) {
        unsafe { zero(self.as_mut_ptr(), N) };
    }
}

impl<const N: usize> Wipe for [i16; N] {
    fn wipe(&mut self) {
        unsafe { zero(self.as_mut_ptr().cast(), size_of::<Self>()) };
    }
}

#[derive(Default)]
pub struct Wiped<T: Wipe>(T);

impl<T: Wipe> Wiped<T> {
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

impl Wiped<Vec<u8>> {
    pub fn consume(&mut self, count: usize) {
        self.0.drain(..count);
        if self.0.is_empty() {
            *self = Self::default();
        }
    }
}

impl<T: Wipe> Deref for Wiped<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl AsMut<[u8]> for Wiped<Vec<u8>> {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

impl<const N: usize> DerefMut for Wiped<[u8; N]> {
    fn deref_mut(&mut self) -> &mut [u8; N] {
        &mut self.0
    }
}

impl<const N: usize> DerefMut for Wiped<[i16; N]> {
    fn deref_mut(&mut self) -> &mut [i16; N] {
        &mut self.0
    }
}

impl<T: Wipe> Drop for Wiped<T> {
    fn drop(&mut self) {
        self.0.wipe();
    }
}

pub fn with_clean_stack<T>(work: impl FnOnce() -> T) -> T {
    let value = below(work);
    clear_below();
    value
}

#[inline(never)]
fn below<T>(work: impl FnOnce() -> T) -> T {
    work()
}

#[inline(never)]
fn clear_below() {
    let mut below = [MaybeUninit::<u8>::uninit(); STACK_BELOW];
    unsafe { zero(below.as_mut_ptr().cast(), below.len()) };
}
