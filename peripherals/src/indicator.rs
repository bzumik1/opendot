use crate::{
    Error, Result,
    ring::{MAX, ModuleState, Rgb, Ring},
    scene::{self, Order, State},
};
use std::{fmt, io, num::NonZeroU8};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Intensity([u32; 3]),
    Brightness(u32),
}

impl Change {
    pub fn attribute(&self) -> &'static str {
        match self {
            Change::Intensity(_) => "multi_intensity",
            Change::Brightness(_) => "brightness",
        }
    }
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Change::Intensity([a, b, c]) => write!(f, "{a} {b} {c}"),
            Change::Brightness(v) => write!(f, "{v}"),
        }
    }
}

pub trait Leds {
    fn available(&self, _baseline: ModuleState, now: ModuleState) -> bool {
        now.dark()
    }

    fn state(&self, module: &str) -> io::Result<ModuleState>;
    fn write(&mut self, module: &str, change: Change) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Shown,
    Released,
}

#[derive(Clone, Copy)]
struct Held {
    baseline: ModuleState,
    last: ModuleState,
    attempted: ModuleState,
    certain: bool,
}

impl Held {
    fn owns(&self, now: &ModuleState) -> bool {
        [self.last.brightness, self.attempted.brightness].contains(&now.brightness)
            && [self.last.intensity, self.attempted.intensity].contains(&now.intensity)
    }
}

pub struct Indicator<L> {
    ring: Ring,
    leds: L,
    ceiling: NonZeroU8,
    order: Order,
    held: Vec<Option<Held>>,
}

impl<L: Leds> Indicator<L> {
    pub fn new(ring: Ring, leds: L, ceiling: NonZeroU8, order: Order) -> Self {
        let held = vec![None; ring.modules.len()];
        Indicator {
            ring,
            leds,
            ceiling,
            order,
            held,
        }
    }

    pub fn leds(&self) -> &L {
        &self.leds
    }

    pub fn leds_mut(&mut self) -> &mut L {
        &mut self.leds
    }

    pub fn show(&mut self, state: &State) -> Result<Outcome> {
        let Some(frame) = scene::frame(state, &self.order) else {
            self.release()?;
            return Ok(Outcome::Released);
        };
        let shown = self
            .check()
            .and_then(|()| (0..frame.len()).try_for_each(|i| self.light(i, frame[i])));
        if let Err(e) = shown {
            let _ = self.release();
            return Err(e);
        }
        Ok(Outcome::Shown)
    }

    pub fn release(&mut self) -> Result<()> {
        let mut first = Ok(());
        for i in 0..self.held.len() {
            let done = self.restore(i);
            if first.is_ok() {
                first = done;
            }
        }
        first
    }

    pub fn refresh(&mut self) -> Result<()> {
        let refreshed = self.rewrite_all();
        if refreshed.is_err() {
            let _ = self.release();
        }
        refreshed
    }

    pub fn probe(&mut self) -> Result<()> {
        self.release()?;
        let probed = self.rewrite_all();
        let released = self.release();
        probed.and(released)
    }

    fn rewrite_all(&mut self) -> Result<()> {
        self.check()?;
        (0..self.held.len()).try_for_each(|i| self.rewrite(i))
    }

    fn rewrite(&mut self, i: usize) -> Result<()> {
        let Some(Held { last, .. }) = self.held[i] else {
            return Ok(());
        };
        self.write(i, Change::Intensity(last.intensity), true)?;
        self.write(i, Change::Brightness(last.brightness), true)?;
        let name = &self.ring.modules[i].name;
        let now = self.state(name)?;
        if now != last {
            return Err(Error::Busy(format!("{name} ({now})")));
        }
        Ok(())
    }

    fn check(&mut self) -> Result<()> {
        let taking = self.held.iter().all(Option::is_none);
        let mut now = Vec::new();
        for (module, held) in self.ring.modules.iter().zip(&self.held) {
            let state = self.state(&module.name)?;
            let ours = match held {
                Some(held) => held.owns(&state),
                None => taking && self.leds.available(module.state, state),
            };
            if !ours {
                return Err(Error::Busy(format!("{} ({state})", module.name)));
            }
            now.push(state);
        }
        if taking {
            self.held = now
                .into_iter()
                .map(|s| {
                    Some(Held {
                        baseline: s,
                        last: s,
                        attempted: s,
                        certain: true,
                    })
                })
                .collect();
        }
        Ok(())
    }

    fn light(&mut self, i: usize, color: Rgb) -> Result<()> {
        let ceiling = u32::from(self.ceiling.get());
        let intensity = self.ring.modules[i]
            .channels
            .map(|c| (u32::from(color.get(c)) * ceiling).div_ceil(MAX));
        self.write(i, Change::Intensity(intensity), false)?;
        if color != Rgb::OFF {
            self.write(i, Change::Brightness(MAX), false)?;
        }
        Ok(())
    }

    fn restore(&mut self, i: usize) -> Result<()> {
        let Some(held) = self.held[i] else {
            return Ok(());
        };
        let now = self.state(&self.ring.modules[i].name)?;
        if held.owns(&now) {
            let force = !held.certain;
            self.held[i] = Some(Held {
                last: now,
                attempted: now,
                ..held
            });
            let level = Change::Brightness(held.baseline.brightness);
            let color = Change::Intensity(held.baseline.intensity);
            let changes = if held.baseline.brightness == 0 {
                [level, color]
            } else {
                [color, level]
            };
            for change in changes {
                self.write(i, change, force)?;
            }
        }
        self.held[i] = None;
        Ok(())
    }

    fn state(&self, module: &str) -> Result<ModuleState> {
        self.leds
            .state(module)
            .map_err(|e| Error::Io(module.into(), e))
    }

    fn write(&mut self, i: usize, change: Change, force: bool) -> Result<()> {
        let Some(held) = self.held[i].as_mut() else {
            return Ok(());
        };
        let mut next = held.last;
        match change {
            Change::Intensity(v) => next.intensity = v,
            Change::Brightness(v) => next.brightness = v,
        }
        if next == held.last && held.certain && !force {
            return Ok(());
        }
        held.attempted = next;
        let name = &self.ring.modules[i].name;
        match self.leds.write(name, change) {
            Ok(()) => {
                held.last = next;
                held.certain = true;
                Ok(())
            }
            Err(e) => {
                held.certain = false;
                Err(Error::Io(format!("{name}/{}", change.attribute()), e))
            }
        }
    }
}
