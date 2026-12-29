use crate::api::Outcome;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Disk {
    pub id: String,
    pub name: String,
    pub free: u64,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Silent,
    WrongKey,
    Line(String),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Login {
    pub key: Vec<u8>,
    pub host_key: Vec<u8>,
    pub names: Vec<String>,
}

pub trait Reach: Send + Sync {
    fn report(&self, login: &Login, command: &str) -> Outcome<Answer>;

    fn send(&self, login: &Login, command: &str) -> Outcome<Answer>;
}

pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;

    fn sleep(&self, time: Duration);
}

pub trait Disks: Send + Sync {
    fn list(&self, session: &Path) -> Vec<Disk>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, time: Duration) {
        std::thread::sleep(time);
    }
}
