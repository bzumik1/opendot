#![cfg_attr(not(feature = "announce"), allow(dead_code))]

use super::{Inner, MAX_FRAMES, Mute, Phase, Voice};
use crate::timers::{self, Timers};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) const EVENT_INTENT_END: u64 = 6;
pub(super) const EVENT_STT_VAD_START: u64 = 11;
pub(super) const LIMIT: u32 = 5;

#[derive(Default)]
pub(super) struct FollowUp {
    pub(super) offered: bool,
    pub(super) armed: Option<Armed>,
    pub(super) listening: Option<u32>,
    pub(super) refused: bool,
    pub(super) heard: bool,
    pub(super) reports_speech: bool,
    pub(super) chain: u32,
}

pub(super) struct Armed {
    owner: u64,
    reported: Option<Instant>,
}

impl FollowUp {
    pub(super) fn entered(&mut self) {
        self.armed = None;
        self.listening = None;
        self.refused = false;
        self.heard = false;
        self.chain = 0;
    }

    pub(super) fn spoke(&mut self) {
        self.listening = None;
        self.heard = true;
    }

    pub(super) fn waits_until(&self, rest: Duration) -> Option<Instant> {
        let reported = self.armed.as_ref()?.reported?;
        Some(reported + rest)
    }
}

impl Inner {
    pub(super) fn disarm(&mut self, why: &str) {
        if self.follow.armed.take().is_some() {
            eprintln!("voice: follow-up dropped, {why}");
        }
    }

    pub(super) fn refuse_follow_up(&mut self, why: &str) {
        self.follow.refused = true;
        self.disarm(why);
    }

    pub(super) fn reported(&mut self, played: bool, now: Instant) {
        if !played {
            self.disarm("the sound was not played to its end");
        } else if let Some(armed) = &mut self.follow.armed {
            armed.reported = Some(now);
        }
    }

    fn arm(&mut self) {
        let Some(owner) = &self.owner else {
            return;
        };
        if self.mute() != Mute::Off {
            eprintln!("voice: follow-up not armed, muted");
            return;
        }
        if self.follow.chain >= LIMIT {
            eprintln!("voice: follow-up limit of {LIMIT} reached");
            return;
        }
        self.follow.armed = Some(Armed {
            owner: owner.id,
            reported: None,
        });
        eprintln!("voice: follow-up armed");
    }

    pub(super) fn arm_after_announcement(&mut self) {
        self.follow.chain = 0;
        self.follow.refused = false;
        self.arm();
    }
}

impl Voice {
    #[cfg(feature = "announce")]
    pub fn offer_follow_up(&self) -> bool {
        let mut inner = self.lock();
        inner.follow.offered = inner.has_ring();
        inner.follow.offered
    }

    #[cfg(feature = "announce")]
    pub(super) fn offers_follow_up(&self, inner: &Inner) -> bool {
        inner.follow.offered && self.speaker.get().is_some() && inner.has_ring()
    }

    #[cfg(feature = "announce")]
    pub(super) fn intent_ended(&self, id: u64, asks_back: bool) {
        let mut inner = self.lock();
        let current = matches!(
            inner.phase,
            Phase::Requested { .. } | Phase::Streaming { .. } | Phase::AwaitingEnd { .. }
        );
        if current && inner.owned_by(id) {
            inner.follow.reports_speech = inner.follow.heard;
        }
        let wanted = asks_back && current && !inner.follow.refused;
        if wanted && inner.owned_by(id) && self.offers_follow_up(&inner) {
            inner.arm();
        }
    }

    pub(super) fn follow_up(&self, inner: &mut Inner, now: Instant) -> bool {
        let Some(armed) = &inner.follow.armed else {
            return false;
        };
        let owner = armed.owner;
        let Some(reported) = armed.reported else {
            if inner.phase == Phase::Idle && !inner.responding {
                inner.disarm("there was no sound to play");
            }
            return false;
        };
        if inner.phase != Phase::Idle {
            if now >= reported + self.timing.drain {
                inner.disarm("the run before it did not end");
            }
            return false;
        }
        if let Some(why) = self.holds_follow_up(inner, owner) {
            inner.disarm(why);
            return false;
        }
        inner.follow.armed = None;
        let count = inner.follow.chain + 1;
        match self.begin(inner, MAX_FRAMES, None, || None) {
            Ok(()) => {
                inner.follow.chain = count;
                inner.follow.listening = Some(inner.run);
                eprintln!(
                    "voice: run {} started as follow-up {count} of {LIMIT}",
                    inner.run
                );
                true
            }
            Err(reason) => {
                eprintln!("voice: follow-up dropped, {reason}");
                false
            }
        }
    }

    fn holds_follow_up(&self, inner: &Inner, owner: u64) -> Option<&'static str> {
        let rings = |timers: &Arc<Timers>| {
            matches!(timers.light(Instant::now()), timers::Light::Ringing(_))
        };
        if self.closing().is_some() {
            Some("the agent stops")
        } else if inner.mute() != Mute::Off {
            Some("muted")
        } else if !inner.owned_by(owner) {
            Some("the client changed")
        } else if inner.waiting.is_some() {
            Some("another client waits")
        } else if self.timers.get().is_some_and(rings) {
            Some("a timer rings")
        } else if self.playing() {
            Some("something else plays")
        } else if !self.audible() {
            Some("the sound is off")
        } else if !inner.has_ring() {
            Some("there is no ring")
        } else {
            None
        }
    }

    #[cfg(feature = "announce")]
    fn audible(&self) -> bool {
        self.speaker.get().is_some_and(|speaker| speaker.audible())
    }

    #[cfg(not(feature = "announce"))]
    fn audible(&self) -> bool {
        false
    }

    pub(super) fn follow_up_silent(
        &self,
        inner: &mut Inner,
        started: Instant,
        now: Instant,
    ) -> bool {
        let limit = if inner.follow.reports_speech {
            self.timing.speech
        } else {
            self.timing.unreported
        };
        if inner.follow.listening != Some(inner.run) || now < started + limit {
            return false;
        }
        inner.follow.listening = None;
        eprintln!("voice: follow-up ended, nobody spoke");
        inner.settle(Phase::Aborting, "nobody spoke");
        true
    }
}
