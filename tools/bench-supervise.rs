#![allow(unexpected_cfgs)]

#[cfg(any(
    all(bench_test, bench_mute),
    all(bench_sensors, any(bench_test, bench_mute)),
    all(bench_wake, any(bench_test, bench_mute, bench_sensors)),
    all(bench_ring, any(bench_test, bench_mute, bench_sensors, bench_wake))
))]
compile_error!(
    "bench_test, bench_mute, bench_sensors, bench_wake and bench_ring exclude each other"
);

use std::io::{self, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;
const SIGCHLD: i32 = 17;
const SIG_BLOCK: i32 = 0;
const SIG_SETMASK: i32 = 2;
const PR_SET_PDEATHSIG: i32 = 1;
const ESRCH: i32 = 3;
const TIMED_OUT: u8 = 124;
const FAILED: u8 = 125;
const SETTLE: Duration = Duration::from_secs(5);

type SigSet = [u64; 16];

#[repr(C)]
struct Timespec {
    sec: i64,
    nsec: i64,
}

unsafe extern "C" {
    fn prctl(option: i32, ...) -> i32;
    fn getpid() -> i32;
    fn getppid() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn sigprocmask(how: i32, set: *const SigSet, old: *mut SigSet) -> i32;
    fn sigtimedwait(set: *const SigSet, info: *mut u8, timeout: *const Timespec) -> i32;
    #[cfg(bench_test)]
    fn usleep(micros: u32) -> i32;
}

struct Plan {
    program: String,
    args: Vec<String>,
    lifetime: Duration,
    grace: Duration,
    #[cfg(bench_test)]
    race: u32,
}

#[cfg(not(any(bench_test, bench_mute, bench_ring)))]
fn plan() -> Result<Plan, String> {
    if std::env::args_os().len() != 1 {
        return Err("takes no arguments".to_string());
    }
    #[cfg(bench_sensors)]
    let input = ["--sensors", "/sys"];
    #[cfg(not(any(bench_sensors, bench_wake)))]
    let input = ["--voice", "synthetic"];
    #[cfg(bench_wake)]
    let input = [
        "--voice",
        "simulated-ul9",
        "--wake-word",
        "./model",
        "--simulated-speech",
        "./one.pcm",
        "--simulated-speech",
        "./two.pcm",
        "--simulated-speech",
        "./three.pcm",
        "--simulated-speech",
        "./four.pcm",
    ];
    let fixed = [
        "serve",
        "--mac",
        "02:00:00:00:00:01",
        "--listen",
        "127.0.0.1:26053",
    ];
    let key = ["--encryption-key-file", "./key"];
    Ok(Plan {
        program: "./opendot-agent".to_string(),
        args: fixed
            .into_iter()
            .chain(input)
            .chain(key)
            .map(String::from)
            .collect(),
        lifetime: Duration::from_secs(300),
        grace: Duration::from_secs(5),
    })
}

#[cfg(bench_mute)]
fn plan() -> Result<Plan, String> {
    let mut given = std::env::args_os().skip(1);
    let (Some(mode), None) = (given.next(), given.next()) else {
        return Err("takes exactly one argument: quiet or presses".to_string());
    };
    let (source, schedule, seconds) = match mode.to_str() {
        Some("quiet") => (
            "events-once",
            vec!["--samples", "50", "--interval-ms", "100"],
            20,
        ),
        Some("presses") => ("events-presses", Vec::new(), 50),
        _ => return Err("the argument is quiet or presses".to_string()),
    };
    let fixed = ["mute", "--input", "/dev/input/event0", "--source", source];
    Ok(Plan {
        program: "./micprobe".to_string(),
        args: fixed
            .into_iter()
            .chain(schedule)
            .map(String::from)
            .collect(),
        lifetime: Duration::from_secs(seconds),
        grace: Duration::from_secs(5),
    })
}

#[cfg(bench_ring)]
fn plan() -> Result<Plan, String> {
    if std::env::args_os().len() != 1 {
        return Err("takes no arguments".to_string());
    }
    let fixed = ["mute-ring"];
    Ok(Plan {
        program: "./opendot-peripherals".to_string(),
        args: fixed.iter().map(|arg| arg.to_string()).collect(),
        lifetime: Duration::from_secs(75),
        grace: Duration::from_secs(5),
    })
}

#[cfg(bench_test)]
fn plan() -> Result<Plan, String> {
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .map_or(default, |value| value.parse().unwrap())
    };
    Ok(Plan {
        program: std::env::var("BENCH_PROGRAM").unwrap(),
        args: std::env::args().skip(1).collect(),
        lifetime: Duration::from_millis(number("BENCH_LIFETIME_MS", 300_000)),
        grace: Duration::from_millis(number("BENCH_GRACE_MS", 5_000)),
        race: number("BENCH_RACE_MS", 0) as u32,
    })
}

