use std::f64::consts::PI;
use std::hint::black_box;

pub const SAMPLE_RATE: usize = 16_000;
pub const STEP: usize = 160;
pub const CHANNELS: usize = 40;

const WINDOW: usize = 480;
const WINDOW_BITS: u32 = 12;
const FFT: usize = 512;
const HALF: usize = FFT / 2;
const SPECTRUM: usize = HALF + 1;
const BANDS: usize = CHANNELS + 1;
const LOWER_HZ: f32 = 125.0;
const UPPER_HZ: f32 = 7500.0;
const FILTER_BITS: u32 = 12;
const SMOOTHING_BITS: u32 = 10;
const NOISE_BITS: u32 = 14;
const EVEN_SMOOTHING: f32 = 0.025;
const ODD_SMOOTHING: f32 = 0.06;
const MIN_SIGNAL: f32 = 0.05;
const CORRECTION_BITS: u32 = 3;
const GAIN_STRENGTH: f32 = 0.95;
const GAIN_OFFSET: f32 = 80.0;
const GAIN_BITS: u32 = 21;
const GAIN_TABLE: usize = 125;
const SNR_BITS: u32 = 12;
const SNR_SHIFT: u32 = GAIN_BITS - CORRECTION_BITS - SNR_BITS;
const GAIN_OUTPUT_BITS: u32 = 6;
const LOG_COEFFICIENT: u64 = 45_426;
const LOG_SHIFT: u32 = 6;

const LOG_TABLE: [u16; 130] = [
    0, 224, 442, 654, 861, 1063, 1259, 1450, 1636, 1817, 1992, 2163, 2329, 2490, 2646, 2797, 2944,
    3087, 3224, 3358, 3487, 3611, 3732, 3848, 3960, 4068, 4172, 4272, 4368, 4460, 4549, 4633, 4714,
    4791, 4864, 4934, 5001, 5063, 5123, 5178, 5231, 5280, 5326, 5368, 5408, 5444, 5477, 5507, 5533,
    5557, 5578, 5595, 5610, 5622, 5631, 5637, 5640, 5641, 5638, 5633, 5626, 5615, 5602, 5586, 5568,
    5547, 5524, 5498, 5470, 5439, 5406, 5370, 5332, 5291, 5249, 5203, 5156, 5106, 5054, 5000, 4944,
    4885, 4825, 4762, 4697, 4630, 4561, 4490, 4416, 4341, 4264, 4184, 4103, 4020, 3935, 3848, 3759,
    3668, 3575, 3481, 3384, 3286, 3186, 3084, 2981, 2875, 2768, 2659, 2549, 2437, 2323, 2207, 2090,
    1971, 1851, 1729, 1605, 1480, 1353, 1224, 1094, 963, 830, 695, 559, 421, 282, 142, 0, 0,
];

#[derive(Clone, Copy, Default)]
struct Complex {
    r: i16,
    i: i16,
}

impl Complex {
    fn turn(phase: f64) -> Complex {
        Complex {
            r: (0.5 + 32_767.0 * phase.cos()).floor() as i16,
            i: (0.5 + 32_767.0 * phase.sin()).floor() as i16,
        }
    }

    fn add(self, other: Complex) -> Complex {
        Complex {
            r: self.r.wrapping_add(other.r),
            i: self.i.wrapping_add(other.i),
        }
    }

    fn sub(self, other: Complex) -> Complex {
        Complex {
            r: self.r.wrapping_sub(other.r),
            i: self.i.wrapping_sub(other.i),
        }
    }

    fn times(self, other: Complex) -> Complex {
        let (ar, ai) = (i32::from(self.r), i32::from(self.i));
        let (br, bi) = (i32::from(other.r), i32::from(other.i));
        Complex {
            r: round(ar.wrapping_mul(br).wrapping_sub(ai.wrapping_mul(bi))),
            i: round(ar.wrapping_mul(bi).wrapping_add(ai.wrapping_mul(br))),
        }
    }

    fn divided(self, by: i32) -> Complex {
        Complex {
            r: round(i32::from(self.r) * (32_767 / by)),
            i: round(i32::from(self.i) * (32_767 / by)),
        }
    }
}

fn round(value: i32) -> i16 {
    (value.wrapping_add(1 << 14) >> 15) as i16
}

struct Band {
    start: usize,
    weights: Vec<(i16, i16)>,
}

pub struct Frontend {
    window: Vec<i16>,
    twiddles: Vec<Complex>,
    halves: Vec<Complex>,
    order: Vec<usize>,
    bands: Vec<Band>,
    gains: [i16; GAIN_TABLE],
    input: [i16; WINDOW],
    used: usize,
    time: [i16; FFT],
    work: [Complex; HALF],
    energy: [i32; SPECTRUM],
    estimate: [u32; CHANNELS],
}

