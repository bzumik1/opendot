use crate::{pcm::Format, timers::Sound};
use std::{
    f64::consts::{PI, SQRT_2},
    time::Duration,
};

pub const FORMAT: Format = Format {
    rate: 48_000,
    channels: 1,
};
pub const CEILING: i16 = 23_197;
const RATE: f64 = 48_000.0;
const HIGH_PASS_HZ: f64 = 100.0;
const SUBNORMAL_GUARD: f64 = 1e-20;
const ATTACK_S: f64 = 0.014;
const RELEASE_S: f64 = 0.06;
const DECAY: f64 = 3.5;
const TAIL_S: f64 = 0.06;
const TAIL_FADE_S: f64 = 0.03;
const PARTIALS: [(f64, f64, f64); 3] = [(1.0, 1.0, 1.0), (2.0, 0.28, 1.8), (3.0, 0.08, 2.9)];
const CUE_PEAK_DB: f64 = -18.0;
const MELODY_PEAK_DB: [f64; 6] = [-24.0, -20.0, -16.0, -12.0, -9.0, -6.0];

#[derive(Clone, Copy)]
struct Note {
    start: f64,
    length: f64,
    frequency: f64,
    gain: f64,
}

const fn note(start: f64, length: f64, frequency: f64, gain: f64) -> Note {
    Note {
        start,
        length,
        frequency,
        gain,
    }
}

const ACK: &[Note] = &[note(0.0, 0.3, 659.26, 1.0), note(0.05, 0.3, 987.77, 0.45)];
const STARTED: &[Note] = &[note(0.0, 0.2, 587.33, 0.8), note(0.11, 0.32, 880.0, 1.0)];
const CANCELLED: &[Note] = &[note(0.0, 0.22, 739.99, 1.0), note(0.14, 0.36, 493.88, 0.8)];
const FINISHED: &[Note] = &[
    note(0.0, 0.9, 440.0, 0.75),
    note(0.3, 0.9, 587.33, 0.85),
    note(0.6, 0.9, 739.99, 0.95),
    note(1.05, 1.0, 659.26, 0.85),
    note(1.35, 1.2, 880.0, 1.0),
    note(1.35, 1.2, 587.33, 0.4),
];

fn score(sound: Sound) -> (&'static [Note], f64) {
    match sound {
        Sound::Ack => (ACK, CUE_PEAK_DB),
        Sound::Started => (STARTED, CUE_PEAK_DB),
        Sound::Cancelled => (CANCELLED, CUE_PEAK_DB),
        Sound::Finished(pass) => {
            let last = MELODY_PEAK_DB.len() - 1;
            let level = usize::try_from(pass).unwrap_or(last).min(last);
            (FINISHED, MELODY_PEAK_DB[level])
        }
    }
}

fn raised_cosine(position: f64) -> f64 {
    if position >= 1.0 {
        1.0
    } else {
        slope(position)
    }
}

#[cold]
fn slope(position: f64) -> f64 {
    0.5 - 0.5 * (PI * position.max(0.0)).cos()
}

struct Partial {
    step: (f64, f64),
    value: (f64, f64),
}

impl Partial {
    fn new(note: Note, (ratio, gain, speed): (f64, f64, f64)) -> Self {
        let frequency = note.frequency * ratio;
        let shrink = (-DECAY * speed / (note.length * RATE)).exp();
        let (sin, cos) = (2.0 * PI * frequency / RATE).sin_cos();
        Self {
            step: (shrink * cos, shrink * sin),
            value: (if frequency < RATE / 2.0 { gain } else { 0.0 }, 0.0),
        }
    }

    fn next(&mut self) -> f64 {
        let (real, imaginary) = self.value;
        let (cos, sin) = self.step;
        self.value = (real * cos - imaginary * sin, real * sin + imaginary * cos);
        imaginary
    }
}

fn add(out: &mut [f64], note: Note) {
    let first = (note.start * RATE) as usize;
    let count = (note.length * RATE) as usize;
    let mut partials = PARTIALS.map(|partial| Partial::new(note, partial));
    for (index, sample) in out.iter_mut().skip(first).take(count).enumerate() {
        let t = index as f64 / RATE;
        let edge = raised_cosine(t / ATTACK_S) * raised_cosine((note.length - t) / RELEASE_S);
        let [first, second, third] = &mut partials;
        *sample += note.gain * edge * (first.next() + second.next() + third.next());
    }
}

fn settled(value: f64) -> f64 {
    if value.is_finite() && value.abs() >= SUBNORMAL_GUARD {
        value
    } else {
        0.0
    }
}

