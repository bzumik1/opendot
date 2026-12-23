use super::HardwareReading;
use crate::{
    board,
    checked_switch::{CheckedLevel, SwitchGuard},
    cpld::{CpldIdentity, CpldSensor, DirectRead, Fault},
    cpld_sysfs::{DriverHealth, EventNode, SysfsOpener, is_sysfs, still_bound},
    evdev::{BoundPairOpener, EvdevPairOpener, Syscalls, linux::Kernel},
    frame::{Sku, UL9_RATE},
    mute::{Evidence, MuteReading, Policy},
    mute_events::{MuteEvents, Poll},
    mute_sensor::{Polarity, Status},
    split::Pipeline,
    timeline::TimedReading,
};
use std::{
    io,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Arc, OnceLock},
};

type Bound = BoundPairOpener<Kernel, Box<dyn FnMut() -> io::Result<()> + Send>>;
const VERIFIED: Evidence = Evidence::NONE;

pub struct HardwareSwitch {
    sensor: CpldSensor<SysfsOpener>,
    known: Arc<OnceLock<CpldIdentity>>,
    events: MuteEvents<Bound>,
    guard: SwitchGuard,
    evidence: Evidence,
}

pub struct Observation {
    pub direct: Result<DirectRead, Fault>,
    pub poll: Poll,
    pub health: DriverHealth,
    pub now_ns: u64,
    pub checked: CheckedLevel,
}

fn initial_level(
    first: Option<bool>,
    second: CheckedLevel,
    evidence: Evidence,
) -> io::Result<MuteReading> {
    let raw = second.raw();
    let level = second.reading().reading;
    if first != raw
        || level == MuteReading::Unknown
        || raw.map(|bit| evidence.polarity.reading(bit)) != Some(level)
    {
        return Err(io::Error::other("mute switch is not stable"));
    }
    Ok(level)
}

impl HardwareSwitch {
    pub fn polarity(&self) -> Polarity {
        self.evidence.polarity
    }

    pub fn failed(&self) -> bool {
        self.guard.failed()
    }

    pub fn new(input: &Path, cpld: &Path) -> io::Result<Self> {
        Self::with(input, cpld, Evidence::NONE)
    }

    fn with(input: &Path, cpld: &Path, evidence: Evidence) -> io::Result<Self> {
        let mut opener = SysfsOpener {
            sys: "/sys".into(),
            device: cpld.into(),
            input: EventNode::from_rdev(input.metadata()?.rdev()),
            is_sysfs,
        };
        let known = Arc::new(OnceLock::new());
        let pinned = Arc::clone(&known);
        Ok(Self {
            sensor: CpldSensor::new(opener.clone()),
            known,
            events: MuteEvents::new(
                BoundPairOpener {
                    pair: EvdevPairOpener {
                        sys: Kernel,
                        path: input.into(),
                    },
                    input: opener.input,
                    bound: Box::new(move || still_bound(&mut opener, pinned.get())),
                },
                evidence.polarity,
            ),
            guard: SwitchGuard::default(),
            evidence,
        })
    }

    pub fn prepare(
        input: &Path,
        cpld: &Path,
        claimed: Sku,
    ) -> io::Result<(Self, Policy, MuteReading)> {
        let evidence = board::admitted(VERIFIED, claimed, Path::new("/sys"), is_sysfs)?;
        Self::prepare_admitted(input, cpld, evidence)
    }

    fn prepare_admitted(
        input: &Path,
        cpld: &Path,
        evidence: Evidence,
    ) -> io::Result<(Self, Policy, MuteReading)> {
        let policy = Policy::live(UL9_RATE, evidence);
        let mut switch = Self::with(input, cpld, evidence)?;
        let first = switch.sample(|| {})?;
        let initial = first.poll.raw;
        if first.poll.status != Status::Verifying
            || !first.poll.edges.is_empty()
            || first.health != DriverHealth::Clear
            || !first.direct.is_ok_and(|read| {
                switch
                    .identity()
                    .is_some_and(|id| initial == Some(read.raw ^ id.active_low))
                    && read.age_ns(first.now_ns) < crate::cpld::MAX_AGE_NS
            })
        {
            return Err(io::Error::other("mute switch verification failed"));
        }
        let next = switch.sample(|| {})?;
        let level = initial_level(initial, next.checked, evidence)?;
        Ok((switch, policy, level))
    }

    pub fn identity(&self) -> Option<&CpldIdentity> {
        self.sensor.identity()
    }

    pub fn opens(&self) -> u64 {
        self.sensor.opens()
    }

    pub fn gpio_fault(&mut self) -> Option<bool> {
        self.sensor.gpio_fault()
    }

    pub fn irq_faults(&mut self) -> Option<u64> {
        self.sensor.irq_faults()
    }

    pub fn diagnostic(&mut self) -> io::Result<Observation> {
        self.sample(|| {})
    }