impl Default for Frontend {
    fn default() -> Frontend {
        Frontend::new()
    }
}

impl Frontend {
    pub fn new() -> Frontend {
        let argument = std::f32::consts::PI * 2.0 / WINDOW as f32;
        let window = (0..WINDOW)
            .map(|i| {
                let value = 0.5 - 0.5 * (argument * (i as f32 + 0.5)).cos();
                (value * (1 << WINDOW_BITS) as f32 + 0.5).floor() as i16
            })
            .collect();
        let twiddles = (0..HALF)
            .map(|i| Complex::turn(-2.0 * PI * i as f64 / HALF as f64))
            .collect();
        let halves = (0..HALF / 2)
            .map(|i| Complex::turn(-PI * ((i + 1) as f64 / HALF as f64 + 0.5)))
            .collect();
        let order = (0..HALF)
            .map(|i| ((i & 3) << 6) | ((i >> 2 & 3) << 4) | ((i >> 4 & 3) << 2) | (i >> 6 & 3))
            .collect();
        Frontend {
            window,
            twiddles,
            halves,
            order,
            bands: bands(),
            gains: gains(),
            input: [0; WINDOW],
            used: 0,
            time: [0; FFT],
            work: [Complex::default(); HALF],
            energy: [0; SPECTRUM],
            estimate: [0; CHANNELS],
        }
    }

    pub fn reset(&mut self) {
        self.input.fill(0);
        self.used = 0;
        self.time.fill(0);
        self.work.fill(Complex::default());
        self.energy.fill(0);
        self.estimate.fill(0);
        black_box(&self.input);
        black_box(&self.time);
        black_box(&self.work);
        black_box(&self.energy);
        black_box(&self.estimate);
    }

    pub fn push(&mut self, samples: &mut &[i16]) -> Option<[u16; CHANNELS]> {
        let count = samples.len().min(WINDOW - self.used);
        let (head, tail) = samples.split_at(count);
        self.input[self.used..self.used + count].copy_from_slice(head);
        self.used += count;
        *samples = tail;
        if self.used < WINDOW {
            return None;
        }
        let shift = self.shape();
        self.input.copy_within(STEP.., 0);
        self.used -= STEP;
        self.transform();
        let mut signal = self.accumulate(shift);
        self.reduce_noise(&mut signal);
        Some(std::array::from_fn(|i| {
            let gain = wide(self.estimate[i], &self.gains) as u32;
            let snr = ((u64::from(signal[i]) * u64::from(gain)) >> SNR_SHIFT) as u32;
            logarithm(shrink(snr))
        }))
    }

    fn shape(&mut self) -> u32 {
        let mut peak = 0i16;
        for ((out, &sample), &weight) in self.time.iter_mut().zip(&self.input).zip(&self.window) {
            *out = ((i32::from(sample) * i32::from(weight)) >> WINDOW_BITS) as i16;
            peak = peak.max(out.wrapping_abs());
        }
        let shift = 15 - bits(peak as u32);
        for value in &mut self.time[..WINDOW] {
            *value = ((*value as u16) << shift) as i16;
        }
        self.time[WINDOW..].fill(0);
        shift
    }

    fn transform(&mut self) {
        for (slot, &from) in self.work.iter_mut().zip(&self.order) {
            *slot = Complex {
                r: self.time[2 * from],
                i: self.time[2 * from + 1],
            };
        }
        let mut m = 1;
        while m < HALF {
            let stride = HALF / (4 * m);
            for block in self.work.chunks_exact_mut(4 * m) {
                for k in 0..m {
                    butterfly(block, k, m, stride, &self.twiddles);
                }
            }
            m *= 4;
        }
        let dc = self.work[0].divided(2);
        self.store(0, dc.r.wrapping_add(dc.i), 0);
        self.store(HALF, dc.r.wrapping_sub(dc.i), 0);
        for k in 1..=HALF / 2 {
            let near = self.work[k].divided(2);
            let far = Complex {
                r: self.work[HALF - k].r,
                i: self.work[HALF - k].i.wrapping_neg(),
            }
            .divided(2);
            let sum = near.add(far);
            let turned = near.sub(far).times(self.halves[k - 1]);
            let half = |a: i16, b: i32| ((i32::from(a) + b) >> 1) as i16;
            let (tr, ti) = (i32::from(turned.r), i32::from(turned.i));
            self.store(k, half(sum.r, tr), half(sum.i, ti));
            let mirrored = ((ti - i32::from(sum.i)) >> 1) as i16;
            self.store(HALF - k, half(sum.r, -tr), mirrored);
        }
    }

