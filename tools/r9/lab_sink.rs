use crate::{
    alsa::{EPIPE, Pcm, State},
    output::Output,
    speaker::{Board, Ceiling, DEFAULT_CEILING, Opening, Speaker},
    speaker_cli::flat,
    speaker_tone::Tone,
};
use std::{collections::VecDeque, sync::Arc, thread, time::Duration};

const BUFFER: u64 = 7_680;

pub fn number(name: &str, usual: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(usual)
}

fn clock() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

pub struct LabPcm {
    state: State,
    began: Option<f64>,
    written: u64,
    rate: f64,
    window: VecDeque<i16>,
    window_at: u64,
    span: usize,
}

impl LabPcm {
    fn new() -> Self {
        Self {
            state: State::Setup,
            began: None,
            written: 0,
            rate: 96_000.0 * (1.0 + number("LAB_PPM", 0) as f64 / 1e6),
            window: VecDeque::new(),
            window_at: 0,
            span: number("LAB_WINDOW", 9_600) as usize,
        }
    }

    fn played(&self) -> u64 {
        self.began.map_or(0, |began| {
            ((clock().as_secs_f64() - began) * self.rate) as u64
        })
    }

    fn update(&mut self) {
        if self.state == State::Running && self.played() >= self.written {
            let late = self.played() - self.written;
            eprintln!("lab: xrun {:.1}", late as f64 / 96.0);
            self.state = State::Xrun;
        }
        if self.state == State::Draining && self.played() >= self.written {
            self.state = State::Setup;
        }
    }

    fn report(&mut self, all: bool) {
        while self.window.len() >= self.span || all && self.window.len() > 960 {
            let count = self.window.len().min(self.span);
            let part: Vec<f64> = self.window.drain(..count).map(f64::from).collect();
            let peak = part
                .iter()
                .fold(0.0_f64, |peak, value| peak.max(value.abs()));
            let floor = peak * 0.2;
            let mut low = false;
            let mut times = Vec::new();
            let mut last = 0.0;
            for (index, pair) in part.windows(2).enumerate() {
                if pair[0] < -floor {
                    low = true;
                }
                if pair[0] < 0.0 && pair[1] >= 0.0 {
                    last = index as f64 + pair[0] / (pair[0] - pair[1]);
                }
                if low && pair[1] > floor {
                    times.push(last);
                    low = false;
                }
            }
            let pitch = match times.as_slice() {
                [first, .., end] if end > first => {
                    96_000.0 * (times.len() - 1) as f64 / (end - first)
                }
                _ => 0.0,
            };
            let at = self.began.unwrap_or_else(|| clock().as_secs_f64())
                + self.window_at as f64 / self.rate;
            eprintln!("lab: w {at:.4} {pitch:.2} {peak:.0} {count}");
            self.window_at += count as u64;
        }
    }
}

impl Pcm for LabPcm {
    fn prepare(&mut self) -> Result<(), i32> {
        *self = Self::new();
        self.state = State::Prepared;
        Ok(())
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
        self.update();
        if self.state == State::Xrun {
            return Err(EPIPE);
        }
        let room = BUFFER - (self.written - self.played().min(self.written));
        let frames = room.min((pcm.len() / 4) as u64) as usize;
        for frame in pcm[..frames * 4].as_chunks::<4>().0 {
            self.window
                .push_back(i16::from_le_bytes([frame[0], frame[1]]));
        }
        self.written += frames as u64;
        if self.state == State::Prepared && self.written >= BUFFER {
            self.state = State::Running;
            self.began = Some(clock().as_secs_f64());
        }
        self.report(false);
        Ok(frames)
    }

    fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
        thread::sleep(limit.min(Duration::from_millis(10)));
        self.update();
        if self.state == State::Xrun {
            Err(EPIPE)
        } else {
            Ok(true)
        }
    }

    fn queued(&mut self) -> Result<u64, i32> {
        Ok(self.written.saturating_sub(self.played()))
    }

    fn state(&mut self) -> State {
        self.update();
        self.state
    }

    fn drain(&mut self) -> Result<(), i32> {
        self.update();
        if self.state == State::Xrun {
            return Err(EPIPE);
        }
        self.began.get_or_insert_with(|| clock().as_secs_f64());
        self.state = State::Draining;
        self.report(true);
        Ok(())
    }

    fn halt(&mut self) -> Result<(), i32> {
        self.report(true);
        eprintln!("lab: halt {:.4}", clock().as_secs_f64());
        self.state = State::Setup;
        self.began = None;
        Ok(())
    }

    fn now(&mut self) -> Duration {
        clock()
    }

    fn sleep(&mut self, span: Duration) {
        thread::sleep(span);
    }
}

pub struct LabBoard;

impl Board for LabBoard {
    type Pcm = LabPcm;

    fn verify(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn disarm(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn arm(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn open(&mut self) -> Result<LabPcm, Opening> {
        Ok(LabPcm::new())
    }

    fn close(&mut self, _: LabPcm) -> Result<(), String> {
        Ok(())
    }

    fn fault(&mut self) -> bool {
        false
    }

    fn off(&mut self) -> bool {
        true
    }

    fn silence(&mut self) -> Result<(), String> {
        Ok(())
    }
}

pub fn speaker(output: &Arc<Output>) -> Result<Speaker<LabBoard, Tone>, String> {
    let ceiling = Ceiling::new(DEFAULT_CEILING)?;
    let tone = Tone::new(flat(), ceiling, Arc::clone(output), Box::new(|| None))?;
    Speaker::new(LabBoard, tone)
}
