use crate::pcm::{Format, SAMPLE_BYTES, Sink};
use std::sync::atomic::AtomicBool;

pub const CEILING_DBFS: i32 = -31;
pub const PEAK: u16 = 923;
const GAIN: i32 = 1_847;
const UNITY: i32 = 1 << 16;
const PIECE_BYTES: usize = 3_840;

pub struct Ceiling<S> {
    sink: S,
    broken: bool,
    piece: Vec<u8>,
}

impl<S: Sink> Ceiling<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            broken: false,
            piece: Vec::with_capacity(PIECE_BYTES),
        }
    }

    fn pass(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        if self.broken {
            return false;
        }
        let (samples, rest) = pcm.as_chunks::<SAMPLE_BYTES>();
        if !rest.is_empty()
            || samples
                .iter()
                .any(|sample| i16::from_le_bytes(*sample).unsigned_abs() > PEAK)
        {
            eprintln!("ceiling: a sample above {CEILING_DBFS} dBFS was refused");
            self.broken = true;
            self.sink.discard();
            return false;
        }
        self.sink.write(pcm, cancel)
    }
}

fn limited(sample: i16) -> i16 {
    (i32::from(sample) * GAIN / UNITY) as i16
}

impl<S: Sink> Sink for Ceiling<S> {
    fn begin(&mut self, format: Format) {
        if !self.broken {
            self.sink.begin(format);
        }
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        if !pcm.len().is_multiple_of(SAMPLE_BYTES) {
            if !self.broken {
                eprintln!("ceiling: half a sample was refused");
            }
            self.broken = true;
            self.sink.discard();
            return false;
        }
        for part in pcm.chunks(PIECE_BYTES) {
            let mut piece = std::mem::take(&mut self.piece);
            piece.clear();
            for sample in part.as_chunks::<SAMPLE_BYTES>().0 {
                piece.extend_from_slice(&limited(i16::from_le_bytes(*sample)).to_le_bytes());
            }
            let written = self.pass(&piece, cancel);
            self.piece = piece;
            if !written {
                return false;
            }
        }
        true
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        !self.broken && self.sink.drain(cancel)
    }

    fn discard(&mut self) {
        self.sink.discard();
    }

    #[cfg(feature = "announce")]
    fn started(&mut self) -> bool {
        self.sink.started()
    }

    #[cfg(feature = "announce")]
    fn keep(&mut self, cancel: &AtomicBool) -> bool {
        self.sink.keep(cancel)
    }

    fn healthy(&self) -> bool {
        !self.broken && self.sink.healthy()
    }

    fn owns_volume(&self) -> bool {
        self.sink.owns_volume()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dl2::Dl2, output::Output, pcm::Attenuated};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Record {
        samples: Arc<Mutex<Vec<i16>>>,
        discards: Arc<Mutex<usize>>,
    }

    impl Sink for Record {
        fn begin(&mut self, _: Format) {}

        fn write(&mut self, pcm: &[u8], _: &AtomicBool) -> bool {
            self.samples.lock().unwrap().extend(
                pcm.as_chunks::<SAMPLE_BYTES>()
                    .0
                    .iter()
                    .map(|sample| i16::from_le_bytes(*sample)),
            );
            true
        }

        fn drain(&mut self, _: &AtomicBool) -> bool {
            true
        }

        fn discard(&mut self) {
            *self.discards.lock().unwrap() += 1;
        }
    }

    #[cfg(feature = "announce")]
    #[test]
    fn the_ceiling_passes_on_that_the_output_has_not_started() {
        struct Idle;

        impl Sink for Idle {
            fn begin(&mut self, _: Format) {}

            fn write(&mut self, _: &[u8], _: &AtomicBool) -> bool {
                true
            }

            fn drain(&mut self, _: &AtomicBool) -> bool {
                true
            }

            fn started(&mut self) -> bool {
                false
            }
        }

        assert!(!Ceiling::new(Idle).started());
    }

    fn bytes(samples: &[i16]) -> Vec<u8> {
        samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect()
    }

    #[test]
    fn every_sample_stays_under_the_ceiling() {
        let bound = 32_768.0 * 10f64.powf(f64::from(CEILING_DBFS) / 20.0);
        assert_eq!(f64::from(PEAK), bound.floor());
        assert_eq!(
            GAIN,
            (65_536.0 * 10f64.powf(f64::from(CEILING_DBFS) / 20.0)) as i32
        );
        let every: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        let record = Record::default();
        let mut ceiling = Ceiling::new(record.clone());
        assert!(ceiling.write(&bytes(&every), &AtomicBool::new(false)));
        let samples = record.samples.lock().unwrap();
        assert_eq!(samples.len(), every.len());
        assert_eq!((samples[0], samples[samples.len() - 1]), (-923, 923));
        for (sample, out) in every.iter().zip(samples.iter()) {
            assert!(out.unsigned_abs() <= PEAK);
            assert!(*out == 0 || out.signum() == sample.signum());
        }
        assert!(samples.is_sorted());
        assert_eq!(limited(-35), 0);
    }

    #[test]
    fn a_full_scale_square_wave_through_the_whole_chain_stays_under_the_ceiling() {
        let cancel = AtomicBool::new(false);
        for (rate, channels) in [(48_000, 1), (48_000, 2), (44_100, 2), (96_000, 1)] {
            let output = Arc::new(Output::default());
            output.set_percent(100, "test");
            let record = Record::default();
            let adapted = Dl2::new(Ceiling::new(record.clone()), Arc::clone(&output));
            let mut chain = Attenuated::new(adapted, output);
            let square: Vec<i16> = (0..rate as usize / 5 * usize::from(channels))
                .map(|index| {
                    if index / usize::from(channels) / 24 % 2 == 0 {
                        i16::MAX
                    } else {
                        i16::MIN
                    }
                })
                .collect();
            chain.begin(Format { rate, channels });
            assert!(chain.write(&bytes(&square), &cancel) && chain.drain(&cancel));
            let peak = record
                .samples
                .lock()
                .unwrap()
                .iter()
                .map(|sample| sample.unsigned_abs())
                .max();
            assert_eq!(peak, Some(PEAK), "{rate} Hz {channels} ch");
            assert!(chain.healthy());
        }
    }

    #[test]
    fn a_sample_above_the_ceiling_latches_the_failure() {
        let cancel = AtomicBool::new(false);
        for bad in [bytes(&[0, 924]), bytes(&[-924]), vec![0; 3]] {
            let record = Record::default();
            let mut ceiling = Ceiling::new(record.clone());
            assert!(ceiling.pass(&bytes(&[923, -923]), &cancel) && ceiling.healthy());
            assert!(!ceiling.pass(&bad, &cancel));
            assert!(!ceiling.healthy() && !ceiling.drain(&cancel));
            assert!(!ceiling.write(&bytes(&[0]), &cancel));
            assert_eq!(*record.samples.lock().unwrap(), [923, -923]);
            assert_eq!(*record.discards.lock().unwrap(), 1);
        }
    }
}
