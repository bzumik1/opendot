use crate::{
    fft::{Fft, largest_power, segments},
    level::median,
};

pub const HARMONICS: usize = 8;
const MAINS: [f64; 2] = [50.0, 60.0];
const LONGEST_SEGMENT_SECONDS: usize = 6;
const LINE_BINS: usize = 4;
const NOISE_BINS: usize = 20;
const CENTROID_BINS: usize = 2;
const DRIFT: f64 = 0.01;
const PRESENT_RATIO: f64 = 10.0;
const SMALLEST_LINE: f64 = 1e-15;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Line {
    pub power: f64,
    pub present: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hum {
    pub mains: f64,
    pub present: bool,
    pub frequency: Option<f64>,
    pub total: f64,
    pub harmonics: [Line; HARMONICS],
}

pub struct Spectrum {
    powers: Vec<f64>,
    width: f64,
}

impl Spectrum {
    pub fn new(samples: &[f64], rate: u32) -> Self {
        let longest = LONGEST_SEGMENT_SECONDS * rate as usize;
        let size = largest_power(samples.len().min(longest));
        let mut fft = Fft::new(size);
        let mut powers = vec![0.0; fft.bins()];
        let mut count = 0.0;
        for at in segments(samples.len(), size) {
            fft.powers(&samples[at..at + size], |k, power| powers[k] += power);
            count += 1.0;
        }
        powers.iter_mut().for_each(|power| *power /= count);
        Self {
            powers,
            width: f64::from(rate) / size as f64,
        }
    }

    fn range(&self, from: usize, to: usize) -> &[f64] {
        let end = (to + 1).min(self.powers.len());
        &self.powers[from.clamp(1, end)..end]
    }

    fn line(&self, hertz: f64) -> Line {
        let centre = (hertz / self.width).round() as usize;
        let band = self.range(centre.saturating_sub(LINE_BINS), centre + LINE_BINS);
        let power: f64 = band.iter().sum();
        let mut around = self
            .range(
                centre.saturating_sub(LINE_BINS + NOISE_BINS),
                centre.saturating_sub(LINE_BINS + 1),
            )
            .to_vec();
        around.extend(self.range(centre + LINE_BINS + 1, centre + LINE_BINS + NOISE_BINS));
        let noise = median(&mut around) * band.len() as f64;
        Line {
            power: (power - noise).max(0.0),
            present: power > PRESENT_RATIO * noise && power > SMALLEST_LINE,
        }
    }

    fn peak(&self, hertz: f64) -> f64 {
        let reach = (hertz * DRIFT / self.width).ceil() as usize;
        let centre = (hertz / self.width).round() as usize;
        let from = centre.saturating_sub(reach).max(1);
        let to = (centre + reach).min(self.powers.len() - 1);
        let top = (from..=to)
            .max_by(|a, b| self.powers[*a].total_cmp(&self.powers[*b]))
            .unwrap_or(centre);
        let from = top.saturating_sub(CENTROID_BINS).max(1);
        let to = (top + CENTROID_BINS).min(self.powers.len() - 1);
        let (moment, sum) = (from..=to).fold((0.0, 0.0), |(moment, sum), k| {
            (moment + k as f64 * self.powers[k], sum + self.powers[k])
        });
        if sum > 0.0 {
            moment / sum * self.width
        } else {
            hertz
        }
    }
}

fn shared(hertz: f64) -> bool {
    MAINS.iter().all(|mains| hertz % mains == 0.0)
}

fn family(spectrum: &Spectrum, mains: f64) -> Hum {
    let numbers = (1..=HARMONICS).map(|number| number as f64);
    let frequency = numbers
        .filter(|number| !shared(number * mains))
        .map(|number| (number, spectrum.peak(number * mains)))
        .map(|(number, peak)| (peak / number, spectrum.line(peak)))
        .filter(|(_, line)| line.present)
        .max_by(|a, b| a.1.power.total_cmp(&b.1.power))
        .map(|(frequency, _)| frequency);
    let base = frequency.unwrap_or(mains);
    let harmonics = std::array::from_fn(|index| spectrum.line((index + 1) as f64 * base));
    let own = harmonics
        .iter()
        .enumerate()
        .filter(|(index, line)| line.present && !shared((index + 1) as f64 * mains))
        .count();
    let present = harmonics[0].present || own >= 2;
    Hum {
        mains,
        present,
        frequency: frequency.filter(|_| present),
        total: if present {
            harmonics
                .iter()
                .filter(|line| line.present)
                .map(|line| line.power)
                .sum()
        } else {
            0.0
        },
        harmonics,
    }
}

pub fn measure(samples: &[f64], rate: u32) -> [Hum; 2] {
    let spectrum = Spectrum::new(samples, rate);
    MAINS.map(|mains| family(&spectrum, mains))
}