fn high_pass(samples: &mut [f64]) {
    let w = 2.0 * PI * HIGH_PASS_HZ / RATE;
    let (sin, cos) = w.sin_cos();
    let alpha = sin / SQRT_2;
    let a0 = 1.0 + alpha;
    let b0 = (1.0 + cos) / 2.0 / a0;
    let (b1, b2) = (-2.0 * b0, b0);
    let (a1, a2) = (-2.0 * cos / a0, (1.0 - alpha) / a0);
    let (mut first, mut second) = (0.0, 0.0);
    for sample in samples {
        let input = settled(*sample);
        let output = settled(b0 * input + first);
        first = settled(b1 * input - a1 * output + second);
        second = settled(b2 * input - a2 * output);
        *sample = output;
    }
}

fn frames(notes: &[Note]) -> usize {
    let end = notes
        .iter()
        .map(|note| note.start + note.length)
        .fold(0.0, f64::max);
    ((end + TAIL_S) * RATE) as usize
}

fn finish(mut samples: Vec<f64>, peak_db: f64) -> Vec<i16> {
    high_pass(&mut samples);
    let fade = TAIL_FADE_S * RATE;
    for (index, sample) in samples.iter_mut().rev().take(fade as usize).enumerate() {
        *sample *= raised_cosine(index as f64 / fade);
    }
    let highest = samples.iter().fold(0.0, |peak: f64, s| peak.max(s.abs()));
    let ceiling = f64::from(CEILING);
    let target = (10f64.powf(peak_db / 20.0) * f64::from(i16::MAX)).min(ceiling);
    let gain = settled(target / highest);
    samples
        .into_iter()
        .map(|sample| settled(sample * gain).round().clamp(-ceiling, ceiling) as i16)
        .collect()
}

pub fn samples(sound: Sound) -> Vec<i16> {
    let (notes, peak_db) = score(sound);
    let mut out = vec![0.0; frames(notes)];
    for note in notes {
        add(&mut out, *note);
    }
    finish(out, peak_db)
}

pub fn pcm(sound: Sound) -> Vec<u8> {
    samples(sound)
        .into_iter()
        .flat_map(i16::to_le_bytes)
        .collect()
}

