use super::{Inner, Mute, Voice};
use crate::timers::{Dismissal, Light};
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub const TAP_AGE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Ringing,
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    Speech(u64),
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    Media(u64),
}

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ringing => "the ring",
            Self::Speech(_) => "the speech",
            Self::Media(_) => "the media",
        }
    }
}

#[derive(Default)]
pub struct Counters {
    pub acted: AtomicU64,
    pub outdated: AtomicU64,
    pub dropped: AtomicU64,
    pub echo: AtomicU64,
    pub unknown: AtomicU64,
    pub behind: AtomicU64,
}

impl fmt::Display for Counters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let read = |count: &AtomicU64| count.load(Ordering::Relaxed);
        write!(
            f,
            "{} acted, {} outdated, {} dropped with the input, refused: {} heard in the output, {} output not yet known, {} output not yet scored",
            read(&self.acted),
            read(&self.outdated),
            read(&self.dropped),
            read(&self.echo),
            read(&self.unknown),
            read(&self.behind),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopToken {
    epoch: u64,
    pub target: Target,
}

impl Voice {
    pub fn with_stop_target<R>(&self, step: impl FnOnce(Option<StopToken>) -> R) -> R {
        let inner = self.guard();
        step(self.permitted(&inner))
    }

    pub fn set_stop_counters(&self, counters: Arc<Counters>) -> bool {
        self.stop_counters.set(counters).is_ok()
    }

    pub(super) fn stop_report(&self) -> Result<String, String> {
        let counters = self.stop_counters.get().ok_or("the stop word is off")?;
        Ok(counters.to_string())
    }

    #[cfg(all(test, feature = "announce"))]
    pub fn stop_target(&self) -> Option<StopToken> {
        self.with_stop_target(|token| token)
    }

    pub fn unannounced(&self) -> bool {
        self.muting.load(Ordering::SeqCst) == 0
    }

    pub fn stop_word(&self, token: StopToken, spoken: Instant, fresh: &dyn Fn() -> bool) -> bool {
        let still = || fresh() && self.unannounced();
        let mut inner = self.lock();
        if self.permitted(&inner) != Some(token) {
            return false;
        }
        match token.target {
            Target::Ringing => self
                .timers
                .get()
                .is_some_and(|timers| timers.dismiss_before(Dismissal::StopWord, spoken, &still)),
            Target::Speech(job) => self.stop_speech(&mut inner, job, &still),
            Target::Media(session) => self.pause_media(session, &still),
        }
    }

    #[cfg_attr(not(all(test, feature = "announce")), allow(dead_code))]
    pub fn dismiss_tap(&self, impact: Instant) -> bool {
        let inner = self.lock();
        let recent = Instant::now()
            .checked_duration_since(impact)
            .is_some_and(|age| age <= TAP_AGE);
        self.unmuted(&inner)
            && recent
            && self.timers.get().is_some_and(|timers| {
                timers.dismiss_before(Dismissal::TopTap, impact, &|| self.unannounced())
            })
    }

    fn unmuted(&self, inner: &Inner) -> bool {
        self.unannounced() && inner.mute() == Mute::Off
    }

    fn permitted(&self, inner: &Inner) -> Option<StopToken> {
        if !self.unmuted(inner) {
            return None;
        }
        let allowed = inner.ring_ready()
            && self.closing().is_none()
            && self.healthy()
            && !inner.reserved()
            && inner.source.is_none();
        let target = allowed.then(|| self.target()).flatten()?;
        self.unmuted(inner).then_some(StopToken {
            epoch: inner.epoch,
            target,
        })
    }

    fn target(&self) -> Option<Target> {
        let rings = self
            .timers
            .get()
            .is_some_and(|timers| matches!(timers.light(Instant::now()), Light::Ringing(_)));
        if rings {
            return Some(Target::Ringing);
        }
        self.sounding()
    }

    #[cfg(feature = "announce")]
    fn sounding(&self) -> Option<Target> {
        use crate::speech::Sounding;
        self.speaker
            .get()?
            .sounding()
            .map(|sounding| match sounding {
                Sounding::Speech(job) => Target::Speech(job),
                Sounding::Media(session) => Target::Media(session),
            })
    }

    #[cfg(not(feature = "announce"))]
    fn sounding(&self) -> Option<Target> {
        None
    }

    #[cfg(feature = "announce")]
    fn stop_speech(&self, inner: &mut Inner, job: u64, still: &dyn Fn() -> bool) -> bool {
        let Some(speaker) = self.speaker.get() else {
            return false;
        };
        if !speaker.hush_speech(job, still) {
            return false;
        }
        let answers = inner
            .speech
            .as_ref()
            .is_some_and(|speech| speech.id == job && !speech.announcement);
        if answers {
            self.cut(inner, "stopped");
            inner.wake();
        }
        true
    }

    #[cfg(not(feature = "announce"))]
    fn stop_speech(&self, _: &mut Inner, _: u64, _: &dyn Fn() -> bool) -> bool {
        false
    }

    #[cfg(feature = "announce")]
    fn pause_media(&self, session: u64, still: &dyn Fn() -> bool) -> bool {
        self.speaker
            .get()
            .is_some_and(|speaker| speaker.pause_session(session, still))
    }

    #[cfg(not(feature = "announce"))]
    fn pause_media(&self, _: u64, _: &dyn Fn() -> bool) -> bool {
        false
    }
}

#[cfg(all(test, feature = "announce"))]
pub(crate) mod tests {
    use super::*;
    use crate::{
        output::Order,
        proto::Message,
        speech::{Completion, Sounding, Speaker},
        timers::{Event, Kind, Timers, tests::service},
        voice::{Link, Refused, SUBSCRIBE_REQUEST},
    };
    use std::{mem, sync::Mutex, sync::atomic::AtomicBool, sync::atomic::AtomicUsize, thread};

    #[derive(Default)]
    pub struct Fake {
        sounding: Mutex<Option<Sounding>>,
        broken: AtomicBool,
        calls: Mutex<Vec<String>>,
        pub look: Mutex<()>,
        pub looks: AtomicUsize,
        commit: Mutex<()>,
        commits: AtomicUsize,
    }

    impl Fake {
        pub fn sound(&self, sounding: Option<Sounding>) {
            *self.sounding.lock().unwrap() = sounding;
        }

        pub fn calls(&self) -> Vec<String> {
            mem::take(&mut self.calls.lock().unwrap())
        }

        fn end(&self, wanted: Sounding, call: String, still: &dyn Fn() -> bool) -> bool {
            self.commits.fetch_add(1, Ordering::SeqCst);
            let _commit = self.commit.lock().unwrap();
            let mut sounding = self.sounding.lock().unwrap();
            if *sounding != Some(wanted) || !still() {
                return false;
            }
            *sounding = None;
            self.calls.lock().unwrap().push(call);
            true
        }
    }

    impl Speaker for Fake {
        fn sounding(&self) -> Option<Sounding> {
            self.looks.fetch_add(1, Ordering::SeqCst);
            let _look = self.look.lock().unwrap();
            *self.sounding.lock().unwrap()
        }

        fn hush_speech(&self, job: u64, still: &dyn Fn() -> bool) -> bool {
            self.end(Sounding::Speech(job), format!("speech {job}"), still)
        }

        fn pause_session(&self, session: u64, still: &dyn Fn() -> bool) -> bool {
            self.end(Sounding::Media(session), format!("media {session}"), still)
        }

        fn speak(&self, _: &[&str], _: Order, _: Completion) -> Result<u64, String> {
            Err("not used".into())
        }

        fn hush(&self, _: u64) {}

        fn interrupt(&self) {}

        fn generation(&self) -> u64 {
            0
        }

        fn playing(&self) -> bool {
            false
        }

        fn quiet(&self) -> bool {
            true
        }

        fn healthy(&self) -> bool {
            !self.broken.load(Ordering::SeqCst)
        }
    }

    impl Voice {
        pub(crate) fn announce_mute(&self) {
            self.muting.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub struct Rig {
        pub voice: Arc<Voice>,
        pub speaker: Arc<Fake>,
        timers: Arc<Timers>,
    }

    impl Rig {
        pub fn new() -> Self {
            let voice = Arc::new(Voice::synthetic());
            let speaker = Arc::new(Fake::default());
            assert!(voice.set_speaker(Arc::clone(&speaker) as Arc<dyn Speaker>));
            let (timers, _) = service(Duration::from_secs(600));
            assert!(voice.set_timers(Arc::clone(&timers)));
            voice.set_mute(Mute::Off);
            Self {
                voice,
                speaker,
                timers,
            }
        }

        pub fn ring(&self, id: &str) {
            self.timers.receive(Event {
                kind: Kind::Finished,
                id: id.into(),
                name: String::new(),
                total: 1,
                left: 0,
                active: false,
            });
        }

        pub fn rings(&self) -> bool {
            matches!(self.timers.light(Instant::now()), Light::Ringing(_))
        }

        fn token(&self) -> Option<StopToken> {
            self.voice.stop_target()
        }

        fn target(&self) -> Option<Target> {
            self.token().map(|token| token.target)
        }
    }

    fn subscribed(voice: &Voice) -> Link<'_> {
        let link = voice.attach().unwrap();
        let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
        link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
        link
    }

    fn pause() {
        thread::sleep(Duration::from_millis(5));
    }

    #[test]
    fn the_word_is_permitted_only_with_every_condition() {
        const TARGETS: [Option<Sounding>; 3] =
            [None, Some(Sounding::Speech(3)), Some(Sounding::Media(4))];
        for mute in [Mute::Off, Mute::On, Mute::Unknown] {
            for sounding in TARGETS {
                for ringing in [false, true] {
                    for healthy in [false, true] {
                        for announced in [0, 1] {
                            for client in [false, true] {
                                let rig = Rig::new();
                                let link = client.then(|| subscribed(&rig.voice));
                                rig.speaker.sound(sounding);
                                rig.speaker.broken.store(!healthy, Ordering::SeqCst);
                                if ringing {
                                    rig.ring("a");
                                }
                                rig.voice.set_mute(mute);
                                rig.voice.muting.fetch_add(announced, Ordering::SeqCst);
                                let target = match sounding {
                                    _ if ringing => Some(Target::Ringing),
                                    Some(Sounding::Speech(job)) => Some(Target::Speech(job)),
                                    Some(Sounding::Media(id)) => Some(Target::Media(id)),
                                    None => None,
                                };
                                let allowed = mute == Mute::Off && healthy && announced == 0;
                                assert_eq!(
                                    rig.target(),
                                    target.filter(|_| allowed),
                                    "{mute:?} {sounding:?} {ringing} {healthy} {announced} {client}"
                                );
                                drop(link);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_closing_agent_or_an_open_input_permits_nothing() {
        let rig = Rig::new();
        rig.speaker.sound(Some(Sounding::Media(1)));
        let link = subscribed(&rig.voice);
        assert_eq!(rig.target(), Some(Target::Media(1)));
        rig.voice.start(1).unwrap();
        assert_eq!(rig.target(), None);
        rig.voice.stop();
        drop(link);
        assert_eq!(rig.target(), Some(Target::Media(1)));
        rig.voice.close();
        assert_eq!(rig.target(), None);
    }

    #[test]
    fn the_word_ends_what_the_token_names() {
        let rig = Rig::new();
        for (sounding, call) in [
            (Sounding::Speech(3), "speech 3"),
            (Sounding::Media(4), "media 4"),
        ] {
            rig.speaker.sound(Some(sounding));
            let token = rig.token().unwrap();
            assert!(rig.voice.stop_word(token, Instant::now(), &|| true));
            assert_eq!(rig.speaker.calls(), [call]);
            assert!(!rig.voice.stop_word(token, Instant::now(), &|| true));
        }
        rig.ring("a");
        pause();
        let token = rig.token().unwrap();
        assert!(rig.voice.stop_word(token, Instant::now(), &|| true));
        assert!(!rig.rings());
    }

    #[test]
    fn a_token_is_outdated_by_a_mute_a_new_job_or_session_and_a_ring() {
        let rig = Rig::new();
        type Change = fn(&Rig);
        let changes: [(Sounding, Change); 5] = [
            (Sounding::Media(1), |rig| {
                rig.voice.set_mute(Mute::On);
                rig.voice.set_mute(Mute::Off);
            }),
            (Sounding::Media(1), |rig| {
                rig.speaker.sound(Some(Sounding::Media(2)));
            }),
            (Sounding::Speech(1), |rig| {
                rig.speaker.sound(Some(Sounding::Speech(2)));
            }),
            (Sounding::Speech(1), |rig| rig.speaker.sound(None)),
            (Sounding::Media(1), |rig| rig.ring("a")),
        ];
        for (index, (sounding, change)) in changes.into_iter().enumerate() {
            rig.speaker.sound(Some(sounding));
            let token = rig.token().unwrap();
            change(&rig);
            assert!(
                !rig.voice.stop_word(token, Instant::now(), &|| true),
                "{index}"
            );
            assert!(rig.speaker.calls().is_empty(), "{index}");
        }
        assert!(rig.rings());
    }

    #[test]
    fn a_timer_that_starts_to_ring_after_the_word_keeps_ringing() {
        let rig = Rig::new();
        rig.ring("a");
        pause();
        let spoken = Instant::now();
        pause();
        rig.ring("b");
        let token = rig.token().unwrap();
        assert!(rig.voice.stop_word(token, spoken, &|| true));
        assert!(rig.rings());
        assert!(!rig.voice.stop_word(token, spoken, &|| true));
    }

    #[test]
    fn a_mute_announced_during_a_step_beats_the_action() {
        let rig = Rig::new();
        rig.speaker.sound(Some(Sounding::Media(1)));
        let mut waiting = None;
        let token = rig
            .voice
            .with_stop_target(|token| {
                let voice = Arc::clone(&rig.voice);
                waiting = Some(thread::spawn(move || voice.set_mute(Mute::On)));
                while rig.voice.muting.load(Ordering::SeqCst) == 0 {
                    thread::yield_now();
                }
                token
            })
            .unwrap();
        assert!(!rig.voice.stop_word(token, Instant::now(), &|| true));
        waiting.unwrap().join().unwrap();
        assert!(rig.speaker.calls().is_empty());
        assert_eq!(rig.voice.muting.load(Ordering::SeqCst), 0);
    }

    fn waits_for(what: impl Fn() -> bool) {
        let started = Instant::now();
        while !what() {
            assert!(started.elapsed() < Duration::from_secs(5));
            thread::yield_now();
        }
    }

    #[test]
    fn a_mute_announced_while_the_target_is_looked_up_permits_nothing() {
        let rig = Rig::new();
        rig.speaker.sound(Some(Sounding::Media(1)));
        thread::scope(|scope| {
            let held = rig.speaker.look.lock().unwrap();
            let step = scope.spawn(|| rig.voice.with_stop_target(|token| token));
            waits_for(|| rig.speaker.looks.load(Ordering::SeqCst) > 0);
            scope.spawn(|| rig.voice.set_mute(Mute::On));
            waits_for(|| !rig.voice.unannounced());
            drop(held);
            assert_eq!(step.join().unwrap(), None);
        });
    }

    #[test]
    fn no_mute_completes_between_the_token_and_the_end_of_the_permission() {
        let rig = Rig::new();
        let _link = subscribed(&rig.voice);
        let epoch = rig.voice.listening().unwrap();
        assert!(rig.voice.listening_while(epoch, &|| true));
        assert!(!rig.voice.listening_while(epoch, &|| false));
        thread::scope(|scope| {
            let muting = || {
                let mute = scope.spawn(|| rig.voice.set_mute(Mute::On));
                let started = Instant::now();
                while !mute.is_finished() && started.elapsed() < Duration::from_millis(200) {
                    thread::yield_now();
                }
                assert!(!mute.is_finished());
                true
            };
            assert!(!rig.voice.listening_while(epoch, &muting));
        });
        assert_eq!(rig.voice.listening(), None);
    }

    #[test]
    fn a_mute_announced_while_the_owner_waits_beats_the_action() {
        for sounding in [Sounding::Speech(1), Sounding::Media(1)] {
            let rig = Rig::new();
            rig.speaker.sound(Some(sounding));
            let token = rig.token().unwrap();
            thread::scope(|scope| {
                let held = rig.speaker.commit.lock().unwrap();
                let action = scope.spawn(|| rig.voice.stop_word(token, Instant::now(), &|| true));
                waits_for(|| rig.speaker.commits.load(Ordering::SeqCst) > 0);
                scope.spawn(|| rig.voice.set_mute(Mute::On));
                waits_for(|| !rig.voice.unannounced());
                drop(held);
                assert!(!action.join().unwrap());
            });
            assert!(rig.speaker.calls().is_empty());
        }
    }

    #[test]
    fn freshness_lost_or_a_mute_at_the_commitment_point_dismisses_nothing() {
        let rig = Rig::new();
        rig.ring("a");
        pause();
        let token = rig.token().unwrap();
        assert!(!rig.voice.stop_word(token, Instant::now(), &|| false));
        let muting = || {
            rig.voice.muting.fetch_add(1, Ordering::SeqCst);
            true
        };
        assert!(!rig.voice.stop_word(token, Instant::now(), &muting));
        rig.voice.muting.fetch_sub(1, Ordering::SeqCst);
        assert!(rig.rings());
        assert!(rig.voice.stop_word(token, Instant::now(), &|| true));
    }

    #[test]
    fn a_wake_word_dismisses_and_starts_nothing_stale_or_under_an_announced_mute() {
        const PHRASE: &str = "Okay Nabu";
        for ringing in [true, false] {
            let rig = Rig::new();
            let _link = subscribed(&rig.voice);
            if ringing {
                rig.ring("a");
            }
            let heard = rig.voice.listening().unwrap();
            let muting = || {
                rig.voice.muting.fetch_add(1, Ordering::SeqCst);
                true
            };
            let wake = |fresh: &dyn Fn() -> bool| rig.voice.wake_while(heard, PHRASE, fresh);
            assert_eq!(wake(&|| false), Err(Refused::Outdated));
            assert_eq!(wake(&muting), Err(Refused::Outdated));
            rig.voice.muting.store(0, Ordering::SeqCst);
            assert_eq!(rig.rings(), ringing);
            assert_eq!(rig.voice.status().run, 0);
            let expected = if ringing {
                Err(Refused::Dismissed)
            } else {
                Ok(())
            };
            assert_eq!(wake(&|| true), expected);
            assert!(!rig.rings());
        }
    }

    #[cfg(feature = "simulated-peripherals")]
    #[test]
    fn a_ring_light_that_is_not_ready_permits_nothing() {
        let rig = Rig::new();
        rig.ring("a");
        let token = rig.token().unwrap();
        rig.voice.set_ring(false);
        assert!(rig.token().is_none());
        assert!(!rig.voice.stop_word(token, Instant::now(), &|| true));
        assert!(rig.rings());
        rig.voice.set_ring(true);
        assert!(rig.token().is_some());
    }

    #[test]
    fn a_tap_dismisses_only_fresh_and_unmuted_and_only_what_already_rang() {
        let rig = Rig::new();
        let before = Instant::now();
        pause();
        rig.ring("a");
        pause();
        assert!(!rig.voice.dismiss_tap(before));
        let now = Instant::now();
        assert!(
            !rig.voice
                .dismiss_tap(now - TAP_AGE - Duration::from_millis(1))
        );
        for mute in [Mute::On, Mute::Unknown] {
            rig.voice.set_mute(mute);
            assert!(!rig.voice.dismiss_tap(Instant::now()));
        }
        rig.voice.set_mute(Mute::Off);
        assert!(
            !rig.voice
                .dismiss_tap(Instant::now() + Duration::from_secs(1))
        );
        assert!(rig.rings());
        assert!(rig.voice.dismiss_tap(Instant::now()));
        assert!(!rig.rings());
    }

    #[test]
    fn no_sequence_of_events_acts_without_a_permission_at_that_time() {
        let rig = Rig::new();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut held = None;
        let (mut mute, mut announced, mut acted) = (Mute::Off, false, 0);
        for round in 0..40_000u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            match seed % 8 {
                0 => {
                    mute =
                        [Mute::Off, Mute::On, Mute::Unknown, Mute::Off][(seed >> 8) as usize % 4];
                    rig.voice.set_mute(mute);
                }
                1 => rig.speaker.sound(Some(Sounding::Speech(round % 3))),
                2 => rig.speaker.sound(Some(Sounding::Media(round % 3))),
                3 => rig.speaker.sound(None),
                4 if announced => {
                    rig.voice.muting.fetch_sub(1, Ordering::SeqCst);
                    announced = false;
                }
                4 => {
                    rig.voice.muting.fetch_add(1, Ordering::SeqCst);
                    announced = true;
                }
                5 => held = rig.token(),
                _ => {
                    let Some(token) = held else { continue };
                    let permitted = rig.token() == Some(token);
                    let did = rig.voice.stop_word(token, Instant::now(), &|| true);
                    assert_eq!(did, permitted, "{round}");
                    assert!(!did || (mute == Mute::Off && !announced), "{round}");
                    acted += u32::from(did);
                }
            }
        }
        assert!(acted > 50, "{acted}");
    }
}
