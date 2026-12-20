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
    mute::{Closed, MuteReading},
    mute_sensor::Status,
    split::Pipeline,
};
use std::{io, path::Path, sync::Arc};

#[derive(Debug)]
pub enum Error {
    Switch(io::Error),
    Configuration,
    Audio(OpenError),
}

pub struct Ul9 {
    pump: Pump,
    switch: HardwareSwitch,
}

impl Ul9 {
    pub fn open(
        input: &Path,
        cpld: &Path,
        sku: Sku,
        microphone: usize,
    ) -> Result<(Self, Tap), Error> {
        let layout = Layout::ul9(sku);
        if microphone >= layout.mics().len() {
            return Err(Error::Configuration);
        }
        let (switch, policy, level) =
            HardwareSwitch::prepare(input, cpld).map_err(Error::Switch)?;
        if !matches!(policy.profile.latency_ms(), Some(1..=MAX_LATENCY_MS)) {
            return Err(Error::Configuration);
        }
        let clock: Clock = Arc::new(|| Kernel.monotonic_ns().unwrap_or(0));
        let (core, tap) =
            Core::new(layout, microphone, policy, clock).ok_or(Error::Configuration)?;
        Ok((
            Self {
                pump: Pump::start(core, sku, level)?,
                switch,
            },
            tap,
        ))
    }

    pub fn suspended(&self) -> bool {
        self.pump.resume.is_some()
    }

    pub fn period(&mut self) -> Result<State, Fault> {
        self.period_with(|_, _| {})
    }

    pub fn period_with(&mut self, released: impl FnOnce(&[f32], u64)) -> Result<State, Fault> {
        if self.suspended() {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let reading = self
                .switch
                .diagnostic()
                .map_err(|_| Fault::State)?
                .checked
                .reading();
            return self
                .pump
                .resume_after(reading.reading, self.switch.failed());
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
        self.pump.stop()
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

#[derive(PartialEq)]
enum Resume {
    Waiting,
    Confirming,
}

struct Pump {
    sku: Sku,
    core: Core,
    stream: Option<Stream>,
    scratch: Scratch,
    resume: Option<Resume>,
}

impl Pump {
    fn open_stream(sku: Sku) -> Result<Stream, OpenError> {
        Stream::start_checked(&identity::UL9, |ctl| unsafe {
            super::routes::verify(ctl, sku)
        })
    }

    fn start(core: Core, sku: Sku, level: MuteReading) -> Result<Self, Error> {
        let (stream, resume) = match level {
            MuteReading::Muted => (None, Some(Resume::Waiting)),
            MuteReading::Unmuted => (Some(Self::open_stream(sku).map_err(Error::Audio)?), None),
            MuteReading::Unknown => return Err(Error::Configuration),
        };
        Ok(Self {
            core,
            sku,
            stream,
            resume,
            scratch: Scratch(vec![0; PERIOD * FRAME_BYTES]),
        })
    }

    fn resume_after(&mut self, level: MuteReading, failed: bool) -> Result<State, Fault> {
        let previous = self.resume.take().ok_or(Fault::State)?;
        if failed {
            return Err(Fault::State);
        }
        let reason = match level {
            MuteReading::Unmuted if previous == Resume::Confirming => {
                self.stream = Some(Self::open_stream(self.sku).map_err(|_| Fault::State)?);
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
                let _ = self.stop();
                return Err(error);
            }
        };
        let state = decoded(&self.scratch.0, |block| {
            let end = timing.end.mono_ns.saturating_sub(timing.end.uncertainty_ns);
            self.core
                .process(block, timing.end, |samples| released(samples, end), observe)
        });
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
            } else {
                self.stop()?;
            }
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Policy, Read};
    use micprobe::{frame::UL9_RATE, mute::MuteReading, timeline::TimedReading};
    use std::sync::atomic::{AtomicU64, Ordering};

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
                    Pump::start(setup().0, sku, Unknown),
                    Err(Error::Configuration)
                ));
                let (core, tap) = setup();
                let mut pump = Pump::start(core, sku, Muted).unwrap();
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
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            for failed in [false, true] {
                super::super::tests::with_ul9(sku, false, !failed, || {
                    let ns = Arc::new(AtomicU64::new(1_000_000_000));
                    let clock: Clock = Arc::new({
                        let ns = ns.clone();
                        move || ns.load(Ordering::SeqCst)
                    });
                    let (core, tap) =
                        Core::new(Layout::ul9(sku), 1, Policy::synthetic(UL9_RATE), clock).unwrap();
                    let mut pump = Pump::start(core, sku, MuteReading::Unmuted).unwrap();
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
    fn faults_discard_audio_and_end_capture_for_both_layouts() {
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            for reason in [Closed::Xrun, Closed::Muted, Closed::Unknown, Closed::Fault] {
                super::super::tests::with_ul9(sku, reason == Closed::Xrun, false, || {
                    let ns = Arc::new(AtomicU64::new(1_000_000_000));
                    let clock: Clock = Arc::new({
                        let ns = ns.clone();
                        move || ns.load(Ordering::SeqCst)
                    });
                    let (core, tap) =
                        Core::new(Layout::ul9(sku), 1, Policy::synthetic(UL9_RATE), clock).unwrap();
                    let mut pump = Pump::start(core, sku, MuteReading::Unmuted).unwrap();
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
}