pub fn length(sound: Sound) -> Duration {
    Duration::from_secs_f64(frames(score(sound).0) as f64 / RATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSES: u32 = 40;

    fn all() -> Vec<Sound> {
        let mut all = vec![Sound::Ack, Sound::Started, Sound::Cancelled];
        all.extend((0..PASSES).map(Sound::Finished));
        all.push(Sound::Finished(u32::MAX));
        all
    }

    fn peak(samples: &[i16]) -> i16 {
        samples.iter().map(|s| s.saturating_abs()).max().unwrap()
    }

    fn power(samples: &[i16], frequency: f64) -> f64 {
        let coefficient = 2.0 * (2.0 * PI * frequency / RATE).cos();
        let (mut before, mut last) = (0.0, 0.0);
        for sample in samples {
            let next = f64::from(*sample) + coefficient * last - before;
            before = last;
            last = next;
        }
        let power = last * last + before * before - coefficient * last * before;
        power.max(0.0).sqrt() / samples.len() as f64
    }

    fn direct(sound: Sound) -> Vec<i16> {
        let rise = |position: f64| 0.5 - 0.5 * (PI * position.clamp(0.0, 1.0)).cos();
        let (notes, peak_db) = score(sound);
        let mut out = vec![0.0; frames(notes)];
        for note in notes {
            let first = (note.start * RATE) as usize;
            let count = (note.length * RATE) as usize;
            for (index, sample) in out.iter_mut().skip(first).take(count).enumerate() {
                let t = index as f64 / RATE;
                let edge = rise(t / ATTACK_S) * rise((note.length - t) / RELEASE_S);
                let decay = DECAY * t / note.length;
                let tone: f64 = PARTIALS
                    .iter()
                    .filter(|(ratio, _, _)| note.frequency * ratio < RATE / 2.0)
                    .map(|(ratio, gain, speed)| {
                        gain * (-decay * speed).exp()
                            * (2.0 * PI * note.frequency * ratio * t).sin()
                    })
                    .sum();
                *sample += note.gain * edge * tone;
            }
        }
        finish(out, peak_db)
    }

    #[test]
    fn every_sound_has_the_samples_of_the_direct_formula() {
        for sound in all().into_iter().take(9) {
            assert_eq!(samples(sound), direct(sound), "{sound:?}");
        }
    }

    #[test]
    fn the_ceiling_is_three_decibels_below_full_scale() {
        let level = 20.0 * (f64::from(CEILING) / f64::from(i16::MAX)).log10();
        assert!((-3.001..=-3.0).contains(&level), "{level}");
    }

    #[test]
    fn every_sound_stays_below_the_ceiling_without_an_offset() {
        for sound in all() {
            let samples = samples(sound);
            assert!(peak(&samples) <= CEILING, "{sound:?}");
            let sum: i64 = samples.iter().map(|s| i64::from(*s)).sum();
            let mean = sum as f64 / samples.len() as f64;
            assert!(mean.abs() < 0.5, "{sound:?} {mean}");
            assert_eq!((samples[0], *samples.last().unwrap()), (0, 0), "{sound:?}");
        }
    }

    #[test]
    fn no_sound_starts_ends_or_moves_with_a_click() {
        for sound in all() {
            let samples = samples(sound);
            let step = samples
                .windows(2)
                .map(|pair| (i32::from(pair[1]) - i32::from(pair[0])).abs())
                .max()
                .unwrap();
            assert!(step < i32::from(peak(&samples)) / 2, "{sound:?} {step}");
            let edge = usize::try_from(FORMAT.rate / 1000).unwrap();
            let quiet = peak(&samples) / 20;
            assert!(peak(&samples[..edge]) <= quiet, "{sound:?}");
            assert!(peak(&samples[samples.len() - edge..]) <= quiet, "{sound:?}");
        }
    }

    #[test]
    fn nothing_below_the_high_pass_is_left() {
        for sound in [
            Sound::Ack,
            Sound::Started,
            Sound::Cancelled,
            Sound::Finished(5),
        ] {
            let samples = samples(sound);
            let tone = score(sound).0[0].frequency;
            let wanted = power(&samples, tone);
            for low in [5.0, 10.0, 20.0, 35.0, 50.0] {
                let left = power(&samples, low);
                assert!(left < wanted / 100.0, "{sound:?} {low} {left} {wanted}");
            }
        }
    }

    #[test]
    fn the_filter_removes_an_offset_and_halves_the_power_at_its_corner() {
        let mut offset = vec![1.0; 48_000];
        high_pass(&mut offset);
        assert!(offset[24_000..].iter().all(|s| *s == 0.0 || s.abs() < 1e-9));
        for (frequency, low, high) in [(100.0, 0.70, 0.715), (25.0, 0.0, 0.07), (800.0, 0.99, 1.01)]
        {
            let mut tone: Vec<f64> = (0..48_000)
                .map(|index| (2.0 * PI * frequency * f64::from(index) / RATE).sin())
                .collect();
            high_pass(&mut tone);
            let peak = tone[24_000..].iter().fold(0.0, |p: f64, s| p.max(s.abs()));
            assert!((low..high).contains(&peak), "{frequency} {peak}");
        }
    }

    #[test]
    fn the_filter_never_keeps_a_subnormal_or_broken_value() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        for round in 0..200 {
            let mut samples: Vec<f64> = (0..600)
                .map(|index| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    match (round + index) % 11 {
                        0 => f64::NAN,
                        1 => f64::INFINITY,
                        2 => f64::NEG_INFINITY,
                        3 => f64::MIN_POSITIVE / 8.0,
                        4 => 1e300,
                        _ => (state % 2_000_001) as f64 / 1e6 - 1.0,
                    }
                })
                .collect();
            samples.extend(std::iter::repeat_n(0.0, 4000));
            high_pass(&mut samples);
            assert!(samples.iter().all(|s| s.is_finite() && !s.is_subnormal()));
            let bounded = finish(samples, 0.0);
            assert!(peak(&bounded) <= CEILING);
        }
    }

    #[test]
    fn silence_stays_silence() {
        assert!(finish(vec![0.0; 4800], -6.0).iter().all(|s| *s == 0));
        assert!(finish(vec![f64::NAN; 4800], -6.0).iter().all(|s| *s == 0));
        assert!(finish(Vec::new(), -6.0).is_empty());
    }

    #[test]
    fn the_melody_grows_louder_up_to_a_limit() {
        let peaks: Vec<i16> = (0..8)
            .map(|pass| peak(&samples(Sound::Finished(pass))))
            .collect();
        assert!(peaks[..6].windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(peaks[5], peaks[7]);
        assert!(peaks[7] < CEILING);
        assert!(peaks[0] < i16::MAX / 14);
    }

    #[test]
    fn the_same_sound_is_always_the_same_audio_of_the_stated_length() {
        for sound in all().into_iter().take(9) {
            let first = pcm(sound);
            assert_eq!(first, pcm(sound));
            let seconds = first.len() as f64 / 2.0 / RATE;
            assert!((seconds - length(sound).as_secs_f64()).abs() < 1e-6);
        }
        assert!(length(Sound::Finished(0)) < Duration::from_secs(3));
        assert!(length(Sound::Ack) < Duration::from_millis(500));
    }
}
