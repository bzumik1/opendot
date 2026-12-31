use crate::voice::{self, Confirmation, Mute, Voice};
use opendot_peripherals::{health::Health, scene};
use std::time::{Duration, Instant};

pub(crate) const CHECK: Duration = Duration::from_millis(200);
pub(crate) const RETRY: Duration = Duration::from_millis(100);
pub(crate) const MAX_TRANSFER: Duration = Duration::from_millis(500);
pub(crate) const ERROR_SCENE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Request {
    Probe,
    Show(scene::Voice),
    Refresh,
    Release,
}

pub(crate) fn timed(send: &mut impl FnMut(Request) -> bool, request: Request) -> bool {
    let start = Instant::now();
    send(request) && start.elapsed() < MAX_TRANSFER
}

#[derive(Default)]
pub(crate) struct Monitor {
    pub(crate) health: Health,
    shown: Option<(u32, scene::Voice)>,
    due: Option<Instant>,
    closings: u64,
    releasing: bool,
    extended: bool,
    failures: Option<u64>,
    error: Option<(u32, Instant)>,
}

impl Monitor {
    #[cfg(all(feature = "satellite-ring", opendot_ul9))]
    pub(crate) fn extended() -> Self {
        Self {
            extended: true,
            ..Self::default()
        }
    }

    fn scene(&mut self, light: scene::Voice, status: &voice::Status, now: Instant) -> scene::Voice {
        if self.failures.is_some_and(|seen| seen != status.failures) {
            self.error = Some((status.run, now + ERROR_SCENE));
        }
        self.failures = Some(status.failures);
        self.error = self
            .error
            .filter(|(run, until)| *run == status.run && now < *until);
        if light != scene::Voice::Idle {
            light
        } else if self.error.is_some() {
            scene::Voice::Error
        } else if status.responding {
            scene::Voice::Speaking
        } else if status.phase == "idle" {
            status.timer.unwrap_or_default().scene()
        } else {
            scene::Voice::Idle
        }
    }

    fn fail(&mut self, voice: &Voice, now: Instant) {
        if self.health.failed(now) {
            voice.set_ring(false);
            eprintln!("ring failed, Assist suspended");
        }
        self.releasing = true;
        self.shown = None;
        self.due = Some(now + RETRY);
    }

    pub(crate) fn step(
        &mut self,
        voice: &Voice,
        now: Instant,
        mut send: impl FnMut(Request) -> bool,
    ) {
        let status = voice.status();
        let closed = self.closings != status.closings;
        self.closings = status.closings;
        if self.health.verified() && !status.ready {
            self.fail(voice, now);
            self.due = None;
        }
        let muted = status.mute != Mute::Off;
        if muted || closed {
            self.health.unwatched();
        }
        let due = self.due.is_none_or(|at| now >= at);
        let capture = match status.capture {
            voice::Capture::Waiting => scene::Capture::NotYet,
            voice::Capture::Running => scene::Capture::Running,
            voice::Capture::Over => scene::Capture::Over,
            voice::Capture::Lost => scene::Capture::NotYet,
        };
        let mut light = match status.answering {
            true => scene::Voice::Idle,
            false => scene::Voice::from_phase(status.phase, capture).unwrap_or_default(),
        };
        if self.extended {
            light = self.scene(light, &status, now);
        }
        let active = matches!(status.phase, "starting" | "requested" | "streaming");
        let request = if self.releasing {
            if !due {
                return;
            }
            Request::Release
        } else if muted || closed {
            if self.shown.is_none() {
                return;
            }
            Request::Release
        } else if !self.health.verified() {
            if !due {
                return;
            }
            Request::Probe
        } else if light == scene::Voice::Idle {
            if self.shown.is_none() {
                return;
            }
            Request::Release
        } else if self.shown != Some((status.run, light)) {
            if self
                .shown
                .is_some_and(|(run, last)| run != status.run && last == light)
            {
                Request::Refresh
            } else {
                Request::Show(light)
            }
        } else if due && active {
            Request::Refresh
        } else {
            return;
        };
        if !timed(&mut send, request) {
            self.fail(voice, now);
            return;
        }
        self.due = Some(now + CHECK);
        match request {
            Request::Release => {
                self.shown = None;
                self.releasing = false;
            }
            Request::Probe => {
                let health = &mut self.health;
                if !voice.verify_ring(status.closings, || health.passed(now)) {
                    health.unwatched();
                }
            }
            Request::Show(_) | Request::Refresh => {
                self.shown = Some((status.run, light));
                let current = voice.status();
                if current.mute != Mute::Off
                    || current.closings != status.closings
                    || current.run != status.run
                    || !(matches!(
                        current.phase,
                        "starting" | "requested" | "streaming" | "awaiting the end"
                    ) || matches!(
                        light,
                        scene::Voice::Speaking
                            | scene::Voice::Error
                            | scene::Voice::Countdown(_)
                            | scene::Voice::Ringing(_)
                    ))
                {
                    if timed(&mut send, Request::Release) {
                        self.shown = None;
                    } else {
                        self.fail(voice, now);
                    }
                } else if active && voice.confirm(status.run, now) != Confirmation::Fresh {
                    self.due = None;
                }
            }
        }
    }
}
