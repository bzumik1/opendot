use crate::{
    indicator::{Change, Leds},
    ring::{MAX, ModuleState, Ring},
};
use std::{collections::BTreeMap, io};

pub struct SimulatedLeds {
    modules: BTreeMap<String, ModuleState>,
    writes: Vec<(String, Change)>,
    failing: Option<(String, u32)>,
    peak: u32,
}

impl SimulatedLeds {
    pub fn new(ring: &Ring) -> Self {
        SimulatedLeds {
            modules: ring
                .modules
                .iter()
                .map(|m| (m.name.clone(), m.state))
                .collect(),
            writes: Vec::new(),
            failing: None,
            peak: 0,
        }
    }

    pub fn fail_writes(&mut self, module: &str, times: u32) {
        self.failing = Some((module.into(), times));
    }

    pub fn set(&mut self, module: &str, state: ModuleState) {
        self.modules.insert(module.into(), state);
    }

    pub fn take_writes(&mut self) -> Vec<(String, Change)> {
        std::mem::take(&mut self.writes)
    }

    pub fn peak(&self) -> u32 {
        self.peak
    }
}

impl Leds for SimulatedLeds {
    fn state(&self, module: &str) -> io::Result<ModuleState> {
        self.modules
            .get(module)
            .copied()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn write(&mut self, module: &str, change: Change) -> io::Result<()> {
        if let Some((name, times)) = &mut self.failing
            && name == module
            && *times > 0
        {
            *times -= 1;
            return Err(io::Error::other("simulated write error"));
        }
        let state = self
            .modules
            .get_mut(module)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        match change {
            Change::Intensity(v) if v.iter().all(|v| *v <= MAX) => state.intensity = v,
            Change::Brightness(v) if v <= MAX => state.brightness = v,
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        for value in state.intensity {
            self.peak = self.peak.max((value * state.brightness).div_ceil(MAX));
        }
        self.writes.push((module.into(), change));
        Ok(())
    }
}
