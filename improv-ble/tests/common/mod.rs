#![allow(dead_code)]

pub mod panel;
pub mod phone;
pub mod radio;

use std::{env, ffi::OsStr, process::Command, time::Duration};

pub fn frame(command: u8, payload: &[u8]) -> Vec<u8> {
    let mut data = vec![command, payload.len() as u8];
    data.extend_from_slice(payload);
    data.push(data.iter().fold(0, |sum: u8, b| sum.wrapping_add(*b)));
    data
}

pub fn wifi(ssid: &[u8], passphrase: &[u8]) -> Vec<u8> {
    let mut payload = vec![ssid.len() as u8];
    payload.extend_from_slice(ssid);
    payload.push(passphrase.len() as u8);
    payload.extend_from_slice(passphrase);
    frame(1, &payload)
}

pub fn program(path: impl AsRef<OsStr>) -> Command {
    match env::var_os("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER") {
        Some(runner) if cfg!(target_arch = "aarch64") => {
            let mut command = Command::new(runner);
            command.arg(path);
            command
        }
        _ => Command::new(path),
    }
}

pub fn millis(n: u64) -> Duration {
    Duration::from_millis(n)
}

pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|part| part == needle)
}

pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    pub fn bytes(&mut self, limit: usize) -> Vec<u8> {
        let len = self.below(limit + 1);
        (0..len).map(|_| self.next() as u8).collect()
    }
}
