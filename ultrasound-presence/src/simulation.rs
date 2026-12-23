use crate::{Conditions, Config, Rate, Session, Status, window::kaiser};
use std::{
    f64::consts::{PI, TAU},
    time::Duration,
};

const SPEED_OF_SOUND: f64 = 343.0;
const TAPS: usize = 64;
const PHASES: usize = 256;
const HISTORY: usize = 1 << 13;
const DIRECT: (f64, f32) = (0.06, 0.05);
const STATIC: [(f64, f32); 4] = [(0.7, 0.004), (1.9, 0.002), (3.1, 0.001), (5.3, 0.000_6)];
const NOISE: f32 = 1.0e-5;
const TALK: f32 = 0.03;
const WEAK: f32 = 0.1;
const HUM: f32 = 1.0e-4;
const STEP: u32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    Still,
    Walk,
    Fan,
    Speech,
    Shout,
    Hiss,
    Music,
    Deaf,
    Faint,
}

impl Scene {
    pub const ALL: [(&'static str, Self); 9] = [
        ("still", Self::Still),
        ("walk", Self::Walk),
        ("fan", Self::Fan),
        ("speech", Self::Speech),
        ("shout", Self::Shout),
        ("hiss", Self::Hiss),
        ("music", Self::Music),
        ("deaf", Self::Deaf),
        ("faint", Self::Faint),
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, scene)| *scene)
    }
}

#[derive(Clone, Debug)]
pub struct Room<const C: usize> {
    rate: f64,
    scene: Scene,
    echo: f32,
    speed: f64,
    table: Vec<[f32; TAPS]>,
    history: Vec<f32>,
    at: usize,
    frames: u64,
    seed: u64,
    hiss: f32,
}

impl<const C: usize> Room<C> {
    pub fn new(rate: Rate, seed: u64) -> Self {
        let table = (0..=PHASES)
            .map(|phase| {
                let fraction = phase as f64 / PHASES as f64;
                std::array::from_fn(|tap| {
                    let x = tap as f64 - (TAPS / 2) as f64 - fraction;
                    let sinc = if x == 0.0 {
                        1.0
                    } else {
                        (PI * x).sin() / (PI * x)
                    };
                    let edge = (tap as f64 - fraction) / TAPS as f64;
                    let shape = kaiser((edge * 65_536.0) as usize, 65_537, 6.0);
                    (sinc * shape) as f32
                })
            })
            .collect();
        Self {
            rate: f64::from(rate.hz()),
            scene: Scene::Still,
            echo: 0.001,
            speed: 0.8,
            table,
            history: vec![0.0; HISTORY],
            at: 0,
            frames: 0,
            seed: seed | 1,
            hiss: 0.0,
        }
    }

    pub fn set(&mut self, scene: Scene) {
        self.scene = scene;
    }

    pub fn walker(&mut self, echo: f32, speed: f64) {
        self.echo = echo;
        self.speed = speed;
    }

    pub fn hear(&mut self, emitted: &[f32], heard: &mut [[f32; C]]) {
        for (sample, frame) in emitted.iter().zip(heard) {
            self.history[self.at] = *sample;
            let time = self.frames as f64 / self.rate;
            let shared = self.shared(time);
            *frame = std::array::from_fn(|mic| self.microphone(mic, time) + shared);
            self.at = (self.at + 1) % HISTORY;
            self.frames += 1;
        }
    }

    fn microphone(&mut self, mic: usize, time: f64) -> f32 {
        let mut sum = NOISE * self.noise();
        if self.scene == Scene::Deaf {
            return sum;
        }
        let offset = 0.021 * mic as f64;
        let (path, mut gain) = DIRECT;
        if self.scene == Scene::Faint {
            gain *= WEAK;
        }
        let mut direct = gain * self.delayed(path + offset);
        if self.scene == Scene::Music {
            direct *= 1.0 + 0.02 * bass(time) as f32;
        }
        sum += direct;
        for (path, gain) in STATIC {
            sum += gain * self.delayed(path + offset * 0.7);
        }
        match self.scene {
            Scene::Walk => {
                let path = 2.0 * walk(time, self.speed);
                sum += self.echo * self.delayed(path + offset * 0.4);
                let limb = 0.18 * (TAU * 1.8 * time).sin();
                sum += 0.3 * self.echo * self.delayed(path + limb + offset * 0.4);
            }
            Scene::Fan => {
                for blade in 0..3 {
                    let angle = TAU * (2.0 * time + f64::from(blade) / 3.0);
                    let path = 3.0 + 0.24 * angle.sin();
                    let gain = 0.001 * (0.6 + 0.4 * angle.cos()) as f32;
                    sum += gain * self.delayed(path + offset * 0.5);
                }
            }
            _ => {}
        }
        sum
    }