    fn store(&mut self, bin: usize, r: i16, i: i16) {
        let (r, i) = (i32::from(r), i32::from(i));
        self.energy[bin] = (r * r).wrapping_add(i * i);
    }

    fn accumulate(&self, shift: u32) -> [u32; CHANNELS] {
        let mut signal = [0; CHANNELS];
        let mut carried = 0u64;
        for (i, band) in self.bands.iter().enumerate() {
            let mut total = carried;
            carried = 0;
            let bins = &self.energy[band.start..band.start + band.weights.len()];
            for (&energy, &(weight, rest)) in bins.iter().zip(&band.weights) {
                let energy = i64::from(energy) as u64;
                total = total.wrapping_add((i64::from(weight) as u64).wrapping_mul(energy));
                carried = carried.wrapping_add((i64::from(rest) as u64).wrapping_mul(energy));
            }
            if i > 0 {
                signal[i - 1] = root(total) >> shift;
            }
        }
        signal
    }

    fn reduce_noise(&mut self, signal: &mut [u32; CHANNELS]) {
        for (i, (value, estimate)) in signal.iter_mut().zip(&mut self.estimate).enumerate() {
            let part = if i & 1 == 0 {
                EVEN_SMOOTHING
            } else {
                ODD_SMOOTHING
            };
            let smoothing = fraction(part);
            let scaled = *value << SMOOTHING_BITS;
            *estimate = ((u64::from(scaled) * smoothing
                + u64::from(*estimate) * ((1 << NOISE_BITS) - smoothing))
                >> NOISE_BITS) as u32;
            let left = (scaled - (*estimate).min(scaled)) >> SMOOTHING_BITS;
            let floor = ((u64::from(*value) * fraction(MIN_SIGNAL)) >> NOISE_BITS) as u32;
            *value = left.max(floor);
        }
    }
}

impl Drop for Frontend {
    fn drop(&mut self) {
        self.reset();
    }
}

fn butterfly(block: &mut [Complex], k: usize, m: usize, stride: usize, twiddles: &[Complex]) {
    let first = block[k].divided(4);
    let a = block[k + m].divided(4).times(twiddles[k * stride]);
    let b = block[k + 2 * m].divided(4).times(twiddles[2 * k * stride]);
    let c = block[k + 3 * m].divided(4).times(twiddles[3 * k * stride]);
    let low = first.sub(b);
    let high = first.add(b);
    let sum = a.add(c);
    let difference = a.sub(c);
    block[k] = high.add(sum);
    block[k + 2 * m] = high.sub(sum);
    block[k + m] = Complex {
        r: low.r.wrapping_add(difference.i),
        i: low.i.wrapping_sub(difference.r),
    };
    block[k + 3 * m] = Complex {
        r: low.r.wrapping_sub(difference.i),
        i: low.i.wrapping_add(difference.r),
    };
}

fn bits(value: u32) -> u32 {
    32 - value.leading_zeros()
}

fn fraction(value: f32) -> u64 {
    (value * (1 << NOISE_BITS) as f32) as u64
}

fn root(value: u64) -> u32 {
    let down = value.isqrt();
    let limit = if value >> 32 == 0 {
        0xFFFF
    } else {
        0xFFFF_FFFF
    };
    if value - down * down > down && down != limit {
        (down + 1) as u32
    } else {
        down as u32
    }
}

fn shrink(snr: u32) -> u32 {
    if snr < 2 << SNR_BITS {
        (snr * snr) >> (2 + 2 * SNR_BITS - GAIN_OUTPUT_BITS)
    } else {
        (snr >> (SNR_BITS - GAIN_OUTPUT_BITS)) - (1 << GAIN_OUTPUT_BITS)
    }
}

fn logarithm(value: u32) -> u16 {
    let value = value << CORRECTION_BITS;
    if value <= 1 {
        return 0;
    }
    let whole = bits(value) - 1;
    let rest = i64::from(value) - (1 << whole);
    let part = if whole < 16 {
        rest << (16 - whole)
    } else {
        rest >> (whole - 16)
    };
    let segment = (part >> 9) as usize;
    let low = i64::from(LOG_TABLE[segment]);
    let high = i64::from(LOG_TABLE[segment + 1]);
    let between = ((high - low) * (part - ((segment as i64) << 9))) >> 16;
    let binary = (u64::from(whole) << 16) + (part + low + between) as u64;
    let natural = (LOG_COEFFICIENT * binary + 32_768) >> 16;
    let scaled = ((natural << LOG_SHIFT) + 32_768) >> 16;
    scaled.min(0xFFFF) as u16
}

