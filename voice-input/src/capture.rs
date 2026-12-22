use crate::{
    FRAME_BYTES, MAX_PERIOD_FRAMES,
    pointer::{self, Observation, Timing, Tracker},
};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    Geometry,
    Buffer,
    Timeout,
    Xrun,
    State,
    Short(usize),
    Clock(pointer::Error),
    Errno(i32),
    Routes,
}

pub trait CapturePcm {
    fn wait(&mut self, limit: Duration) -> Result<bool, Fault>;
    fn status(&mut self) -> Result<Observation, Fault>;
    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, Fault>;
    fn halt(&mut self) -> Result<(), Fault>;
}

pub struct Reader<P: CapturePcm> {
    pcm: P,
    tracker: Tracker,
    period: usize,
    peak: u64,
    failed: Option<Fault>,
    halted: Option<Result<(), Fault>>,
}

impl<P: CapturePcm> Reader<P> {
    pub fn new(mut pcm: P, period: usize, buffer: usize) -> Result<Self, Fault> {
        let Some(tracker) =
            Tracker::new(period as u64, buffer as u64).filter(|_| period <= MAX_PERIOD_FRAMES)
        else {
            let _ = pcm.halt();
            return Err(Fault::Geometry);
        };
        Ok(Self {
            pcm,
            tracker,
            period,
            peak: 0,
            failed: None,
            halted: None,
        })
    }

    pub fn peak_avail(&self) -> u64 {
        self.peak
    }

    pub fn period(&mut self, bytes: &mut [u8]) -> Result<Timing, Fault> {
        self.period_guarded(bytes, |_| {})
    }

    pub(crate) fn period_guarded(
        &mut self,
        bytes: &mut [u8],
        revoke: impl FnOnce(Fault),
    ) -> Result<Timing, Fault> {
        bytes.fill(0);
        if let Some(fault) = self.failed {
            revoke(fault);
            return Err(fault);
        }
        let result = self.read_period(bytes);
        if let Err(fault) = result {
            self.failed = Some(fault);
            revoke(fault);
            bytes.fill(0);
            std::hint::black_box(&*bytes);
            let _ = self.halt();
        }
        result
    }

    fn read_period(&mut self, bytes: &mut [u8]) -> Result<Timing, Fault> {
        if bytes.len() != self.period * FRAME_BYTES {
            return Err(Fault::Buffer);
        }
        if !self.pcm.wait(Duration::from_millis(80))? {
            return Err(Fault::Timeout);
        }
        let observation = self.pcm.status()?;
        let timing = self
            .tracker
            .observe_period(observation)
            .map_err(Fault::Clock)?;
        let frames = self.pcm.read(bytes)?;
        if frames != self.period {
            return Err(Fault::Short(frames));
        }
        self.peak = self.peak.max(observation.avail);
        Ok(timing)
    }

    pub fn halt(&mut self) -> Result<(), Fault> {
        if let Some(result) = self.halted {
            return result;
        }
        let result = self.pcm.halt();
        self.halted = Some(result);
        self.failed
            .get_or_insert(result.err().unwrap_or(Fault::State));
        result
    }
}

impl<P: CapturePcm> Drop for Reader<P> {
    fn drop(&mut self) {
        let _ = self.halt();
    }
}

#[test]
fn capture_revokes_before_waiting_for_halt() {
    use std::cell::Cell;
    struct Broken<'a>(&'a Cell<bool>);
    impl CapturePcm for Broken<'_> {
        fn wait(&mut self, _: Duration) -> Result<bool, Fault> {
            Err(Fault::Xrun)
        }
        fn status(&mut self) -> Result<Observation, Fault> {
            unreachable!()
        }
        fn read(&mut self, _: &mut [u8]) -> Result<usize, Fault> {
            unreachable!()
        }
        fn halt(&mut self) -> Result<(), Fault> {
            assert!(self.0.get());
            Err(Fault::Timeout)
        }
    }
    let revoked = Cell::new(false);
    let mut reader = Reader::new(Broken(&revoked), 1, 4).unwrap();
    let result = reader.period_guarded(&mut [0; FRAME_BYTES], |fault| {
        assert_eq!(fault, Fault::Xrun);
        revoked.set(true);
    });
    assert_eq!(result, Err(Fault::Xrun));
    assert_eq!(reader.halt(), Err(Fault::Timeout));
}