    pub fn poll_into(&mut self, pipeline: &mut Pipeline, revoke: impl FnOnce()) -> io::Result<()> {
        let mut revoke = Some(revoke);
        let mut close = || {
            if let Some(callback) = revoke.take() {
                callback();
            }
        };
        if pipeline.gate().policy() != Policy::live(UL9_RATE, self.evidence)
            || !self.evidence.complete()
        {
            close();
        }
        let result = self.sample(&mut close);
        match result {
            Ok(observation) => {
                if !observation.apply(pipeline, self.evidence) {
                    close();
                }
                Ok(())
            }
            Err(error) => {
                close();
                pipeline.fault();
                Err(error)
            }
        }
    }

    fn sample(&mut self, mut revoke: impl FnMut()) -> io::Result<Observation> {
        let direct = self.sensor.read(|| Kernel.monotonic_ns());
        let active_low = self.identity().is_some_and(|i| i.active_low);
        let polarity = self.evidence.polarity;
        if !direct.is_ok_and(|r| polarity.reading(r.raw ^ active_low) == MuteReading::Unmuted) {
            revoke();
        }
        if let Some(identity) = self.identity() {
            self.known.get_or_init(|| identity.clone());
        }
        let mut clock = Some(direct.map_or(0, |r| r.end_ns));
        let mut tick = || {
            clock =
                clock.and_then(|previous| Kernel.monotonic_ns().ok().filter(|t| *t >= previous));
            clock
        };
        let (poll, health) = self.sensor.check_guarded(|health| {
            if health != DriverHealth::Clear {
                revoke();
            }
            self.events.poll_guarded(|| tick().unwrap_or(0), revoke)
        });
        let now_ns = tick().ok_or_else(|| {
            self.guard.invalidate();
            io::Error::other("invalid switch clock")
        })?;
        let checked = self.guard.check(direct, active_low, &poll, health, now_ns);
        Ok(Observation {
            direct,
            poll,
            health,
            now_ns,
            checked,
        })
    }
}

impl Observation {
    fn apply(self, pipeline: &mut Pipeline, evidence: Evidence) -> bool {
        let policy = Policy::live(UL9_RATE, evidence);
        if pipeline.gate().policy() != policy {
            pipeline.fault();
            return false;
        }
        for reading in &self.poll.readings {
            pipeline.observe(*reading);
        }
        let raw = self.checked.raw();
        let mut timed = self.checked.reading();
        if policy.switch_latency().is_none()
            || raw.map(|bit| evidence.polarity.reading(bit)) != Some(timed.reading)
        {
            timed = TimedReading {
                reading: MuteReading::Unknown,
                taken_ns: self.now_ns,
            };
        }
        pipeline.confirm_hardware(HardwareReading { timed });
        timed.reading == MuteReading::Unmuted && pipeline.gate().is_open()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        frame::{Layout, UL9_CHANNELS},
        mute_events::Edge,
        timeline::Anchor,
    };
    use std::num::NonZeroU32;

    const N: usize = 960;

