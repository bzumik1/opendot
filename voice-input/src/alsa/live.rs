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
    mute::Closed,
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
        let (switch, policy) = HardwareSwitch::prepare(input, cpld).map_err(Error::Switch)?;
        if !matches!(policy.profile.latency_ms(), Some(1..=MAX_LATENCY_MS)) {
            return Err(Error::Configuration);
        }
        let clock: Clock = Arc::new(|| Kernel.monotonic_ns().unwrap_or(0));
        let (core, tap) =
            Core::new(layout, microphone, policy, clock).ok_or(Error::Configuration)?;
        let stream = Stream::start(&identity::UL9).map_err(Error::Audio)?;
        Ok((
            Self {
                pump: Pump::new(core, stream),
                switch,
            },
            tap,
        ))
    }

    pub fn period(&mut self) -> Result<State, Fault> {
        self.period_with(|_, _| {})
    }

    pub fn period_with(&mut self, released: impl FnOnce(&[f32], u64)) -> Result<State, Fault> {
        self.pump.period_with(released, |pipeline, clock, shared| {
            let start = clock();
            if start == 0 {
                return Err(Reason::Clock);
            }
            self.switch
                .poll_into(pipeline, || shared.close())
                .map_err(|_| Reason::Clock)?;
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

struct Pump {
    core: Core,
    stream: Option<Stream>,
    scratch: Scratch,
}

impl Pump {
    fn new(core: Core, stream: Stream) -> Self {
        Self {
            core,
            stream: Some(stream),
            scratch: Scratch(vec![0; PERIOD * FRAME_BYTES]),
        }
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
            self.stop()?;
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
    fn faults_discard_audio_and_end_capture_for_both_layouts() {
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            for reason in [Closed::Xrun, Closed::Muted, Closed::Unknown, Closed::Fault] {
                super::super::tests::with_ul9(reason == Closed::Xrun, |stream| {
                    let ns = Arc::new(AtomicU64::new(1_000_000_000));
                    let clock: Clock = Arc::new({
                        let ns = ns.clone();
                        move || ns.load(Ordering::SeqCst)
                    });
                    let (core, tap) =
                        Core::new(Layout::ul9(sku), 1, Policy::synthetic(UL9_RATE), clock).unwrap();
                    let mut pump = Pump::new(core, stream);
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
