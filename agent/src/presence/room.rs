use opendot_ultrasound_presence::{
    Capture, Conditions, Config, Mute, Rate, Speaker, Status, Timing, Variant,
    simulation::{self, Scene},
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub const STEP: Duration = simulation::Bench::STEP;
const RATE: Rate = Rate::Hz48000;
const LOOK: u32 = 10;
const HOLD: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Script {
    scene: Scene,
    conditions: Conditions,
    bad_samples: bool,
}

fn parse(text: &str) -> Option<Script> {
    let mut words = text.split_whitespace();
    let mut script = Script {
        scene: Scene::parse(words.next()?)?,
        conditions: Conditions {
            opt_in: true,
            playback_enabled: true,
            playback_disabled: false,
            variant: Variant::Known,
            mute: Mute::Unmuted,
            capture: Capture::Healthy,
            speaker: Speaker::Idle,
            safe_mode: true,
        },
        bad_samples: false,
    };
    let conditions = &mut script.conditions;
    for word in words {
        match word {
            "playback-not-enabled" => conditions.playback_enabled = false,
            "unknown-board" => conditions.variant = Variant::Unknown,
            "muted" => conditions.mute = Mute::Muted,
            "mute-unknown" => conditions.mute = Mute::Unknown,
            "capture-fault" => conditions.capture = Capture::Fault,
            "bad-samples" => script.bad_samples = true,
            "speaker-fault" => conditions.speaker = Speaker::Fault,
            "safe-mode-off" => conditions.safe_mode = false,
            "speaker-busy" => conditions.speaker = Speaker::Busy,
            _ => return None,
        }
    }
    Some(script)
}

pub struct Bench {
    path: PathBuf,
    playback_disabled: bool,
    script: Option<Script>,
    room: simulation::Bench,
    steps: u32,
}

impl Bench {
    pub fn new(path: &Path, playback_disabled: bool) -> Self {
        let standard = Config::standard(RATE);
        let timing = Timing {
            hold: HOLD,
            ..Timing::default()
        };
        let config = Config::new(RATE, standard.carrier_hz(), standard.level_dbfs(), timing)
            .unwrap_or(standard);
        Self {
            path: path.into(),
            playback_disabled,
            script: None,
            room: simulation::Bench::new(&config, 1),
            steps: 0,
        }
    }

    pub fn step(&mut self) -> Status {
        if self.steps.is_multiple_of(LOOK) {
            self.script = fs::read_to_string(&self.path)
                .ok()
                .and_then(|text| parse(&text));
        }
        self.steps = self.steps.wrapping_add(1);
        let mut conditions = self.script.map(|s| s.conditions).unwrap_or_default();
        conditions.playback_disabled |= self.playback_disabled;
        if let Some(script) = self.script {
            self.room.set(script.scene);
        }
        let bad_samples = self.script.is_some_and(|script| script.bad_samples);
        self.room.step(&conditions, bad_samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opendot_ultrasound_presence::Block;

    #[test]
    fn a_script_is_a_scene_and_known_words() {
        let still = parse("still\n").unwrap();
        assert_eq!(opendot_ultrasound_presence::check(&still.conditions), None);
        assert_eq!(parse("walk muted").unwrap().conditions.mute, Mute::Muted);
        for bad in ["", "muted", "still loud", "sleep"] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_file_steers_a_real_session() {
        let name = format!("opendot-presence-scene-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let run = |bench: &mut Bench, text: &str, steps: usize| {
            fs::write(&path, text).unwrap();
            (0..steps).map(|_| bench.step()).last().unwrap()
        };
        let mut bench = Bench::new(&path, false);
        assert_eq!(bench.step(), Status::Blocked(Block::PlaybackNotEnabled));
        assert_eq!(run(&mut bench, "still", 700), Status::Clear);
        assert_eq!(run(&mut bench, "walk", 300), Status::Occupied);
        assert_eq!(
            run(&mut bench, "walk muted", 11),
            Status::Blocked(Block::Muted)
        );
        assert!(bench.room.emitted().iter().all(|sample| *sample == 0.0));
        assert_eq!(
            run(&mut bench, "still bad-samples", 11),
            Status::Blocked(Block::CaptureFault)
        );
        assert_eq!(run(&mut bench, "still", 700), Status::Clear);
        let mut disabled = Bench::new(&path, true);
        for _ in 0..300 {
            let status = disabled.step();
            assert_eq!(status, Status::Blocked(Block::PlaybackDisabled));
            assert!(disabled.room.emitted().iter().all(|sample| *sample == 0.0));
        }
        let _ = fs::remove_file(&path);
    }
}
