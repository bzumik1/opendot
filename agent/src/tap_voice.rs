use crate::voice::{
    AudioSource, Capture as Captures, FRAME_BYTES, FRAME_SAMPLES, Mute, Supply, Timing, Voice,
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
        let mut samples = [0i16; FRAME_SAMPLES];
        match self.0.read(&mut samples) {
            voice_input::Read::Samples => {
                for (bytes, sample) in frame.as_chunks_mut::<2>().0.iter_mut().zip(samples) {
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

    fn queued(&self) -> u32 {
        (self.0.queued() / FRAME_SAMPLES) as u32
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
}
