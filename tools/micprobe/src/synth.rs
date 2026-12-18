use crate::frame::{Capture, Layout, Sku, UL9_RATE};
use std::f64::consts::PI;

#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    pub fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }

    pub fn gauss(&mut self) -> f64 {
        (self.uniform() + self.uniform() + self.uniform() + self.uniform()) * 0.75f64.sqrt()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct NearEnd {
    pub dbfs: f64,
    pub start: usize,
    pub len: usize,
    pub mic_delay: [usize; 3],
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub sku: Sku,
    pub frames: usize,
    pub mic_floor_dbfs: f64,
    pub unwired_dbfs: f64,
    pub playback_dbfs: Option<f64>,
    pub echo_db: f64,
    pub echo_lag: [usize; 3],
    pub echo_mic_db: [f64; 3],
    pub near_end: Option<NearEnd>,
    pub ultrasonic: Option<(f64, f64)>,
    pub dropouts: Vec<(usize, usize)>,
    pub slot_rotation: Option<(usize, usize)>,
    pub mute_cut: Option<(usize, usize)>,
    pub seed: u64,
}

pub struct Rendered {
    pub capture: Capture,
    pub echo: Vec<Vec<f64>>,
    pub near: Vec<Vec<f64>>,
}

pub const ECHO_TAPS: [(usize, f64); 4] = [(0, 1.0), (4, 0.3), (11, -0.15), (29, 0.07)];

impl Scene {
    pub fn idle(sku: Sku, seconds: f64) -> Scene {
        Scene {
            sku,
            frames: (seconds * f64::from(UL9_RATE)) as usize,
            mic_floor_dbfs: -60.0,
            unwired_dbfs: -82.0,
            playback_dbfs: None,
            echo_db: -20.0,
            echo_lag: [48, 48, 54],
            echo_mic_db: [0.0, 0.0, -6.0],
            near_end: None,
            ultrasonic: None,
            dropouts: Vec::new(),
            slot_rotation: None,
            mute_cut: None,
            seed: 0x5eed,
        }
    }

    pub fn playback(sku: Sku, seconds: f64) -> Scene {
        Scene {
            playback_dbfs: Some(-20.0),
            ..Scene::idle(sku, seconds)
        }
    }

    pub fn by_name(name: &str, sku: Sku, seconds: f64) -> Option<Scene> {
        let frames = (seconds * f64::from(UL9_RATE)) as usize;
        let s = match name {
            "idle" => Scene::idle(sku, seconds),
            "playback" => Scene::playback(sku, seconds),
            "double-talk" => Scene {
                near_end: Some(NearEnd {
                    dbfs: -40.0,
                    start: frames / 4,
                    len: frames / 2,
                    mic_delay: [3, 0, 6],
                }),
                ..Scene::playback(sku, seconds)
            },
            "dropout" => Scene {
                dropouts: vec![(frames / 2, 960)],
                ..Scene::playback(sku, seconds)
            },
            "slot-shift" => Scene {
                slot_rotation: Some((frames / 2, 1)),
                ..Scene::idle(sku, seconds)
            },
            "mute-cut" => Scene {
                mute_cut: Some((frames / 3, 2 * frames / 3)),
                ..Scene::idle(sku, seconds)
            },
            "ultrasonic" => Scene {
                ultrasonic: Some((30_000.0, -50.0)),
                ..Scene::idle(sku, seconds)
            },
            _ => return None,
        };
        Some(s)
    }
}

fn quantise24(v: f64) -> i32 {
    let s = (v * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
    s << 8
}

fn quantise32(v: f64) -> i32 {
    (v * 2_147_483_648.0)
        .round()
        .clamp(-2_147_483_648.0, 2_147_483_647.0) as i32
}

fn amp(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

pub fn speech_like(rng: &mut Rng, frames: usize, rms_dbfs: f64) -> Vec<f64> {
    let mut lp = 0.0;
    let mut x: Vec<f64> = (0..frames)
        .map(|i| {
            lp = 0.7 * lp + 0.3 * rng.gauss();
            let t = i as f64 / f64::from(UL9_RATE);
            let env = (2.0 * PI * 3.0 * t).sin().abs().powf(0.5) * 0.8 + 0.2;
            lp * env
        })
        .collect();
    let p = x.iter().map(|v| v * v).sum::<f64>() / frames.max(1) as f64;
    let g = if p > 0.0 {
        amp(rms_dbfs) / p.sqrt()
    } else {
        0.0
    };
    x.iter_mut().for_each(|v| *v *= g);
    x
}

pub fn render(scene: &Scene) -> Rendered {
    let layout = Layout::ul9(scene.sku);
    let n = scene.frames;
    let mut rng = Rng::new(scene.seed);
    let reference = scene
        .playback_dbfs
        .map(|db| speech_like(&mut rng, n, db))
        .unwrap_or_else(|| vec![0.0; n]);
    let near_src = scene.near_end.map(|ne| {
        let mut v = vec![0.0; n];
        let burst = speech_like(&mut rng, ne.len, ne.dbfs);
        for (k, b) in burst.iter().enumerate() {
            if ne.start + k < n {
                v[ne.start + k] = *b;
            }
        }
        v
    });

    let mics = layout.mics();
    let mut echo = vec![vec![0.0; n]; mics.len()];
    let mut near = vec![vec![0.0; n]; mics.len()];
    let mut cap = Capture::silent(layout.rate, layout.channels(), n);
    for (k, &ch) in mics.iter().enumerate() {
        let g = amp(scene.echo_db + scene.echo_mic_db[k]);
        for i in 0..n {
            let mut e = 0.0;
            for &(d, h) in &ECHO_TAPS {
                let lag = scene.echo_lag[k] + d;
                if i >= lag {
                    e += h * reference[i - lag];
                }
            }
            e *= g;
            echo[k][i] = e + 0.05 * e * e * e / (g * g).max(1e-12);
            if let (Some(src), Some(ne)) = (&near_src, scene.near_end) {
                let d = ne.mic_delay[k];
                if i >= d {
                    near[k][i] = src[i - d];
                }
            }
            let mut v = rng.gauss() * amp(scene.mic_floor_dbfs) + echo[k][i] + near[k][i];
            if let Some((hz, db)) = scene.ultrasonic {
                v += amp(db)
                    * 2f64.sqrt()
                    * (2.0 * PI * hz * i as f64 / f64::from(layout.rate)).sin();
            }
            cap.channels[ch][i] = quantise24(v);
        }
    }
    for &u in &layout.unwired() {
        for v in &mut cap.channels[u] {
            *v = quantise24(rng.gauss() * amp(scene.unwired_dbfs));
        }
    }
    for &r in &layout.refs() {
        for (v, x) in cap.channels[r].iter_mut().zip(&reference) {
            *v = quantise32(*x);
        }
    }
    if let Some((from, to)) = scene.mute_cut {
        for &m in &mics {
            for v in &mut cap.channels[m][from.min(n)..to.min(n)] {
                *v = 0;
            }
        }
    }
    if let Some((at, shift)) = scene.slot_rotation {
        let slots = layout.converter_slots();
        for i in at.min(n)..n {
            let old: Vec<i32> = slots.iter().map(|&s| cap.channels[s][i]).collect();
            for (k, &s) in slots.iter().enumerate() {
                cap.channels[s][i] = old[(k + shift) % slots.len()];
            }
        }
    }
    for &(start, len) in &scene.dropouts {
        for ch in &mut cap.channels {
            for v in &mut ch[start.min(n)..(start + len).min(n)] {
                *v = 0;
            }
        }
    }
    Rendered {
        capture: cap,
        echo,
        near,
    }
}
