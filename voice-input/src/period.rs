use crate::{Captured, Input, SimulatedSwitch, State};
use micprobe::frame::{Capture, UL9_CHANNELS, UL9_RATE};
use std::{hint::black_box, mem::size_of};

pub const MAX_PERIOD_FRAMES: usize = 4800;
pub const FRAME_BYTES: usize = UL9_CHANNELS * size_of::<i32>();
pub const MAX_PERIOD_BYTES: usize = MAX_PERIOD_FRAMES * FRAME_BYTES;

struct Wiped<'a>(&'a mut Vec<Vec<i32>>);

impl Drop for Wiped<'_> {
    fn drop(&mut self) {
        for channel in self.0.iter_mut() {
            channel.iter_mut().for_each(|sample| *sample = 0);
            black_box(&*channel);
        }
    }
}

impl<O> Input<O>
where
    O: SimulatedSwitch,
{
    pub fn period(&mut self, bytes: &[u8], captured: Captured) -> State {
        self.period_with(bytes, captured, |_| {})
    }

    pub fn period_with(
        &mut self,
        bytes: &[u8],
        captured: Captured,
        released: impl FnOnce(&[f32]),
    ) -> State {
        if bytes.is_empty()
            || !bytes.len().is_multiple_of(FRAME_BYTES)
            || bytes.len() > MAX_PERIOD_BYTES
        {
            return self.block_with(&[], captured, released);
        }
        decoded(bytes, |block| self.block_with(block, captured, released))
    }
}

pub(crate) fn decoded<T>(bytes: &[u8], run: impl FnOnce(&[Vec<i32>]) -> T) -> T {
    let parsed = Capture::from_s32le(bytes, UL9_CHANNELS, UL9_RATE);
    let mut channels = parsed.capture.channels;
    let block = Wiped(&mut channels);
    run(&block.0[..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_decoded_scratch_is_zero_when_the_guard_ends() {
        let mut channels = vec![vec![i32::MIN, -1, 1, i32::MAX]; UL9_CHANNELS];
        drop(Wiped(&mut channels));
        assert!(channels.iter().flatten().all(|&sample| sample == 0));
        assert_eq!(channels.len(), UL9_CHANNELS);
    }

    #[test]
    fn the_decoded_scratch_is_zero_when_a_panic_unwinds() {
        let mut channels = vec![vec![7; 4800]; UL9_CHANNELS];
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = Wiped(&mut channels);
            panic!("released closure");
        }));
        assert!(result.is_err());
        assert!(channels.iter().flatten().all(|&sample| sample == 0));
    }

    #[test]
    fn the_bounds_are_whole_frames_of_six_four_byte_slots() {
        assert_eq!(FRAME_BYTES, 24);
        assert_eq!(MAX_PERIOD_BYTES % FRAME_BYTES, 0);
        assert_eq!(MAX_PERIOD_BYTES, 115_200);
    }
}
