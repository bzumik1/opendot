use crate::{
    voice::{
        AudioSource, Capture as Captures, FRAME_BYTES, FRAME_SAMPLES, Mute, Supply, Timing, Voice,
    },
    wiped::Wiped,
};
use micprobe::mute::Closed;
use std::{
    fs,
    io::{self, Read},
    path::Path,
};
use voice_input::{Reason, Session, State, Tap};

pub struct TapSource(pub Session);

impl AudioSource for TapSource {
    fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
        let mut samples = Wiped::new([0i16; FRAME_SAMPLES]);
        match self.0.read(samples.as_mut_slice()) {
            voice_input::Read::Samples => {
                for (bytes, sample) in frame.as_chunks_mut::<2>().0.iter_mut().zip(samples.iter()) {
                    *bytes = sample.to_le_bytes();
                }
                Supply::Frame
            }
            voice_input::Read::Pending => Supply::Pending,
            voice_input::Read::End => Supply::End,
            voice_input::Read::Lost => Supply::Lost,
        }
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn discard(&mut self) {
        self.0.restart();
    }

    fn capture(&self) -> Captures {
        match self.0.capture() {
            voice_input::Capture::Waiting => Captures::Waiting,
            voice_input::Capture::Running => Captures::Running,
            voice_input::Capture::Over => Captures::Over,
            voice_input::Capture::Lost => Captures::Lost,
        }
    }
}

pub(crate) fn read(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let failed = |e: io::Error| format!("cannot read {}: {e}", path.display());
    if !fs::metadata(path).map_err(failed)?.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut data))
        .map_err(failed)?;
    if data.len() > limit {
        return Err(format!("{} is larger than {limit} bytes", path.display()));
    }
    Ok(data)
}

pub(crate) fn voice(tap: Tap) -> Voice {
    Voice::with_source(
        Timing::default(),
        Box::new(move |frames| {
            let session = tap.start(frames as usize * FRAME_SAMPLES)?;
            Some(Box::new(TapSource(session)))
        }),
    )
}

pub(crate) fn mute(state: State) -> Option<Mute> {
    match state {
        State::Open => Some(Mute::Off),
        State::Rearming => None,
        State::Closed(Reason::Gate(Closed::Muted)) => Some(Mute::On),
        State::Closed(_) => Some(Mute::Unknown),
    }
}

pub(crate) fn update(
    voice: &Voice,
    listener: Option<&mut crate::wake::Listener>,
    last: State,
    state: State,
) {
    if state != State::Open
        && let Some(listener) = listener
    {
        listener.clear();
    }
    if last != state
        && let Some(level) = mute(state)
    {
        voice.set_mute(level);
    }
    voice.captured();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_input_never_unmutes() {
        for closed in [Closed::SuspectCut, Closed::PartialCut] {
            assert_eq!(
                mute(State::Closed(Reason::Gate(closed))),
                Some(Mute::Unknown)
            );
        }
    }

    #[cfg(feature = "simulated-voice-input")]
    #[test]
    fn a_read_leaves_no_samples_on_the_stack() {
        use crate::test_memory::{TRACE, left_by};
        use micprobe::frame::{Capture as Frames, UL9_RATE};
        use std::sync::{
            Arc,
            atomic::{AtomicU64, Ordering::SeqCst},
        };
        use voice_input::{
            Input,
            simulation::{Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, policy},
        };

        const LEVEL: i32 = 0x5ac3_1200;
        let now = Arc::new(AtomicU64::new(START_NS));
        let read = Arc::clone(&now);
        let clock: voice_input::Clock = Arc::new(move || read.load(SeqCst));
        let mut microphones = Microphones::new(clock.clone(), 7);
        let policy = policy(SYNTHETIC_LATENCY_MS);
        let (mut input, tap) =
            Input::ul9(microphones.switch(), POLARITY, 0, policy, clock).unwrap();
        let mut source = None;
        let mut frame = [0; FRAME_BYTES];
        let mut steady = 0;
        for _ in 0..1000 {
            let (mut channels, captured) = microphones.block_of(1920);
            for samples in &mut channels {
                samples.fill(LEVEL);
            }
            now.store(now.load(SeqCst).max(captured.mono_ns), SeqCst);
            let period = Frames {
                rate: UL9_RATE,
                channels,
            };
            let state = input.period(&period.to_s32le(), captured);
            if state == State::Open && source.is_none() {
                source = tap.start(usize::MAX).map(TapSource);
            }
            let Some(source) = &mut source else { continue };
            if steady == 2 {
                break;
            }
            if matches!(source.read(&mut frame), Supply::Frame) {
                let pcm = ((LEVEL + 0x8000) >> 16) as i16;
                let same = frame
                    .as_chunks()
                    .0
                    .iter()
                    .all(|&s| i16::from_le_bytes(s) == pcm);
                steady += u32::from(same);
            }
        }
        assert_eq!(steady, 2);
        let mut source = source.unwrap();
        frame.fill(0);
        let left = left_by(|| source.read(&mut frame));
        assert!(matches!(left.value, Supply::Frame));
        let trace: &[u8; TRACE] = frame.first_chunk().unwrap();
        assert_ne!(trace, &[0; TRACE]);
        assert!(!left.stack_holds(trace));
    }
}
