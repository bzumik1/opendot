#![allow(dead_code)]

use acoustic_emi_diag::{
    analysis::Channel,
    input::{Format, Layout},
};
use std::{
    f64::consts::TAU,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "acoustic-emi-diag-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub fn file(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, content).unwrap();
        path
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn normal(&mut self) -> f64 {
        (-2.0 * (1.0 - self.unit()).ln()).sqrt() * (TAU * self.unit()).cos()
    }
}

pub fn amplitude(dbfs: f64) -> f64 {
    10f64.powf(dbfs / 20.0)
}

pub fn silence(rate: u32, seconds: f64) -> Vec<f64> {
    vec![0.0; (f64::from(rate) * seconds) as usize]
}

pub fn add_sine(samples: &mut [f64], rate: u32, hertz: f64, dbfs: f64) {
    let peak = amplitude(dbfs);
    for (n, sample) in samples.iter_mut().enumerate() {
        *sample += peak * (TAU * hertz * n as f64 / f64::from(rate)).sin();
    }
}

pub fn sine(rate: u32, seconds: f64, hertz: f64, dbfs: f64) -> Vec<f64> {
    let mut samples = silence(rate, seconds);
    add_sine(&mut samples, rate, hertz, dbfs);
    samples
}

pub fn add_noise(samples: &mut [f64], dbfs: f64, seed: u64) {
    let sigma = amplitude(dbfs) / 2f64.sqrt();
    let mut random = Random(seed);
    for sample in samples {
        *sample += sigma * random.normal();
    }
}

pub fn noise(rate: u32, seconds: f64, dbfs: f64, seed: u64) -> Vec<f64> {
    let mut samples = silence(rate, seconds);
    add_noise(&mut samples, dbfs, seed);
    samples
}

pub fn measure(samples: Vec<f64>, rate: u32) -> Channel {
    let layout = Layout {
        format: Format::Float,
        rate,
        channels: 1,
    };
    Channel::measure(0, samples, layout)
}

pub fn encode(format: Format, value: f64, bytes: &mut Vec<u8>) {
    let scaled = |bits: u32| {
        let full = (1i64 << (bits - 1)) as f64;
        (value * full).round().clamp(-full, full - 1.0) as i32
    };
    match format {
        Format::S16 => bytes.extend((scaled(16) as i16).to_le_bytes()),
        Format::S24Packed => bytes.extend(&scaled(24).to_le_bytes()[..3]),
        Format::S24 => bytes.extend((scaled(24) & 0x00ff_ffff).to_le_bytes()),
        Format::S32 => bytes.extend(scaled(32).to_le_bytes()),
        Format::Float => bytes.extend((value as f32).to_le_bytes()),
    }
}

pub fn interleave(format: Format, channels: &[Vec<f64>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for n in 0..channels[0].len() {
        for channel in channels {
            encode(format, channel[n], &mut bytes);
        }
    }
    bytes
}

pub fn chunk(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut bytes = name.to_vec();
    bytes.extend((content.len() as u32).to_le_bytes());
    bytes.extend(content);
    if content.len() % 2 == 1 {
        bytes.push(0);
    }
    bytes
}

pub fn format_chunk(tag: u16, bits: u16, rate: u32, channels: u16) -> Vec<u8> {
    let frame = channels.wrapping_mul(bits / 8);
    let mut bytes = Vec::new();
    bytes.extend(tag.to_le_bytes());
    bytes.extend(channels.to_le_bytes());
    bytes.extend(rate.to_le_bytes());
    bytes.extend(rate.wrapping_mul(u32::from(frame)).to_le_bytes());
    bytes.extend(frame.to_le_bytes());
    bytes.extend(bits.to_le_bytes());
    bytes
}

pub fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body = chunks.concat();
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((body.len() as u32 + 4).to_le_bytes());
    bytes.extend(b"WAVE");
    bytes.extend(body);
    bytes
}

pub fn wav(format: Format, rate: u32, channels: &[Vec<f64>]) -> Vec<u8> {
    let (tag, bits) = match format {
        Format::S16 => (1, 16),
        Format::S24Packed => (1, 24),
        Format::S24 | Format::S32 => (1, 32),
        Format::Float => (3, 32),
    };
    riff(&[
        chunk(
            b"fmt ",
            &format_chunk(tag, bits, rate, channels.len() as u16),
        ),
        chunk(b"data", &interleave(format, channels)),
    ])
}

#[track_caller]
pub fn near(value: f64, expected: f64, tolerance: f64) {
    assert!(
        (value - expected).abs() <= tolerance,
        "{value} is not {expected} ± {tolerance}"
    );
}

pub fn shown(path: &Path) -> &str {
    path.to_str().unwrap()
}
