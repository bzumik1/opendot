use crate::{
    alsa_device::{self, Device, OpenError, Target},
    mixer::Mixer,
    speaker::{self, Board, Card, Files, Opening},
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

const PRODUCTION: Target = Target {
    address: "hw:0,1",
    card: 0,
    device: 1,
    pcm_id: "DL2 Playback (*)",
};

#[cfg(not(all(test, opendot_aloop)))]
type Panel = Mixer;

#[cfg(all(test, opendot_aloop))]
struct Panel(Mixer);

#[cfg(not(all(test, opendot_aloop)))]
fn panel(mixer: Mixer) -> Panel {
    mixer
}

#[cfg(all(test, opendot_aloop))]
fn panel(mixer: Mixer) -> Panel {
    Panel(mixer)
}

#[cfg(all(test, opendot_aloop))]
impl speaker::Controls for Panel {
    fn info(&mut self, name: &str) -> Result<speaker::ControlInfo, String> {
        let mut info = speaker::Controls::info(&mut self.0, name)?;
        if speaker::LOCKED_SWITCHES.contains(&name) {
            info.writable = false;
        }
        Ok(info)
    }

    fn read(&mut self, name: &str) -> Result<i64, String> {
        speaker::Controls::read(&mut self.0, name)
    }

    fn write(&mut self, name: &str, value: i64) -> Result<(), String> {
        speaker::Controls::write(&mut self.0, name, value)
    }
}

pub struct Hardware {
    files: Files,
    target: Target,
    card: Card,
}

impl Hardware {
    pub fn production() -> Result<Self, String> {
        Ok(Self {
            files: Files::find(Path::new("/"))?,
            target: PRODUCTION,
            card: speaker::CARD,
        })
    }

    #[cfg(all(test, opendot_aloop))]
    pub fn with(root: &Path, target: Target, card: Card) -> Result<Self, String> {
        Ok(Self {
            files: Files::find(root)?,
            target,
            card,
        })
    }

    fn mixer(&self) -> Result<Panel, String> {
        alsa_device::refuse_alsa_environment()?;
        Mixer::open(&self.card).map(panel)
    }

    fn files_ready(&self) -> Result<(), String> {
        if !self.files.playback_enabled() {
            return Err("this image does not enable playback (opendot,playback-enabled)".into());
        }
        if self.files.fault() {
            return Err("the amplifier reports a fault or its state is unreadable".into());
        }
        Ok(())
    }
}

impl Board for Hardware {
    type Pcm = Device;

    fn verify(&mut self) -> Result<(), String> {
        self.files_ready()?;
        speaker::verify_controls(&mut self.mixer()?)
    }

    fn disarm(&mut self) -> Result<(), String> {
        speaker::disarm_controls(&mut self.mixer()?)
    }

    fn arm(&mut self) -> Result<(), String> {
        self.files_ready()?;
        speaker::arm_controls(&mut self.mixer()?)
    }

    fn open(&mut self) -> Result<Device, Opening> {
        self.mixer().map_err(Opening::Refused)?;
        Device::open(self.target, Arc::default(), Arc::new(Mutex::new(None))).map_err(|error| {
            match error {
                OpenError::Busy => Opening::Busy,
                OpenError::Failed(text) => Opening::Refused(text),
            }
        })
    }

    fn close(&mut self, pcm: Device) -> Result<(), String> {
        pcm.close()
    }

    fn fault(&mut self) -> bool {
        self.files.fault()
    }

    fn off(&mut self) -> bool {
        self.files.off()
    }

    fn silence(&mut self) -> Result<(), String> {
        self.files.silence().map_err(|error| error.to_string())
    }
}
