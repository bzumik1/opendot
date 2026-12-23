use std::error::Error;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use mic_ipc::{CLEAN_SAMPLES, Client, Config, MICS_SAMPLES, Output, REFERENCE_SAMPLES};

pub type Outcome = Result<(), Box<dyn Error>>;

pub const PATIENCE: Duration = Duration::from_secs(30);

pub fn command(program: &Path, args: &[&str]) -> (PathBuf, Vec<OsString>) {
    let runner = std::env::var("MIC_IPC_RUNNER").unwrap_or_default();
    let mut words = runner
        .split_whitespace()
        .map(OsString::from)
        .chain([program.into()])
        .chain(args.iter().map(OsString::from));
    (words.next().unwrap_or_default().into(), words.collect())
}

pub fn config(program: &Path, args: &[&str]) -> Config {
    let (program, args) = command(program, args);
    let mut config = Config::new(program);
    config.args = args;
    config.block_deadline = Duration::from_secs(5);
    config.reset_deadline = Duration::from_secs(5);
    config.start_deadline = Duration::from_secs(10);
    config.retry_min = Duration::from_millis(20);
    config.retry_max = Duration::from_millis(200);
    config
}

pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) -> Outcome {
    let end = Instant::now() + PATIENCE;
    while !done() {
        if Instant::now() > end {
            return Err(format!("timed out waiting until {what}").into());
        }
        sleep(Duration::from_millis(2));
    }
    Ok(())
}

pub fn wait_ready(client: &Client) -> Outcome {
    wait_until("the helper is ready", || client.status().ready)
        .map_err(|error| format!("{error}: {:?}", client.status()).into())
}

pub fn ready_pid(client: &Client) -> Result<u32, Box<dyn Error>> {
    wait_ready(client)?;
    client.status().pid.ok_or_else(|| "no process id".into())
}

pub fn signal(name: &str, pid: u32) -> Outcome {
    let status = Command::new("kill")
        .args(["-s", name, &pid.to_string()])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("kill {name}: {status}").into())
    }
}

pub fn gone(pid: u32) -> bool {
    !Path::new(&format!("/proc/{pid}")).exists()
}

pub struct Audio {
    pub mics: Box<[i32; MICS_SAMPLES]>,
    pub reference: Box<[i32; REFERENCE_SAMPLES]>,
    pub clean: [i16; CLEAN_SAMPLES],
}

impl Audio {
    pub fn silent() -> Self {
        Self {
            mics: Box::new([0; MICS_SAMPLES]),
            reference: Box::new([0; REFERENCE_SAMPLES]),
            clean: [0x5A5A; CLEAN_SAMPLES],
        }
    }

    pub fn send(&mut self, client: &mut Client) -> Output {
        self.clean = [0x5A5A; CLEAN_SAMPLES];
        client.process(&self.mics, Some(&self.reference), &mut self.clean)
    }

    pub fn is_zero(&self) -> bool {
        self.clean.iter().all(|sample| *sample == 0)
    }
}