    #[test]
    fn missing_evidence_is_refused_before_any_path_lookup() {
        let absent = Path::new("");
        assert_eq!(VERIFIED, Evidence::NONE);
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            let refused = HardwareSwitch::prepare(absent, absent, sku).err().unwrap();
            assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
            assert_eq!(refused.to_string(), "unverified microphone mute switch");
        }
    }

    fn proof(polarity: Polarity) -> Evidence {
        Evidence {
            polarity,
            latency_bound_ms: NonZeroU32::new(120),
        }
    }

    #[test]
    fn startup_requires_a_stable_known_level_in_both_positions() {
        for polarity in [Polarity::SetMeansMuted, Polarity::SetMeansUnmuted] {
            for raw in [true, false] {
                let level = polarity.reading(raw);
                let check = |first, reading| {
                    let poll = Poll {
                        readings: vec![TimedReading {
                            taken_ns: 3,
                            reading,
                        }],
                        raw: Some(raw),
                        edges: vec![],
                        status: Status::Ok,
                    };
                    let direct = DirectRead {
                        raw,
                        begin_ns: 1,
                        end_ns: 2,
                        seq: 1,
                    };
                    let checked = SwitchGuard::default().check(
                        Ok(direct),
                        false,
                        &poll,
                        DriverHealth::Clear,
                        4,
                    );
                    initial_level(first, checked, proof(polarity))
                };
                assert_eq!(check(Some(raw), level).unwrap(), level);
                assert!(check(None, level).is_err());
                assert!(check(Some(!raw), level).is_err());
                assert!(check(Some(raw), MuteReading::Unknown).is_err());
                assert!(check(Some(raw), polarity.reading(!raw)).is_err());
            }
        }
    }

    fn step(
        pipeline: &mut Pipeline,
        guard: &mut SwitchGuard,
        evidence: Evidence,
        low: bool,
        alter: impl FnOnce(&mut Poll, &mut Result<DirectRead, Fault>, &mut DriverHealth),
    ) -> bool {
        let frame = pipeline.gate().frames();
        pipeline.anchor(Anchor::nominal(frame + N as u64, UL9_RATE));
        let begin_ns = Anchor::nominal(frame, UL9_RATE).mono_ns + 1;
        let raw = evidence.polarity == Polarity::SetMeansUnmuted;
        let mut direct = Ok(DirectRead {
            raw: raw ^ low,
            begin_ns,
            end_ns: begin_ns + 1,
            seq: frame + 1,
        });
        let mut poll = Poll {
            readings: vec![TimedReading {
                taken_ns: begin_ns + 2,
                reading: evidence.polarity.reading(raw),
            }],
            raw: Some(raw),
            edges: vec![],
            status: Status::Ok,
        };
        let mut health = DriverHealth::Clear;
        alter(&mut poll, &mut direct, &mut health);
        let now_ns = begin_ns + 3;
        let checked = guard.check(direct, low, &poll, health, now_ns);
        let accepted = Observation {
            direct,
            poll,
            health,
            now_ns,
            checked,
        }
        .apply(pipeline, evidence);
        if !accepted {
            assert!(!pipeline.gate().is_open());
        }
        let out = pipeline.process(&vec![vec![1 << 29; N]; UL9_CHANNELS]);
        let voice = out.voice_mics.iter().flatten().any(|v| *v != 0.0);
        let wide = out.wideband.iter().flatten().any(|v| *v != 0.0);
        assert_eq!(voice, wide);
        voice
    }

    #[test]
    fn both_polarities_require_matching_direct_and_cached_levels() {
        for polarity in [Polarity::SetMeansMuted, Polarity::SetMeansUnmuted] {
            for low in [false, true] {
                let evidence = proof(polarity);
                let mut pipeline = Pipeline::new(
                    &Layout::ul9(Sku::Ak5704),
                    Policy::live(UL9_RATE, evidence),
                    true,
                )
                .unwrap();
                let mut guard = SwitchGuard::default();
                for _ in 0..80 {
                    step(&mut pipeline, &mut guard, evidence, low, |_, _, _| {});
                }
                assert!(step(&mut pipeline, &mut guard, evidence, low, |_, _, _| {}));
                assert!(!step(
                    &mut pipeline,
                    &mut guard,
                    evidence,
                    low,
                    |_, direct, _| {
                        let read = direct.as_mut().unwrap();
                        read.raw = !read.raw;
                    }
                ));
                for _ in 0..24 {
                    assert!(!step(
                        &mut pipeline,
                        &mut guard,
                        evidence,
                        low,
                        |_, _, _| {}
                    ));
                }
            }
        }
    }

    #[test]
    fn revoke_on_pulse_busy_lost_events_or_driver_fault() {
        let evidence = proof(Polarity::SetMeansMuted);
        for case in 0..6 {
            let mut pipeline = Pipeline::new(
                &Layout::ul9(Sku::Tlv320adc5140),
                Policy::live(UL9_RATE, evidence),
                true,
            )
            .unwrap();
            let mut guard = SwitchGuard::default();
            let clean = |_: &mut Poll, _: &mut Result<DirectRead, Fault>, _: &mut DriverHealth| {};
            for _ in 0..80 {
                step(&mut pipeline, &mut guard, evidence, true, clean);
            }
            assert!(step(&mut pipeline, &mut guard, evidence, true, clean));
            assert!(!step(
                &mut pipeline,
                &mut guard,
                evidence,
                true,
                |poll, direct, health| match case {
                    0 => *direct = Err(Fault::Busy),
                    1 => {
                        let at_ns = poll.readings[0].taken_ns;
                        poll.edges = vec![Edge { raw: true, at_ns }, Edge { raw: false, at_ns }];
                        poll.status = Status::Changed;
                        poll.readings[0].reading = MuteReading::Muted;
                    }
                    2 => poll.status = Status::EventsLost,
                    3 => *health = DriverHealth::Fault,
                    4 => *health = DriverHealth::Unknown,
                    _ => *direct = Err(Fault::IdentityChanged),
                }
            ));
            for _ in 0..80 {
                step(&mut pipeline, &mut guard, evidence, true, clean);
            }
            assert_eq!(
                step(&mut pipeline, &mut guard, evidence, true, clean),
                case < 2
            );
        }
    }

    #[test]
    fn an_unverified_or_different_policy_never_releases_samples() {
        let evidence = proof(Polarity::SetMeansMuted);
        for (policy, verified) in [
            (Policy::live(UL9_RATE, VERIFIED), VERIFIED),
            (Policy::live(UL9_RATE, evidence), VERIFIED),
            (
                Policy::live(UL9_RATE, proof(Polarity::SetMeansUnmuted)),
                evidence,
            ),
            (Policy::synthetic(UL9_RATE), evidence),
            (Policy::simulated(UL9_RATE, evidence), evidence),
        ] {
            let mut pipeline =
                Pipeline::new(&Layout::ul9(Sku::Tlv320adc5140), policy, true).unwrap();
            let mut guard = SwitchGuard::default();
            for _ in 0..80 {
                assert!(!step(
                    &mut pipeline,
                    &mut guard,
                    verified,
                    true,
                    |_, _, _| {}
                ));
            }
        }
    }
}