    fn shared(&mut self, time: f64) -> f32 {
        match self.scene {
            Scene::Speech | Scene::Shout => {
                let noise = self.noise();
                let bright = noise - self.hiss;
                self.hiss = noise;
                let syllable = (TAU * 3.1 * time).sin().max(0.0);
                let consonant = (TAU * 3.1 * time + 2.6).sin().max(0.0).powi(4);
                let glide = 0.7;
                let pitch = 125.0 + 20.0 * (TAU * glide * time).sin();
                let turns = 125.0 * time - 20.0 / (TAU * glide) * (TAU * glide * time).cos();
                let mut voice = 0.0;
                for harmonic in 1..=24 {
                    let hz = pitch * f64::from(harmonic);
                    let formant = 1.0 / (1.0 + ((hz - 600.0) / 500.0).powi(2));
                    voice += formant * (TAU * f64::from(harmonic) * turns).sin();
                }
                let near = if self.scene == Scene::Shout {
                    1.0
                } else {
                    TALK
                };
                near * ((0.05 * syllable * voice) as f32 + 0.002 * consonant as f32 * bright)
            }
            Scene::Hiss => {
                let burst = (TAU * 0.6 * time).sin().max(0.0) as f32;
                0.000_5 * burst * self.noise()
            }
            Scene::Music => (0.2 * bass(time)) as f32,
            Scene::Still | Scene::Walk | Scene::Fan | Scene::Deaf => 0.0,
            Scene::Faint => HUM * self.noise(),
        }
    }

    fn delayed(&self, path: f64) -> f32 {
        let delay = path / SPEED_OF_SOUND * self.rate + (TAPS / 2) as f64;
        let whole = delay.floor();
        let phase = (delay - whole) * PHASES as f64;
        let index = phase as usize;
        let blend = (phase - index as f64) as f32;
        let (low, high) = (&self.table[index], &self.table[index + 1]);
        let start = self.at + HISTORY + TAPS / 2 - whole as usize;
        let mut sum = 0.0;
        for tap in 0..TAPS {
            let weight = low[tap] + (high[tap] - low[tap]) * blend;
            sum += weight * self.history[(start - tap) % HISTORY];
        }
        sum
    }

    fn noise(&mut self) -> f32 {
        let mut sum = 0.0;
        for _ in 0..4 {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 7;
            self.seed ^= self.seed << 17;
            sum += (self.seed >> 40) as f32 / (1u64 << 23) as f32 - 1.0;
        }
        sum * 0.866
    }
}

#[derive(Clone, Debug)]
pub struct Bench {
    session: Session<3>,
    room: Room<3>,
    emitted: Vec<f32>,
    heard: Vec<[f32; 3]>,
    steps: u32,
}

impl Bench {
    pub const STEP: Duration = Duration::from_millis(1_000 / STEP as u64);

    pub fn new(config: &Config, seed: u64) -> Self {
        let frames = (config.rate().hz() / STEP) as usize;
        Self {
            session: Session::new(config),
            room: Room::new(config.rate(), seed),
            emitted: vec![0.0; frames],
            heard: vec![[0.0; 3]; frames],
            steps: 0,
        }
    }

    pub fn set(&mut self, scene: Scene) {
        self.room.set(scene);
    }

    pub fn step(&mut self, conditions: &Conditions, bad_sample: bool) -> Status {
        let now = Self::STEP * self.steps;
        self.steps = self.steps.saturating_add(1);
        self.session.update(now, conditions);
        self.session.render(now, &mut self.emitted);
        self.room.hear(&self.emitted, &mut self.heard);
        if bad_sample && let Some(frame) = self.heard.first_mut() {
            frame[1] = f32::NAN;
        }
        self.session.capture(now + Self::STEP, &self.heard);
        self.session.status()
    }

    pub fn emitted(&self) -> &[f32] {
        &self.emitted
    }
}

fn walk(time: f64, speed: f64) -> f64 {
    let span = 2.5;
    let turn = (time * speed / span) % 2.0;
    1.2 + span * if turn < 1.0 { turn } else { 2.0 - turn }
}

fn bass(time: f64) -> f64 {
    (TAU * 61.0 * time).sin() + 0.7 * (TAU * 97.0 * time).sin() + 0.4 * (TAU * 183.0 * time).sin()
}