fn say(text: &str) {
    let _ = writeln!(io::stderr(), "bench-supervise: {text}");
}

fn bit(set: &mut SigSet, signal: i32) {
    set[0] |= 1 << (signal - 1);
}

fn send(pid: i32, signal: i32) {
    unsafe {
        kill(pid, signal);
    }
}

fn code(status: std::process::ExitStatus) -> u8 {
    match (status.code(), status.signal()) {
        (Some(code), _) => code as u8,
        (None, Some(signal)) => 128 + signal as u8,
        _ => FAILED,
    }
}

fn run() -> Result<u8, String> {
    let plan = plan()?;
    let me = unsafe { getpid() };

    let mut watched = SigSet::default();
    for signal in [SIGHUP, SIGINT, SIGTERM, SIGCHLD] {
        bit(&mut watched, signal);
    }
    let mut before = SigSet::default();
    if unsafe { sigprocmask(SIG_BLOCK, &watched, &mut before) } != 0 {
        return Err("cannot block the signals".to_string());
    }

    let mut command = Command::new(&plan.program);
    command
        .args(&plan.args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    #[cfg(bench_test)]
    let race = plan.race;
    unsafe {
        command.pre_exec(move || {
            #[cfg(bench_test)]
            if race > 0 {
                usleep(race * 1000);
            }
            if sigprocmask(SIG_SETMASK, &before, std::ptr::null_mut()) != 0 {
                return Err(io::Error::last_os_error());
            }
            if prctl(PR_SET_PDEATHSIG, SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            if getppid() != me {
                return Err(io::Error::from_raw_os_error(ESRCH));
            }
            Ok(())
        });
    }
    let started = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", plan.program))?;
    let pid = child.id() as i32;
    say(&format!(
        "child {pid} of supervisor {me}, lifetime {} s, then TERM, KILL after {} s",
        plan.lifetime.as_secs_f32(),
        plan.grace.as_secs_f32()
    ));

    let mut termed: Option<Instant> = None;
    let mut killed: Option<Instant> = None;
    let mut expired = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                say(&format!("child {pid} reaped: {status}"));
                return Ok(if expired { TIMED_OUT } else { code(status) });
            }
            Ok(None) => {}
            Err(error) => return Err(format!("cannot wait for child {pid}: {error}")),
        }
        let now = Instant::now();
        let next = match (termed, killed) {
            (_, Some(at)) => at + SETTLE,
            (Some(at), None) => at + plan.grace,
            (None, None) => started + plan.lifetime,
        };
        if now >= next {
            match (termed, killed) {
                (_, Some(_)) => {
                    return Err(format!(
                        "child {pid} is not reaped after KILL, helper exits"
                    ));
                }
                (Some(_), None) => {
                    say(&format!("child {pid} is still there, KILL"));
                    send(pid, SIGKILL);
                    killed = Some(now);
                }
                (None, None) => {
                    say(&format!("lifetime over, TERM to child {pid}"));
                    send(pid, SIGTERM);
                    termed = Some(now);
                    expired = true;
                }
            }
            continue;
        }
        let left = next - now;
        let timeout = Timespec {
            sec: left.as_secs() as i64,
            nsec: left.subsec_nanos() as i64,
        };
        let signal = unsafe { sigtimedwait(&watched, std::ptr::null_mut(), &timeout) };
        if matches!(signal, SIGHUP | SIGINT | SIGTERM) && termed.is_none() {
            say(&format!("signal {signal}, TERM to child {pid}"));
            send(pid, SIGTERM);
            termed = Some(Instant::now());
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            say(&error);
            ExitCode::from(FAILED)
        }
    }
}
