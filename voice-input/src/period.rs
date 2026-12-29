use crate::{Captured, Input, SimulatedSwitch, State};
use micprobe::{
    frame::{Capture, UL9_CHANNELS},
    wipe::Wiped,
};
use std::mem::{size_of, take};

pub const MAX_PERIOD_FRAMES: usize = 4800;
pub const FRAME_BYTES: usize = UL9_CHANNELS * size_of::<i32>();
pub const MAX_PERIOD_BYTES: usize = MAX_PERIOD_FRAMES * FRAME_BYTES;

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
        let mut channels = take(&mut self.core.channels);
        let state = decoded(&mut channels, bytes, |block| {
            self.block_with(block, captured, released)
        });
        self.core.channels = channels;
        state
    }
}

pub(crate) fn decoded<T>(
    channels: &mut Vec<Vec<i32>>,
    bytes: &[u8],
    run: impl FnOnce(&[Vec<i32>]) -> T,
) -> T {
    let block = Wiped(channels);
    Capture::decode_s32le(bytes, UL9_CHANNELS, block.0);
    run(&block.0[..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::wiped_after;
    use micprobe::split::Output;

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

    #[cfg(feature = "simulation")]
    #[test]
    fn no_sample_stays_in_the_reused_buffers_after_a_period() {
        use crate::{
            Clock, Polarity,
            simulation::{Microphones, policy},
        };
        use micprobe::frame::{Capture, UL9_RATE};
        use std::sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        };
        let now = Arc::new(AtomicU64::new(1_000_000_000));
        let clock: Clock = Arc::new({
            let now = Arc::clone(&now);
            move || now.load(Ordering::SeqCst)
        });
        let mut microphones = Microphones::new(Arc::clone(&clock), 3);
        let (mut input, _tap) = Input::ul9(
            microphones.switch(),
            Polarity::SetMeansMuted,
            1,
            policy(0),
            clock,
        )
        .unwrap();
        let mut period = || {
            let (channels, captured) = microphones.block_of(1920);
            now.store(captured.mono_ns, Ordering::SeqCst);
            let rate = UL9_RATE;
            (Capture { rate, channels }.to_s32le(), captured)
        };
        let clean = |input: &Input<_>| {
            let core = &input.core;
            assert!(core.channels.iter().flatten().all(|&v| v == 0));
            let output = &core.output;
            assert!(
                output
                    .voice_mics
                    .iter()
                    .chain(&output.voice_refs)
                    .chain(&output.wideband)
                    .flatten()
                    .all(|&v| v == 0.0)
            );
        };
        let mut heard = 0;
        for _ in 0..60 {
            let (bytes, captured) = period();
            input.period_with(&bytes, captured, |samples| {
                heard += samples.iter().filter(|&&v| v != 0.0).count();
            });
            clean(&input);
        }
        assert!(heard > 1000);
        assert_eq!(input.core.channels[0].len(), 1920);
        assert_eq!(input.core.output.voice_mics[1].len(), 320);
        let (bytes, captured) = period();
        input.period(&bytes[1..], captured);
        clean(&input);
        let (bytes, captured) = period();
        input.period(&bytes, captured);
        clean(&input);
    }

    #[test]
    fn the_decoded_block_is_zero_after_a_panic_in_its_period() {
        let mut channels = Vec::new();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            decoded(&mut channels, &[7; 4 * FRAME_BYTES], |block| {
                assert!(block.iter().flatten().all(|&v| v != 0));
                panic!("released closure")
            })
        }));
        assert!(result.is_err());
        assert_eq!(channels.len(), UL9_CHANNELS);
        assert!(channels.iter().all(|channel| channel == &[0; 4]));
    }

    #[test]
    fn the_released_samples_are_zero_after_a_panic_in_their_period() {
        let mut output = Output::default();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wiped_after(&mut output, |output| {
                output.voice_mics = vec![vec![0.5; 320]; 3];
                panic!("released closure")
            })
        }));
        assert!(result.is_err());
        assert_eq!(output.voice_mics, vec![vec![0.0; 320]; 3]);
    }

    #[test]
    fn the_bounds_are_whole_frames_of_six_four_byte_slots() {
        assert_eq!(FRAME_BYTES, 24);
        assert_eq!(MAX_PERIOD_BYTES % FRAME_BYTES, 0);
        assert_eq!(MAX_PERIOD_BYTES, 115_200);
    }
}