fn wide(value: u32, table: &[i16; GAIN_TABLE]) -> i16 {
    if value <= 2 {
        return table[value as usize];
    }
    let interval = bits(value);
    let part = if interval < 11 {
        value << (11 - interval)
    } else {
        value >> (interval - 11)
    } & 0x3FF;
    let part = part as i32;
    let at = 4 * interval as usize - 6;
    let mut result = (i32::from(table[at + 2]) * part) >> 5;
    result = result.wrapping_add(i32::from(table[at + 1]) << 5);
    result = result.wrapping_mul(part);
    result = result.wrapping_add(1 << 14) >> 15;
    (result + i32::from(table[at])) as i16
}

fn gains() -> [i16; GAIN_TABLE] {
    let at = |x: u32| {
        let x = x as f32 / (1u32 << (SMOOTHING_BITS - CORRECTION_BITS)) as f32;
        let gain = (1u32 << GAIN_BITS) as f32 * (x + GAIN_OFFSET).powf(-GAIN_STRENGTH);
        if gain > 32_767.0 {
            32_767
        } else {
            (gain + 0.5) as i16
        }
    };
    let mut table = [0; GAIN_TABLE];
    table[0] = at(0);
    table[1] = at(1);
    for interval in 2..=32u32 {
        let x0 = 1u32 << (interval - 1);
        let x1 = x0 + (x0 >> 1);
        let x2 = if interval == 32 {
            x0 + (x0 - 1)
        } else {
            2 * x0
        };
        let y0 = at(x0);
        let first = i32::from(at(x1)) - i32::from(y0);
        let second = i32::from(at(x2)) - i32::from(y0);
        let slope = 4 * first - second;
        let index = 4 * interval as usize - 6;
        table[index] = y0;
        table[index + 1] = slope as i16;
        table[index + 2] = (second - slope) as i16;
    }
    table
}

fn mel(hz: f32) -> f32 {
    1127.0 * f64::from(hz / 700.0).ln_1p() as f32
}

fn bands() -> Vec<Band> {
    let low = mel(LOWER_HZ);
    let spacing = (mel(UPPER_HZ) - low) / BANDS as f32;
    let hz_per_bin = 0.5 * SAMPLE_RATE as f32 / (SPECTRUM as f32 - 1.0);
    let start = (1.5 + LOWER_HZ / hz_per_bin) as usize;
    let quantized = |weight: f32| (weight * (1 << FILTER_BITS) as f32 + 0.5).floor() as i16;
    let mut bin = start;
    let mut below = low;
    let mut bands = Vec::with_capacity(BANDS);
    for channel in 0..BANDS {
        let centre = low + spacing * (channel + 1) as f32;
        let first = bin;
        let mut weights = Vec::new();
        while mel(bin as f32 * hz_per_bin) <= centre {
            let weight = (centre - mel(bin as f32 * hz_per_bin)) / (centre - below);
            weights.push((quantized(weight), quantized(1.0 - weight)));
            bin += 1;
        }
        bands.push(Band {
            start: first,
            weights,
        });
        below = centre;
    }
    assert!(bin < SPECTRUM, "the filter bank leaves the spectrum");
    bands
}

pub fn quantize(features: &[u16; CHANNELS]) -> [i8; CHANNELS] {
    features.map(|value| ((i32::from(value) * 256 + 333) / 666 - 128).clamp(-128, 127) as i8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_rounds_to_the_nearest_integer() {
        for value in 0..100_000u64 {
            assert_eq!(root(value), (value as f64).sqrt().round() as u32, "{value}");
        }
        assert_eq!(root(u64::from(u32::MAX)), 0xFFFF);
        assert_eq!(root(u64::MAX), u32::MAX);
    }

    #[test]
    fn bands_cover_the_spectrum_once() {
        let bands = bands();
        assert_eq!((bands[0].start, bands.len()), (5, BANDS));
        let mut next = 5;
        for band in &bands {
            assert_eq!(band.start, next);
            next += band.weights.len();
        }
        assert_eq!(next, 241);
    }

    #[test]
    fn a_reset_forgets_everything() {
        let noise: Vec<i16> = (0..4800u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 18) as i16)
            .collect();
        let run = |frontend: &mut Frontend| {
            let mut left = &noise[..];
            let mut out = Vec::new();
            while !left.is_empty() {
                out.extend(frontend.push(&mut left));
            }
            out
        };
        let mut frontend = Frontend::new();
        let fresh = run(&mut frontend);
        assert_eq!(fresh.len(), 28);
        assert_ne!(run(&mut frontend), fresh);
        frontend.reset();
        assert_eq!(run(&mut frontend), fresh);
    }
}
