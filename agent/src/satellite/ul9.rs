use super::{
    Built, Input, Microphone, Opened, Pace, Satellite, Slot, detector, process_exit, stderr, voice,
};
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
        let keys = match buttons::open(&event) {
            Ok(keys) => keys,
            Err(e) => {
                let _ = capture.close();
                return Err(e);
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

pub(crate) fn build(wake_word: Option<&Path>) -> Result<Built, String> {
    let detector = detector(wake_word)?;
    let slot: Slot = Arc::new(Mutex::new(None));
    let voice = voice(&slot);
    let satellite = Satellite::new(
        Box::new(Ul9Microphone::new()),
        detector,
        &slot,
        voice,
        Pace::default(),
        process_exit(),
        stderr(),
    );
    Ok(Built {
        voice: Arc::clone(&satellite.voice),
        console: Box::new(|_| {}),
        satellite,
    })
}
