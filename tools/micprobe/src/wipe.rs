use crate::split::Output;
use std::hint::black_box;

pub trait Wipe {
    fn wipe(&mut self);
}

pub struct Wiped<'a, T: Wipe>(pub &'a mut T);

impl<T: Wipe> Drop for Wiped<'_, T> {
    fn drop(&mut self) {
        self.0.wipe();
    }
}

fn zero<T: Copy + Default>(samples: &mut [T]) {
    samples.fill(T::default());
    black_box(&*samples);
}

impl Wipe for Vec<f64> {
    fn wipe(&mut self) {
        zero(self);
    }
}

impl Wipe for Vec<Vec<i32>> {
    fn wipe(&mut self) {
        self.iter_mut().for_each(|channel| zero(channel));
    }
}

impl Wipe for Output {
    fn wipe(&mut self) {
        self.wideband
            .iter_mut()
            .chain(&mut self.voice_mics)
            .chain(&mut self.voice_refs)
            .for_each(|channel| zero(channel));
    }
}
