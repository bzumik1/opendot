use super::mixer::{Alsa, Routes};
use super::{OpenError, PERIOD, Stream, identity};
use crate::{
    Clock, FRAME_BYTES, MAX_LATENCY_MS, Reason, State, Tap, capture::Fault, input::Core,
    period::decoded, tap::Shared,
};
pub use micprobe::frame::Sku;
use micprobe::{
    evdev::{Syscalls, linux::Kernel},
    frame::Layout,
    hardware::HardwareSwitch,
    mute::{Closed, MuteReading, Policy},
    mute_sensor::{Polarity, Status},
    split::Pipeline,
    timeline::TimedReading,
};
use std::{io, mem::take, path::Path, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteProfile {
    WithReferences(Sku),
    TiCaptureOnly,
}

impl RouteProfile {
    fn sku(self) -> Sku {
        match self {
            Self::WithReferences(sku) => sku,
            Self::TiCaptureOnly => Sku::Tlv320adc5140,
        }
    }

    pub(super) fn layout(self) -> Layout {
        match self {
            Self::WithReferences(sku) => Layout::ul9(sku),
            Self::TiCaptureOnly => {
                let mut layout = Layout::ul9(Sku::Tlv320adc5140);
                layout.routes.truncate(4);
                layout.roles[4..].fill(micprobe::frame::Role::Unrouted);
                layout
            }
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Switch(io::Error),
    Configuration,
    Audio(OpenError),
}

pub struct Ul9 {
    pump: Pump,
    routes: Option<Routes<Alsa>>,
    switch: HardwareSwitch,
    demand: bool,
}

impl Ul9 {
    pub fn open(
        input: &Path,
        cpld: &Path,
        sku: Sku,
        microphone: usize,
    ) -> Result<(Self, Tap), Error> {
        Self::open_with_profile(input, cpld, RouteProfile::WithReferences(sku), microphone)
    }

    pub fn open_with_profile(
        input: &Path,
        cpld: &Path,
        profile: RouteProfile,
        microphone: usize,
    ) -> Result<(Self, Tap), Error> {
        Self::prepare(input, cpld, profile, microphone, false, false)
    }

    pub fn open_routed(input: &Path, cpld: &Path, microphone: usize) -> Result<(Self, Tap), Error> {
        Self::prepare(
            input,
            cpld,
            RouteProfile::TiCaptureOnly,
            microphone,
            false,
            true,
        )
    }

    pub fn on_demand(
        input: &Path,
        cpld: &Path,
        profile: RouteProfile,
        microphone: usize,
    ) -> Result<(Self, Tap), Error> {
        if profile != RouteProfile::TiCaptureOnly {
            return Err(Error::Configuration);
        }
        Self::prepare(input, cpld, profile, microphone, true, false)
    }

    fn prepare(
        input: &Path,
        cpld: &Path,
        profile: RouteProfile,
        microphone: usize,
        demand: bool,
        routed: bool,
    ) -> Result<(Self, Tap), Error> {
        Self::prepare_behind(profile, microphone, demand, routed, |sku| {
            HardwareSwitch::prepare(input, cpld, sku)
        })
    }

    pub(super) fn prepare_behind(
        profile: RouteProfile,
        microphone: usize,
        demand: bool,
        routed: bool,
        gate: impl FnOnce(Sku) -> io::Result<(HardwareSwitch, Policy, MuteReading)>,
    ) -> Result<(Self, Tap), Error> {
        let layout = profile.layout();
        if microphone >= layout.mics().len() {
            return Err(Error::Configuration);
        }
        let (switch, policy, level) = gate(profile.sku()).map_err(Error::Switch)?;
        if !matches!(policy.profile.latency_ms(), Some(1..=MAX_LATENCY_MS)) {
            return Err(Error::Configuration);
        }
        let clock: Clock = Arc::new(|| Kernel.monotonic_ns().unwrap_or(0));
        let (core, tap) =
            Core::new(layout, microphone, policy, clock).ok_or(Error::Configuration)?;
        let routes = if routed {
            let mixer = Alsa::open(&identity::UL9).map_err(Error::Audio)?;
            Some(Routes::acquire(mixer).map_err(Error::Audio)?)
        } else {
            None
        };
        Ok((
            Self {
                pump: if demand {
                    Pump::waiting(core, profile)
                } else {
                    Pump::start(core, profile, level)?
                },
                routes,
                demand,
                switch,
            },
            tap,
        ))
    }

    pub fn mute_polarity(&self) -> Polarity {
        self.switch.polarity()
    }

    pub fn checked_idle(&mut self) -> Result<MuteReading, Fault> {
        if !self.demand {
            return Err(Fault::State);
        }
        let reading = self
            .switch
            .diagnostic()
            .map_err(|_| Fault::State)?
            .checked
            .reading();
        self.pump.idle(reading, self.switch.failed())
    }

    pub fn request(&mut self, mut current: impl FnMut() -> bool) -> Result<bool, Fault> {
        if self.checked_idle()? != MuteReading::Unmuted || !current() {
            return Ok(false);
        }
        self.pump.request(|| {
            self.switch
                .diagnostic()
                .is_ok_and(|s| s.checked.reading().reading == MuteReading::Unmuted)
                && !self.switch.failed()
                && current()
        })?;
        Ok(true)
    }

    pub fn park(&mut self) -> Result<(), Fault> {
        self.pump.park()
    }

    pub fn suspended(&self) -> bool {
        self.pump.resume.is_some()
    }

    pub fn period(&mut self) -> Result<State, Fault> {
        self.period_with(|_, _| {})
    }

    pub fn period_with(&mut self, released: impl FnOnce(&[f32], u64)) -> Result<State, Fault> {
        if self.suspended() {
            if self.demand {
                return Err(Fault::State);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            let reading = self
                .switch
                .diagnostic()
                .map_err(|_| Fault::State)?
                .checked
                .reading();
            return self.pump.resume_with(reading, self.switch.failed());
        }
        self.pump.period_with(released, |pipeline, clock, shared| {
            let start = clock();
            if start == 0 {
                return Err(Reason::Clock);
            }
            self.switch
                .poll_into(pipeline, || shared.close())
                .map_err(|_| Reason::Clock)?;
            if self.switch.failed() {
                return Err(Reason::Gate(Closed::Fault));
            }
            Ok((Status::Ok, Some(start)))
        })
    }

    pub fn close(mut self) -> Result<(), Fault> {
        self.pump.core.doubt(Reason::Gate(Closed::Fault));
        let stopped = self.pump.stop();
        let restored = self
            .routes
            .take()
            .map_or(Ok(()), |mut routes| routes.restore());
        stopped.and(restored)
    }
}

struct Scratch(Vec<u8>);

impl Scratch {
    fn wipe(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&self.0);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.wipe();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Resume {
    Waiting,
    Confirming,
    Parked(u64),
}

struct Pump {
    profile: RouteProfile,
    core: Core,
    stream: Option<Stream>,
    scratch: Scratch,
    resume: Option<Resume>,
}

impl Pump {
    fn open_stream(profile: RouteProfile) -> Result<Stream, OpenError> {
        Self::guarded_stream(profile, || true)
    }

    fn guarded_stream(
        profile: RouteProfile,
        current: impl FnMut() -> bool,
    ) -> Result<Stream, OpenError> {
        Stream::start_guarded(
            &identity::UL9,
            |ctl| unsafe { super::routes::verify(ctl, profile) },
            current,
        )
    }

    fn start(core: Core, profile: RouteProfile, level: MuteReading) -> Result<Self, Error> {
        let mut pump = Self::waiting(core, profile);
        match level {
            MuteReading::Muted => {}
            MuteReading::Unmuted => {
                pump.stream = Some(Self::open_stream(profile).map_err(Error::Audio)?);
                pump.resume = None;
            }
            MuteReading::Unknown => return Err(Error::Configuration),
        }
        Ok(pump)
    }

    fn waiting(core: Core, profile: RouteProfile) -> Self {
        Self {
            core,
            profile,
            stream: None,
            resume: Some(Resume::Waiting),
            scratch: Scratch(vec![0; PERIOD * FRAME_BYTES]),
        }
    }

    fn idle(&mut self, reading: TimedReading, failed: bool) -> Result<MuteReading, Fault> {
        if failed || self.stream.is_some() || self.resume.is_none() {
            return Err(Fault::State);
        }
        if let Some(Resume::Parked(since)) = self.resume {
            if reading.taken_ns <= since || reading.reading != MuteReading::Muted {
                return Ok(MuteReading::Unknown);
            }
            self.resume = Some(Resume::Waiting);
        }
        Ok(reading.reading)
    }

    fn request(&mut self, current: impl FnMut() -> bool) -> Result<(), Fault> {
        if self.resume != Some(Resume::Waiting) || self.stream.is_some() {
            return Err(Fault::State);
        }
        self.resume = None;
        self.stream = Some(Self::guarded_stream(self.profile, current).map_err(|_| Fault::State)?);
        Ok(())
    }

    fn park(&mut self) -> Result<(), Fault> {
        self.core.doubt(Reason::Gate(Closed::Fault));
        self.scratch.wipe();
        if self.stream.is_some() {
            self.stop()?;
            self.resume = Some(Resume::Waiting);
        }
        Ok(())
    }

    fn resume_with(&mut self, reading: TimedReading, failed: bool) -> Result<State, Fault> {
        let level = match self.resume {
            Some(Resume::Parked(since_ns)) if reading.taken_ns <= since_ns => MuteReading::Unknown,
            _ => reading.reading,
        };
        self.resume_after(level, failed)
    }

    fn resume_after(&mut self, level: MuteReading, failed: bool) -> Result<State, Fault> {
        let previous = self.resume.take().ok_or(Fault::State)?;
        if failed {
            return Err(Fault::State);
        }
        let reason = match level {
            MuteReading::Muted if matches!(previous, Resume::Parked(_)) => {
                self.resume = Some(Resume::Waiting);
                Closed::Muted
            }
            _ if matches!(previous, Resume::Parked(_)) => {
                self.resume = Some(previous);
                Closed::SuspectCut
            }
            MuteReading::Unmuted if previous == Resume::Confirming => {
                self.stream = Some(Self::open_stream(self.profile).map_err(|_| Fault::State)?);
                Closed::Settling
            }
            MuteReading::Unmuted => {
                self.resume = Some(Resume::Confirming);
                Closed::HardwareUnconfirmed
            }
            MuteReading::Muted | MuteReading::Unknown => {
                self.resume = Some(Resume::Waiting);
                if level == MuteReading::Muted {
                    Closed::Muted
                } else {
                    Closed::HardwareUnconfirmed
                }
            }
        };
        Ok(State::Closed(Reason::Gate(reason)))
    }

    fn stop(&mut self) -> Result<(), Fault> {
        self.stream.take().map_or(Ok(()), Stream::close)
    }

    fn period_with(
        &mut self,
        released: impl FnOnce(&[f32], u64),
        observe: impl FnOnce(&mut Pipeline, &Clock, &Shared) -> Result<(Status, Option<u64>), Reason>,
    ) -> Result<State, Fault> {
        let stream = self.stream.as_mut().ok_or(Fault::State)?;
        let timing = match stream.reader.period_guarded(&mut self.scratch.0, |error| {
            self.core.doubt(Reason::Gate(if error == Fault::Xrun {
                Closed::Xrun
            } else {
                Closed::Fault
            }));
        }) {
            Ok(timing) => timing,
            Err(error) => {
                self.scratch.wipe();
                let _ = self.stop();
                return Err(error);
            }
        };
        let mut channels = take(&mut self.core.channels);
        let state = decoded(&mut channels, &self.scratch.0, |block| {
            let end = timing.end.mono_ns.saturating_sub(timing.end.uncertainty_ns);
            self.core
                .process(block, timing.end, |samples| released(samples, end), observe)
        });
        self.core.channels = channels;
        self.scratch.wipe();
        if !matches!(
            state,
            State::Open
                | State::Rearming
                | State::Closed(Reason::Gate(Closed::Settling | Closed::RateUnqualified))
        ) {
            if let State::Closed(
                reason
                @ Reason::Gate(Closed::Muted | Closed::HardwareUnconfirmed | Closed::Unknown),
            ) = state
            {
                self.core.doubt(reason);
                self.stop()?;
                self.resume = Some(Resume::Waiting);
            } else if state == State::Closed(Reason::Gate(Closed::SuspectCut)) {
                self.core.doubt(Reason::Gate(Closed::SuspectCut));
                self.stop()?;
                self.resume = Some(Resume::Parked(
                    timing.end.mono_ns.saturating_add(timing.end.uncertainty_ns),
                ));
            } else {
                self.stop()?;
            }
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Cut, with_cut_ul9};
    use super::*;
    use crate::Session;
    use crate::{Policy, Read};
    use micprobe::frame::UL9_CHANNELS;
    use micprobe::{frame::UL9_RATE, mute::MuteReading, timeline::TimedReading};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn a_routed_open_fails_at_the_switch_before_any_audio_control() {
        let missing = Path::new("/nonexistent/opendot-test");
        assert!(matches!(
            Ul9::open_routed(missing, missing, 0),
            Err(Error::Switch(_))
        ));
    }

    #[test]
    fn ti_capture_keeps_six_slots_without_reference_audio() {
        let layout = RouteProfile::TiCaptureOnly.layout();
        assert_eq!(layout.channels(), 6);
        assert_eq!(layout.mics(), [0, 1, 2]);
        assert_eq!(layout.unwired(), [3]);
        assert_eq!(layout.converter_slots(), [0, 1, 2, 3]);
        assert!(layout.refs().is_empty());
        assert_eq!(
            layout.routes,
            [
                ("O26 I42 Switch", 1),
                ("O27 I43 Switch", 1),
                ("O28 I44 Switch", 1),
                ("O29 I45 Switch", 1),
            ]
        );
    }

    #[test]
    fn ti_capture_refuses_changed_routes_on_reopen() {
        use MuteReading::Unmuted;
        super::super::tests::with_changed_routes(|| {
            let profile = RouteProfile::TiCaptureOnly;
            let (core, tap) = Core::new(
                profile.layout(),
                0,
                Policy::synthetic(UL9_RATE),
                Arc::new(|| 1_000_000_000),
            )
            .unwrap();
            let mut pump = Pump::start(core, profile, Unmuted).unwrap();
            pump.stop().unwrap();
            pump.resume = Some(Resume::Waiting);
            pump.resume_after(Unmuted, false).unwrap();
            assert_eq!(pump.resume_after(Unmuted, false), Err(Fault::State));
            assert!(pump.stream.is_none());
            assert!(tap.start(160).is_none());
        });
    }

    #[test]
    fn muted_start_does_not_touch_alsa_until_confirmed_unmute() {
        use MuteReading::{Muted, Unknown, Unmuted};
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            super::super::tests::with_idle_ul9(sku, |idle| {
                let setup = || {
                    Core::new(
                        Layout::ul9(sku),
                        0,
                        Policy::synthetic(UL9_RATE),
                        Arc::new(|| 1_000_000_000),
                    )
                    .unwrap()
                };
                assert!(matches!(
                    Pump::start(setup().0, RouteProfile::WithReferences(sku), Unknown),
                    Err(Error::Configuration)
                ));
                let (core, tap) = setup();
                let mut pump = Pump::start(core, RouteProfile::WithReferences(sku), Muted).unwrap();
                idle();
                for level in [Muted, Unmuted, Unknown, Unmuted, Muted, Unmuted] {
                    pump.resume_after(level, false).unwrap();
                    assert!(pump.resume.is_some());
                    assert!(tap.start(160).is_none());
                    idle();
                }
                assert_eq!(
                    pump.resume_after(Unmuted, false),
                    Ok(State::Closed(Reason::Gate(Closed::Settling)))
                );
                assert!(pump.resume.is_none());
                assert!(tap.start(160).is_none());
                pump.stop().unwrap();
            });
        }
    }

    #[test]
    fn resume_requires_stable_unmute_and_fresh_audio() {
        use MuteReading::{Muted, Unknown, Unmuted};
        for profile in super::super::tests::PROFILES {
            for failed in [false, true] {
                super::super::tests::with_ul9(profile, false, !failed, || {
                    let ns = Arc::new(AtomicU64::new(1_000_000_000));
                    let clock: Clock = Arc::new({
                        let ns = ns.clone();
                        move || ns.load(Ordering::SeqCst)
                    });
                    let (core, tap) =
                        Core::new(profile.layout(), 1, Policy::synthetic(UL9_RATE), clock).unwrap();
                    let mut pump = Pump::start(core, profile, MuteReading::Unmuted).unwrap();
                    let block = |pump: &mut Pump, reading, allow: bool| {
                        ns.fetch_add(20_000_000, Ordering::SeqCst);
                        pump.period_with(
                            |_, _| assert!(allow),
                            |pipeline, clock, _| {
                                let taken_ns = clock();
                                pipeline.observe(TimedReading { reading, taken_ns });
                                Ok((Status::Ok, Some(taken_ns)))
                            },
                        )
                        .unwrap()
                    };
                    let session = |pump: &mut Pump| {
                        for i in 0..30 {
                            block(pump, Unmuted, i >= 5);
                        }
                        let session = tap.start(16000).unwrap();
                        for _ in 0..30 {
                            assert_eq!(block(pump, Unmuted, true), State::Open);
                        }
                        session
                    };
                    let mut old = session(&mut pump);
                    let mut data = [0; 160];
                    assert_eq!(old.read(&mut data), Read::Samples);
                    assert!(data.iter().all(|v| *v > 0));
                    assert_eq!(
                        block(&mut pump, Muted, false),
                        State::Closed(Reason::Gate(Closed::Muted))
                    );
                    for level in [Muted, Muted, Unmuted, Unknown, Unmuted, Muted, Unmuted] {
                        pump.resume_after(level, false).unwrap();
                        assert!(pump.stream.is_none());
                        assert!(tap.start(160).is_none());
                    }
                    assert_eq!(old.read(&mut data), Read::Lost);
                    let result = pump.resume_after(Unmuted, failed);
                    if failed {
                        assert_eq!(result, Err(Fault::State));
                        assert_eq!(pump.resume_after(Unmuted, false), Err(Fault::State));
                        return;
                    }
                    assert_eq!(result, Ok(State::Closed(Reason::Gate(Closed::Settling))));
                    ns.store(3_000_000_000, Ordering::SeqCst);
                    let mut fresh = session(&mut pump);
                    assert_eq!(old.read(&mut data), Read::Lost);
                    assert_eq!(fresh.read(&mut data), Read::Samples);
                    assert!(data.iter().all(|v| *v < 0));
                    pump.stop().unwrap();
                });
            }
        }
    }

    #[test]
    fn faults_discard_audio_and_end_capture_for_all_profiles() {
        for profile in super::super::tests::PROFILES {
            for reason in [Closed::Xrun, Closed::Muted, Closed::Unknown, Closed::Fault] {
                super::super::tests::with_ul9(profile, reason == Closed::Xrun, false, || {
                    let ns = Arc::new(AtomicU64::new(1_000_000_000));
                    let clock: Clock = Arc::new({
                        let ns = ns.clone();
                        move || ns.load(Ordering::SeqCst)
                    });
                    let (core, tap) =
                        Core::new(profile.layout(), 1, Policy::synthetic(UL9_RATE), clock).unwrap();
                    let mut pump = Pump::start(core, profile, MuteReading::Unmuted).unwrap();
                    let advance = || {
                        ns.fetch_add(20_000_000, Ordering::SeqCst);
                    };
                    let clean = |pipeline: &mut Pipeline, clock: &Clock, _: &Shared| {
                        let taken_ns = clock();
                        pipeline.observe(TimedReading {
                            reading: MuteReading::Unmuted,
                            taken_ns,
                        });
                        Ok((Status::Ok, Some(taken_ns)))
                    };
                    for _ in 0..30 {
                        advance();
                        pump.period_with(|_, _| {}, clean).unwrap();
                    }
                    let mut session = tap.start(16000).unwrap();
                    let mut heard = false;
                    for _ in 0..30 {
                        advance();
                        let mut delivered = false;
                        let result = pump.period_with(
                            |samples, end_ns| {
                                assert_eq!(end_ns, ns.load(Ordering::SeqCst));
                                assert_eq!(samples.len(), PERIOD / 6);
                                delivered = true;
                                heard |= samples.iter().any(|v| *v != 0.0);
                            },
                            clean,
                        );
                        assert_eq!(result, Ok(State::Open));
                        assert!(delivered);
                        assert!(pump.scratch.0.iter().all(|v| *v == 0));
                    }
                    assert!(heard);
                    let mut audio = [0; 160];
                    assert_eq!(session.read(&mut audio), Read::Samples);
                    assert!(audio.iter().any(|v| *v != 0));
                    advance();
                    let result = pump.period_with(
                        |_, _| panic!("released after fault"),
                        |pipeline, clock, shared| {
                            if reason == Closed::Fault {
                                return Err(Reason::Gate(reason));
                            }
                            shared.close();
                            assert_eq!(session.read(&mut audio), Read::Lost);
                            let reading = match reason {
                                Closed::Muted => MuteReading::Muted,
                                Closed::Unknown => MuteReading::Unknown,
                                _ => panic!("unexpected switch read"),
                            };
                            pipeline.observe(TimedReading {
                                reading,
                                taken_ns: clock(),
                            });
                            Ok((Status::Ok, None))
                        },
                    );
                    if reason == Closed::Xrun {
                        assert_eq!(result, Err(Fault::Xrun));
                    } else {
                        assert_eq!(result, Ok(State::Closed(Reason::Gate(reason))));
                    }
                    assert!(pump.scratch.0.iter().all(|v| *v == 0));
                    assert_eq!(session.read(&mut audio), Read::Lost);
                    assert!(tap.dropped() > 0);
                    assert!(tap.start(160).is_none());
                    assert!(pump.stream.is_none());
                    assert_eq!(pump.period_with(|_, _| {}, clean), Err(Fault::State));
                });
            }
        }
    }

    const CUT: usize = 70 * PERIOD;
    const STEP_NS: u64 = 20_000_000;

    struct Rig {
        ns: Arc<AtomicU64>,
        pump: Pump,
        tap: Tap,
    }

    impl Rig {
        fn new(sku: Sku) -> Self {
            let mut rig = Self::waiting(sku);
            rig.pump.request(|| true).unwrap();
            rig
        }

        fn waiting(sku: Sku) -> Self {
            let ns = Arc::new(AtomicU64::new(1_000_000_000));
            let clock: Clock = Arc::new({
                let ns = ns.clone();
                move || ns.load(Ordering::SeqCst)
            });
            let (core, tap) = Core::new(
                Layout::ul9(sku),
                1,
                Policy::simulated(
                    UL9_RATE,
                    micprobe::mute::Evidence {
                        polarity: micprobe::mute_sensor::Polarity::SetMeansMuted,
                        latency_bound_ms: std::num::NonZeroU32::new(250),
                    },
                ),
                clock,
            )
            .unwrap();
            let pump = Pump::waiting(core, RouteProfile::WithReferences(sku));
            Self { ns, pump, tap }
        }

        fn period(&mut self, allow: bool) -> Result<State, Fault> {
            self.period_with_levels(allow, MuteReading::Unmuted, Some(MuteReading::Unmuted))
        }

        fn period_with_levels(
            &mut self,
            allow: bool,
            cached: MuteReading,
            checked: Option<MuteReading>,
        ) -> Result<State, Fault> {
            self.ns.fetch_add(STEP_NS, Ordering::SeqCst);
            self.pump.period_with(
                |_, _| assert!(allow),
                |pipeline, clock, _| {
                    let taken_ns = clock();
                    pipeline.observe(TimedReading {
                        reading: cached,
                        taken_ns,
                    });
                    if let Some(checked) = checked {
                        pipeline.confirm_simulated(TimedReading {
                            reading: checked,
                            taken_ns,
                        });
                    }
                    Ok((Status::Ok, Some(taken_ns)))
                },
            )
        }

        fn session(&mut self) -> Session {
            for i in 0..30 {
                self.period(i >= 5).unwrap();
            }
            let session = self.tap.start(16000).unwrap();
            for _ in 0..30 {
                assert_eq!(self.period(true), Ok(State::Open));
            }
            session
        }

        fn before_cut(&mut self) {
            for _ in 60..CUT / PERIOD + 2 {
                assert_eq!(self.period(true), Ok(State::Open));
            }
        }

        fn until_cut(&mut self) -> Result<State, Fault> {
            self.before_cut();
            self.period(false)
        }

        fn read(&mut self, reading: MuteReading, taken_ns: u64) -> Result<State, Fault> {
            self.pump
                .resume_with(TimedReading { reading, taken_ns }, false)
        }

        fn parked_since(&self) -> u64 {
            match self.pump.resume {
                Some(Resume::Parked(since_ns)) => since_ns,
                other => panic!("not parked: {other:?}"),
            }
        }

        fn assert_nothing_usable(&self) {
            assert!(self.pump.stream.is_none());
            assert!(self.pump.scratch.0.iter().all(|v| *v == 0));
            assert!(self.tap.start(160).is_none());
        }
    }

    #[test]
    fn demand_waits_for_each_request_and_invalidates_old_sessions() {
        let sku = Sku::Tlv320adc5140;
        with_cut_ul9(sku, &[], &[], 2, || {
            let mut rig = Rig::waiting(sku);
            let idle = |rig: &mut Rig| {
                for reading in [
                    MuteReading::Muted,
                    MuteReading::Unmuted,
                    MuteReading::Unmuted,
                ] {
                    assert_eq!(
                        rig.pump.idle(
                            TimedReading {
                                reading,
                                taken_ns: rig.ns.load(Ordering::SeqCst)
                            },
                            false
                        ),
                        Ok(reading)
                    );
                    rig.assert_nothing_usable();
                }
            };
            idle(&mut rig);
            rig.pump.request(|| true).unwrap();
            assert!(rig.tap.start(160).is_none());
            let mut old = rig.session();
            rig.pump.park().unwrap();
            idle(&mut rig);
            assert_eq!(old.read(&mut [0; 160]), Read::Lost);
            rig.ns.store(3_000_000_000, Ordering::SeqCst);
            rig.pump.request(|| true).unwrap();
            let mut fresh = rig.session();
            let mut data = [0; 160];
            assert_eq!(old.read(&mut data), Read::Lost);
            assert_eq!(fresh.read(&mut data), Read::Samples);
            assert!(data.iter().all(|v| *v < 0));
            rig.pump.park().unwrap();
            idle(&mut rig);
        });
    }

    #[test]
    fn demand_retains_cut_interlock_across_cancellation() {
        let sku = Sku::Tlv320adc5140;
        with_cut_ul9(sku, &silence(sku, 1, CUT, true), &[], 1, || {
            let mut rig = Rig::new(sku);
            let _old = rig.session();
            assert_eq!(rig.until_cut(), PARKED);
            rig.pump.park().unwrap();
            let since = rig.parked_since();
            for (reading, taken_ns) in [
                (MuteReading::Muted, since),
                (MuteReading::Unmuted, since + 1),
            ] {
                assert_eq!(
                    rig.pump.idle(TimedReading { reading, taken_ns }, false),
                    Ok(MuteReading::Unknown)
                );
                assert_eq!(rig.pump.request(|| true), Err(Fault::State));
            }
            assert_eq!(
                rig.pump.idle(
                    TimedReading {
                        reading: MuteReading::Muted,
                        taken_ns: since + 2
                    },
                    false
                ),
                Ok(MuteReading::Muted)
            );
            assert_eq!(rig.pump.resume, Some(Resume::Waiting));
            rig.assert_nothing_usable();
        });
    }

    #[test]
    fn demand_rejects_missing_evidence_and_other_skus() {
        let absent = Path::new("");
        assert!(
            matches!(Ul9::on_demand(absent,absent,RouteProfile::TiCaptureOnly,0),Err(Error::Switch(e)) if e.kind()==io::ErrorKind::Unsupported)
        );
        assert!(matches!(
            Ul9::on_demand(absent, absent, RouteProfile::WithReferences(Sku::Ak5704), 0),
            Err(Error::Configuration)
        ));
    }

    fn silence(sku: Sku, stream: usize, frame: usize, mics_only: bool) -> Vec<Cut> {
        let mics = Layout::ul9(sku).mics();
        (0..UL9_CHANNELS)
            .filter(|channel| !mics_only || mics.contains(channel))
            .map(|channel| Cut {
                stream,
                channel,
                frame,
                end: usize::MAX,
            })
            .collect()
    }

    const PARKED: Result<State, Fault> = Ok(State::Closed(Reason::Gate(Closed::SuspectCut)));
    const MUTED: Result<State, Fault> = Ok(State::Closed(Reason::Gate(Closed::Muted)));

    #[test]
    fn lost_confirmation_during_a_total_cut_uses_normal_recovery() {
        use MuteReading::{Unknown, Unmuted};
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            for (cached, checked, expected) in [
                (Unmuted, Some(Unknown), Closed::HardwareUnconfirmed),
                (Unknown, Some(Unknown), Closed::HardwareUnconfirmed),
                (Unknown, None, Closed::Unknown),
            ] {
                with_cut_ul9(sku, &silence(sku, 1, CUT, true), &[], 2, || {
                    let mut rig = Rig::new(sku);
                    let mut old = rig.session();
                    rig.before_cut();
                    assert_eq!(
                        rig.period_with_levels(false, cached, checked),
                        Ok(State::Closed(Reason::Gate(expected)))
                    );
                    rig.assert_nothing_usable();
                    assert_eq!(old.read(&mut [0; 160]), Read::Lost);
                    assert_eq!(rig.pump.resume, Some(Resume::Waiting));
                    let now = rig.ns.load(Ordering::SeqCst);
                    assert_eq!(
                        rig.read(Unmuted, now + STEP_NS),
                        Ok(State::Closed(Reason::Gate(Closed::HardwareUnconfirmed)))
                    );
                    assert_eq!(
                        rig.read(Unmuted, now + 2 * STEP_NS),
                        Ok(State::Closed(Reason::Gate(Closed::Settling)))
                    );
                    assert!(rig.pump.stream.is_some());
                });
            }
        }
    }

    #[test]
    fn recovery_inside_the_block_that_crosses_the_threshold_is_terminal() {
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            let mut cuts = silence(sku, 1, CUT, true);
            for cut in &mut cuts {
                cut.end = CUT + 2 * PERIOD + PERIOD / 2 + 1;
            }
            with_cut_ul9(sku, &cuts, &[], 1, || {
                let mut rig = Rig::new(sku);
                let mut old = rig.session();
                assert_eq!(
                    rig.until_cut(),
                    Ok(State::Closed(Reason::Gate(Closed::Unsynced)))
                );
                rig.assert_nothing_usable();
                assert_eq!(old.read(&mut [0; 160]), Read::Lost);
                assert!(rig.pump.resume.is_none());
                assert_eq!(rig.read(MuteReading::Muted, u64::MAX), Err(Fault::State));
            });
        }
    }

    #[test]
    fn a_cut_of_every_microphone_parks_the_pump_with_nothing_left_to_use() {
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            for mics_only in [false, true] {
                with_cut_ul9(sku, &silence(sku, 1, CUT, mics_only), &[], 1, || {
                    let mut rig = Rig::new(sku);
                    let mut old = rig.session();
                    let mut data = [0; 160];
                    assert_eq!(old.read(&mut data), Read::Samples);
                    assert!(data.iter().all(|v| *v > 0));
                    assert_eq!(rig.until_cut(), PARKED);
                    rig.parked_since();
                    rig.assert_nothing_usable();
                    assert_eq!(old.read(&mut data), Read::Lost);
                    assert!(rig.tap.dropped() > 0);
                });
            }
        }
    }

    #[test]
    fn only_a_fresh_mute_after_the_cut_starts_the_normal_unmute_sequence() {
        use MuteReading::{Muted, Unknown, Unmuted};
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            with_cut_ul9(sku, &silence(sku, 1, CUT, false), &[], 2, || {
                let mut rig = Rig::new(sku);
                let mut old = rig.session();
                let mut data = [0; 160];
                assert_eq!(rig.until_cut(), PARKED);
                let since = rig.parked_since();
                for step in 1..=5 {
                    assert_eq!(rig.read(Unmuted, since + step * STEP_NS), PARKED);
                }
                assert_eq!(rig.read(Unknown, since + 6 * STEP_NS), PARKED);
                for stale in [since - STEP_NS, since] {
                    assert_eq!(rig.read(Muted, stale), PARKED);
                }
                assert_eq!(rig.read(Unmuted, since + 7 * STEP_NS), PARKED);
                rig.parked_since();
                rig.assert_nothing_usable();
                assert_eq!(rig.read(Muted, since + 8 * STEP_NS), MUTED);
                assert_eq!(rig.pump.resume, Some(Resume::Waiting));
                for level in [Unmuted, Unknown, Unmuted, Muted, Unmuted] {
                    assert!(matches!(
                        rig.read(level, since + 9 * STEP_NS),
                        Ok(State::Closed(_))
                    ));
                    assert!(rig.pump.resume.is_some());
                    rig.assert_nothing_usable();
                }
                assert_eq!(old.read(&mut data), Read::Lost);
                assert_eq!(
                    rig.read(Unmuted, since + 10 * STEP_NS),
                    Ok(State::Closed(Reason::Gate(Closed::Settling)))
                );
                assert!(rig.pump.resume.is_none());
                assert!(rig.tap.start(160).is_none());
                rig.ns.store(3_000_000_000, Ordering::SeqCst);
                let mut fresh = rig.session();
                assert_eq!(old.read(&mut data), Read::Lost);
                assert_eq!(fresh.read(&mut data), Read::Samples);
                assert!(data.iter().all(|v| *v < 0));
                rig.pump.stop().unwrap();
            });
        }
    }

    #[test]
    fn without_a_mute_reading_the_pump_stays_parked_and_never_reopens() {
        use MuteReading::{Unknown, Unmuted};
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            with_cut_ul9(sku, &silence(sku, 1, CUT, false), &[], 1, || {
                let mut rig = Rig::new(sku);
                let mut old = rig.session();
                assert_eq!(rig.until_cut(), PARKED);
                let since = rig.parked_since();
                for step in 1..=300 {
                    let level = if step % 3 == 0 { Unknown } else { Unmuted };
                    assert_eq!(rig.read(level, since + step * STEP_NS), PARKED);
                }
                assert_eq!(rig.parked_since(), since);
                rig.assert_nothing_usable();
                assert_eq!(old.read(&mut [0; 160]), Read::Lost);
            });
        }
    }

    #[test]
    fn a_failed_switch_ends_the_pump_whether_parked_waiting_or_confirming() {
        use MuteReading::{Muted, Unmuted};
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            for stage in 0..3 {
                with_cut_ul9(sku, &silence(sku, 1, CUT, false), &[], 1, || {
                    let mut rig = Rig::new(sku);
                    let _old = rig.session();
                    assert_eq!(rig.until_cut(), PARKED);
                    let since = rig.parked_since();
                    if stage > 0 {
                        assert_eq!(rig.read(Muted, since + STEP_NS), MUTED);
                    }
                    if stage > 1 {
                        assert!(rig.read(Unmuted, since + 2 * STEP_NS).is_ok());
                    }
                    let failed = TimedReading {
                        reading: Muted,
                        taken_ns: since + 3 * STEP_NS,
                    };
                    assert_eq!(rig.pump.resume_with(failed, true), Err(Fault::State));
                    assert!(rig.pump.resume.is_none());
                    for level in [Unmuted, Muted] {
                        assert_eq!(rig.read(level, since + 4 * STEP_NS), Err(Fault::State));
                    }
                    assert_eq!(rig.period(true), Err(Fault::State));
                    rig.assert_nothing_usable();
                });
            }
        }
    }

    #[test]
    fn a_failed_stop_ends_the_pump_instead_of_parking_it() {
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            for call in ["snd_pcm_drop", "snd_pcm_close"] {
                with_cut_ul9(sku, &silence(sku, 1, CUT, false), &[(call, 1)], 1, || {
                    let mut rig = Rig::new(sku);
                    let mut old = rig.session();
                    assert_eq!(rig.until_cut(), Err(Fault::Errno(-libc::EIO)));
                    assert!(rig.pump.resume.is_none());
                    rig.assert_nothing_usable();
                    assert_eq!(old.read(&mut [0; 160]), Read::Lost);
                    assert!(rig.tap.dropped() > 0);
                    assert_eq!(rig.read(MuteReading::Muted, u64::MAX), Err(Fault::State));
                    assert_eq!(rig.period(true), Err(Fault::State));
                });
            }
        }
    }

    #[test]
    fn a_cut_after_reopening_needs_its_own_fresh_mute() {
        use MuteReading::{Muted, Unmuted};
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            let mut cuts = silence(sku, 1, CUT, false);
            cuts.extend(silence(sku, 2, 0, false));
            with_cut_ul9(sku, &cuts, &[], 2, || {
                let mut rig = Rig::new(sku);
                let mut old = rig.session();
                assert_eq!(rig.until_cut(), PARKED);
                let first = rig.parked_since();
                assert_eq!(rig.read(Muted, first + STEP_NS), MUTED);
                assert!(rig.read(Unmuted, first + 2 * STEP_NS).is_ok());
                assert_eq!(
                    rig.read(Unmuted, first + 3 * STEP_NS),
                    Ok(State::Closed(Reason::Gate(Closed::Settling)))
                );
                rig.ns.store(3_000_000_000, Ordering::SeqCst);
                let mut state = State::Open;
                for _ in 0..40 {
                    state = rig.period(false).unwrap();
                    if state == State::Closed(Reason::Gate(Closed::SuspectCut)) {
                        break;
                    }
                    assert!(matches!(
                        state,
                        State::Closed(Reason::Gate(Closed::Settling | Closed::RateUnqualified))
                    ));
                }
                assert_eq!(state, State::Closed(Reason::Gate(Closed::SuspectCut)));
                let second = rig.parked_since();
                assert!(second > first + 3 * STEP_NS);
                rig.assert_nothing_usable();
                for stale in [first + 4 * STEP_NS, second] {
                    assert_eq!(rig.read(Muted, stale), PARKED);
                }
                assert_eq!(rig.read(Unmuted, second + STEP_NS), PARKED);
                assert_eq!(old.read(&mut [0; 160]), Read::Lost);
                assert_eq!(rig.read(Muted, second + 2 * STEP_NS), MUTED);
            });
        }
    }

    #[test]
    fn a_partial_cut_stays_terminal_and_so_does_a_one_frame_skew_at_a_block_end() {
        use MuteReading::{Muted, Unmuted};
        let partial = Ok(State::Closed(Reason::Gate(Closed::PartialCut)));
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            let mics = Layout::ul9(sku).mics();
            let one = [Cut {
                stream: 1,
                channel: mics[0],
                frame: CUT,
                end: usize::MAX,
            }];
            let edge = CUT + PERIOD / 2;
            let at = |skewed: bool| -> Vec<Cut> {
                mics.iter()
                    .enumerate()
                    .map(|(i, &channel)| Cut {
                        stream: 1,
                        channel,
                        frame: edge + usize::from(skewed && i > 0),
                        end: usize::MAX,
                    })
                    .collect()
            };
            for (cuts, expected) in [
                (one.to_vec(), partial),
                (at(true), partial),
                (at(false), PARKED),
            ] {
                with_cut_ul9(sku, &cuts, &[], 1, || {
                    let mut rig = Rig::new(sku);
                    let mut old = rig.session();
                    assert_eq!(rig.until_cut(), expected);
                    rig.assert_nothing_usable();
                    assert_eq!(old.read(&mut [0; 160]), Read::Lost);
                    if expected == partial {
                        assert!(rig.pump.resume.is_none());
                        for level in [Muted, Unmuted, Unmuted] {
                            assert_eq!(rig.read(level, u64::MAX), Err(Fault::State));
                        }
                        assert_eq!(rig.period(true), Err(Fault::State));
                    } else {
                        rig.parked_since();
                    }
                });
            }
        }
    }
}
