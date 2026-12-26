#[cfg(feature = "satellite-ring")]
use super::lights::{Lights, Refusal, Transfer};
use super::{
    Built, Input, Microphone, Opened, Pace, Satellite, Sink, Slot, detector, offer, process_exit,
    stderr, voice,
};
#[cfg(feature = "satellite-ring")]
use crate::hardware_ring::{self, Ceiling};
use crate::{keys::Keys, live_voice::buttons, voice::Voice};
use micprobe::evdev::{Syscalls, linux::Kernel};
use opendot_peripherals::{
    files::Tree,
    improv::buttons::{Buttons, Decision},
    input,
    scene::Mute as Switch,
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use voice_input::{Clock, State, alsa::live::Ul9};
use wake_word::Detector;

pub(crate) const CPLD: &str = "/sys/bus/i2c/devices/3-0008";
const MICROPHONE: usize = 0;

struct Declined(Buttons);

impl Keys for Declined {
    fn next(&mut self) -> io::Result<(Decision, bool, Switch)> {
        let decision = self.0.poll(Duration::from_millis(20))?;
        Ok((decision, self.0.action_pending(), self.0.mute()))
    }

    fn window(&mut self, _voice: &Voice) -> io::Result<()> {
        self.0.cancel_window();
        eprintln!("Long Action press cancelled, the satellite has no Improv window");
        Ok(())
    }
}

struct Pcm(Ul9);

impl Input for Pcm {
    fn period(&mut self, hear: &mut dyn FnMut(&[f32], u64)) -> Result<State, String> {
        self.0
            .period_with(|samples, end_ns| hear(samples, end_ns))
            .map_err(|e| format!("capture failed: {e:?}"))
    }

    fn suspended(&self) -> bool {
        self.0.suspended()
    }

    fn close(self: Box<Self>) -> Result<(), String> {
        self.0
            .close()
            .map_err(|e| format!("capture close failed: {e:?}"))
    }
}

pub(crate) struct Ul9Microphone {
    cpld: PathBuf,
}

impl Ul9Microphone {
    pub(crate) fn new() -> Self {
        Self {
            cpld: PathBuf::from(CPLD),
        }
    }
}

impl Microphone for Ul9Microphone {
    fn open(&mut self) -> Result<Opened, String> {
        let info = input::discover(&Tree::new("/sys")).map_err(|e| e.to_string())?;
        let event = Path::new("/dev/input").join(&info.event);
        let (capture, tap) = Ul9::open_routed(&event, &self.cpld, MICROPHONE)
            .map_err(|e| format!("UL9 unavailable: {e:?}"))?;
        let keys = match buttons::open(&event, capture.mute_polarity()) {
            Ok(keys) => keys,
            Err(e) => {
                return Err(match capture.close() {
                    Ok(()) => e,
                    Err(why) => format!("{e}; closing the capture failed: {why:?}"),
                });
            }
        };
        let clock: Clock = Arc::new(|| Kernel.monotonic_ns().unwrap_or(0));
        Ok(Opened {
            input: Box::new(Pcm(capture)),
            tap,
            keys: Box::new(Declined(keys)),
            clock,
        })
    }
}

#[cfg(feature = "satellite-ring")]
struct PanelLights;

#[cfg(feature = "satellite-ring")]
impl Lights for PanelLights {
    fn open(&mut self) -> Result<Transfer, Refusal> {
        if let Ceiling::Unverified = hardware_ring::ceiling().map_err(Refusal::Failed)? {
            return Err(Refusal::Unverified);
        }
        let mut ring = hardware_ring::open().map_err(Refusal::Failed)?;
        Ok(Box::new(move |request| {
            hardware_ring::transfer(&mut ring, request)
        }))
    }
}

#[cfg(feature = "satellite-ring")]
fn lights(ceiling: Result<Ceiling, String>, sink: &Sink) -> Option<Box<dyn Lights>> {
    match ceiling {
        Ok(Ceiling::Unverified) => {
            sink(&format!("ring: off, {}", hardware_ring::UNVERIFIED));
            None
        }
        Ok(Ceiling::Approved(..)) | Err(_) => Some(Box::new(PanelLights)),
    }
}

fn wake(path: Option<&Path>, sink: &Sink) -> Option<Detector> {
    detector(path).unwrap_or_else(|e| {
        sink(&format!(
            "wake word: off, {e}; only the button starts Assist"
        ));
        None
    })
}

pub(crate) fn build(wake_word: Option<&Path>, wake_audio: Option<u32>) -> Result<Built, String> {
    let detector = wake(wake_word, &stderr());
    let slot: Slot = Arc::new(Mutex::new(None));
    let voice = voice(&slot);
    #[cfg(feature = "satellite-ring")]
    let fitted = lights(hardware_ring::ceiling(), &stderr());
    #[cfg(feature = "satellite-ring")]
    let shown = fitted.is_some();
    #[cfg(not(feature = "satellite-ring"))]
    let shown = false;
    if shown {
        offer(&voice, detector.as_ref(), wake_audio, true);
    } else if wake_audio.is_some() {
        stderr()("wake audio: off, there is no ring to show it");
    }
    let satellite = Satellite::new(
        Box::new(Ul9Microphone::new()),
        detector,
        &slot,
        voice,
        Pace::default(),
        process_exit(),
        stderr(),
    );
    #[cfg(feature = "satellite-ring")]
    let satellite = match fitted {
        Some(lights) => satellite.with_lights(lights),
        None => satellite,
    };
    Ok(Built {
        voice: Arc::clone(&satellite.voice),
        console: Box::new(|_| {}),
        satellite,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "satellite-ring")]
    use opendot_peripherals::ring::Chip;
    #[cfg(feature = "satellite-ring")]
    use std::num::NonZeroU8;

    fn sink() -> (Sink, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&lines);
        (
            Arc::new(move |text| seen.lock().unwrap().push(text.to_string())),
            lines,
        )
    }

    #[test]
    fn an_unusable_model_leaves_the_button() {
        let (sink, lines) = sink();
        assert!(wake(None, &sink).is_none());
        assert!(lines.lock().unwrap().is_empty());
        let dir = std::env::temp_dir().join(format!("opendot-model-{}", std::process::id()));
        std::fs::write(&dir, b"not a model").unwrap();
        assert!(wake(Some(&dir), &sink).is_none());
        std::fs::remove_file(&dir).unwrap();
        assert!(wake(Some(&dir), &sink).is_none());
        let lines = lines.lock().unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().all(|l| {
            l.starts_with("wake word: off, ") && l.ends_with("; only the button starts Assist")
        }));
    }

    #[cfg(feature = "satellite-ring")]
    #[test]
    fn an_unverified_ceiling_runs_without_a_ring_and_says_so_once() {
        let (sink, lines) = sink();
        assert!(lights(Ok(Ceiling::Unverified), &sink).is_none());
        assert_eq!(
            *lines.lock().unwrap(),
            ["ring: off, unverified LED current limit"]
        );
    }

    #[cfg(feature = "satellite-ring")]
    #[test]
    fn an_approved_ceiling_or_a_failed_discovery_keeps_a_ring_that_gates_listening() {
        let (sink, lines) = sink();
        let approved = Ceiling::Approved(Chip::Lp5036, NonZeroU8::new(26).unwrap());
        assert!(lights(Ok(approved), &sink).is_some());
        assert!(lights(Err("no chip".into()), &sink).is_some());
        assert!(lines.lock().unwrap().is_empty());
    }

    #[cfg(feature = "satellite-ring")]
    #[test]
    fn the_shipped_service_has_a_ring_on_the_lp5036_only() {
        for chip in Chip::ALL {
            let (sink, _) = sink();
            let ceiling = match hardware_ring::approved(chip) {
                Some(ceiling) => Ceiling::Approved(chip, ceiling),
                None => Ceiling::Unverified,
            };
            assert_eq!(lights(Ok(ceiling), &sink).is_some(), chip == Chip::Lp5036);
        }
    }
}
