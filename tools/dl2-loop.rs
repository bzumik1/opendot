#![allow(dead_code, unexpected_cfgs)]

#[cfg(not(feature = "announce"))]
compile_error!("build with --cfg 'feature=\"announce\"'");

use std::{
    io::{self, BufRead, Read},
    process::ExitCode,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

type Console = Box<dyn FnOnce(&mut dyn BufRead) + Send>;

#[path = "../agent/src/alsa.rs"]
mod alsa;
#[path = "../agent/src/alsa_device.rs"]
mod alsa_device;
#[path = "../agent/src/alsa_identity.rs"]
mod alsa_identity;
#[path = "../agent/src/console.rs"]
mod console;
#[path = "../agent/src/dl2.rs"]
mod dl2;
#[path = "loopback-pcm.rs"]
mod loopback;
#[path = "../agent/src/output.rs"]
mod output;
#[path = "../agent/src/pcm.rs"]
mod pcm;
#[path = "../agent/src/proto.rs"]
mod proto;

use alsa::{AlsaSink, Report, Reported, conclude};
use loopback::{BUFFER, CANCEL, Device, wait_for_input};
use output::{Level, Output};
use pcm::{Attenuated, Format, Sink};

const INPUT: Format = Format {
    rate: 48_000,
    channels: 1,
};
const CHUNK: usize = 4_096;

fn level() -> Arc<Output> {
    let output = Arc::new(Output::default());
    output.set_percent(100, "dl2-loop");
    output.set_muted(false, "dl2-loop");
    output
}

fn play() -> Result<(u64, u64), String> {
    let output = level();
    if output.level()
        != (Level {
            percent: 100,
            muted: false,
        })
    {
        return Err("the output level is not 100% unmuted".into());
    }
    let frames = Arc::new(AtomicU64::new(0));
    let errno = Arc::new(Mutex::new(None));
    let report = Arc::new(Mutex::new(Report::default()));
    let device = Device::open(Arc::clone(&frames), Arc::clone(&errno))?;
    let mut player = Attenuated::new(
        dl2::Dl2::new(
            Reported::new(
                AlsaSink::new(device, dl2::FORMAT, BUFFER as u32),
                Arc::clone(&report),
            ),
            Arc::clone(&output),
        ),
        output,
    );
    let result = feed(&mut player);
    drop(player);
    let report = *report.lock().unwrap_or_else(PoisonError::into_inner);
    let errno = *errno.lock().unwrap_or_else(PoisonError::into_inner);
    conclude(result, report, errno, frames.load(Ordering::SeqCst))
}

fn feed(player: &mut impl Sink) -> Result<u64, String> {
    let mut stdin = io::stdin().lock();
    let mut chunk = [0u8; CHUNK];
    let mut total = 0u64;
    player.begin(INPUT);
    loop {
        if CANCEL.load(Ordering::SeqCst) {
            player.discard();
            return Err("cancelled".into());
        }
        match wait_for_input() {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                player.discard();
                return Err(error);
            }
        }
        match stdin.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                total += count as u64;
                if !player.write(&chunk[..count], &CANCEL) {
                    player.discard();
                    return Err("playback failed".into());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                player.discard();
                return Err(format!("stdin failed: {error}"));
            }
        }
    }
    if total == 0 || !total.is_multiple_of(2) {
        player.discard();
        return Err(format!(
            "the input has {total} bytes, expected whole 16-bit samples"
        ));
    }
    if !player.drain(&CANCEL) {
        player.discard();
        return Err("drain failed".into());
    }
    Ok(total)
}

fn run() -> Result<(u64, u64), String> {
    loopback::guard()?;
    loopback::install_handlers()?;
    play()
}

fn main() -> ExitCode {
    if std::env::args_os().count() != 1 {
        eprintln!("usage: dl2-loop < 48000-hz-mono-s16le.raw");
        return ExitCode::from(2);
    }
    match run() {
        Ok((bytes, frames)) => {
            eprintln!("dl2-loop: ok bytes_in={bytes} frames_out={frames}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("dl2-loop: refused: {error}");
            ExitCode::from(1)
        }
    }
}
