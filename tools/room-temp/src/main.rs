use opendot_room_temp::{
    Error, Result,
    calibration::Calibration,
    estimator::{Estimate, Estimator, Input},
    files::{self, Tree},
    sensors::{self, Reading, Sensor, Snapshot},
};
use std::{
    fmt::Write as _,
    fs,
    io::{self, Write},
    process::ExitCode,
    time::{Duration, Instant},
};

const USAGE: &str =
    "usage: opendot-room-temp read|watch|status [--sysfs DIR] [--proc DIR] [--config FILE]
       read|watch: [--loaded yes|no]
       watch: [--interval SECONDS (1..=600, default 60)] [--count N (default 0, endless)]";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Read,
    Watch,
    Status,
}

struct Options {
    command: Command,
    sysfs: String,
    proc: String,
    config: Option<String>,
    loaded: Option<bool>,
    interval: u64,
    count: u64,
}

fn parse_args(args: &[String]) -> Option<Options> {
    let command = match args.first()?.as_str() {
        "read" => Command::Read,
        "watch" => Command::Watch,
        "status" => Command::Status,
        _ => return None,
    };
    let mut options = Options {
        command,
        sysfs: "/sys".into(),
        proc: "/proc".into(),
        config: None,
        loaded: None,
        interval: 60,
        count: 0,
    };
    let mut rest = args[1..].iter();
    while let Some(flag) = rest.next() {
        let value = rest.next()?;
        match flag.as_str() {
            "--sysfs" => options.sysfs = value.clone(),
            "--proc" => options.proc = value.clone(),
            "--config" => options.config = Some(value.clone()),
            "--loaded" if command != Command::Status => {
                options.loaded = Some(match value.as_str() {
                    "yes" => true,
                    "no" => false,
                    _ => return None,
                })
            }
            "--interval" if command == Command::Watch => {
                options.interval = value.parse().ok().filter(|v| (1..=600).contains(v))?
            }
            "--count" if command == Command::Watch => options.count = value.parse().ok()?,
            _ => return None,
        }
    }
    Some(options)
}

fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn num(value: f64, decimals: i32) -> String {
    if !value.is_finite() {
        return "null".into();
    }
    let scale = 10f64.powi(decimals);
    let rounded = (value * scale).round() / scale + 0.0;
    format!("{rounded}")
}

fn celsius(millidegrees: i32) -> String {
    num(f64::from(millidegrees) / 1000.0, 3)
}

fn reading_json(reading: &Result<Reading>) -> String {
    match reading {
        Ok(r) => format!(
            r#"{{"millidegrees":{},"celsius":{}}}"#,
            r.millidegrees,
            celsius(r.millidegrees)
        ),
        Err(e) => format!(r#"{{"error":{}}}"#, json(&e.to_string())),
    }
}

fn sensors_json(snapshot: &Snapshot) -> String {
    let fields: Vec<_> = Sensor::ALL
        .iter()
        .map(|s| format!("{}:{}", json(s.name()), reading_json(snapshot.get(*s))))
        .collect();
    format!("{{{}}}", fields.join(","))
}

fn optional(value: Option<f64>, decimals: i32) -> String {
    value.map_or("null".into(), |v| num(v, decimals))
}

fn gain_error(snapshot: &Snapshot) -> Option<f64> {
    let ntc2 = snapshot.get(Sensor::Ntc2).as_ref().ok()?;
    sensors::adc_gain_error_percent(ntc2.millidegrees)
}

fn line(
    calibration: &Calibration,
    snapshot: &Snapshot,
    uptime: &Result<Duration>,
    estimate: &Result<Estimate>,
) -> String {
    let uptime_s = uptime
        .as_ref()
        .map_or("null".to_string(), |u| u.as_secs().to_string());
    let (room, state, trustworthy, weighted, error) = match estimate {
        Ok(e) => (
            num(e.room, 2),
            json(e.state.name()),
            e.trustworthy(),
            num(e.weighted, 2),
            String::new(),
        ),
        Err(e) => (
            "null".into(),
            "null".into(),
            false,
            "null".into(),
            format!(r#","error":{}"#, json(&e.to_string())),
        ),
    };
    let cpu = optional(
        snapshot
            .cpu
            .as_ref()
            .map(|c| f64::from(c.millidegrees) / 1000.0),
        3,
    );
    format!(
        r#"{{"room_temperature_c":{room},"state":{state},"calibrated":{},"trustworthy":{trustworthy},"weighted_c":{weighted},"offset_c":{},"uptime_s":{uptime_s},"sensors":{},"cpu_c":{cpu},"adc_gain_error_percent":{}{error}}}"#,
        calibration.calibrated,
        num(calibration.offset, 2),
        sensors_json(snapshot),
        optional(gain_error(snapshot), 2),
    )
}

fn read_uptime(proc: &Tree) -> Result<Duration> {
    let text = files::text(proc, "uptime")?;
    let seconds: f64 = text
        .split_whitespace()
        .next()
        .and_then(|f| f.parse().ok())
        .filter(|v: &f64| v.is_finite() && *v >= 0.0)
        .ok_or_else(|| Error::invalid("uptime", format!("unexpected value {text:?}")))?;
    Ok(Duration::from_secs_f64(seconds))
}

fn status_json(calibration: &Calibration, sysfs: &Tree) -> String {
    let inventory: Vec<_> = sensors::inventory(sysfs)
        .iter()
        .map(|(entry, name)| format!(r#"{{"entry":{},"name":{}}}"#, json(entry), json(name)))
        .collect();
    let terms: Vec<_> = calibration
        .terms
        .iter()
        .map(|t| {
            format!(
                r#"{{"sensor":{},"weight":{},"time_constant_s":{}}}"#,
                json(t.sensor.name()),
                num(t.weight, 4),
                num(t.time_constant, 1)
            )
        })
        .collect();
    let presence: Vec<_> = Sensor::ALL
        .iter()
        .map(|s| {
            let body = match sensors::read(sysfs, *s) {
                Ok(r) => format!(r#""present":true,"device":{}"#, json(&r.device)),
                Err(Error::Absent(_)) => r#""present":false"#.to_string(),
                Err(e) => format!(r#""present":true,"error":{}"#, json(&e.to_string())),
            };
            format!("{}:{{{body}}}", json(s.name()))
        })
        .collect();
    let cpu = match sensors::read_cpu(sysfs) {
        Ok(r) => format!(r#"{{"present":true,"device":{}}}"#, json(&r.device)),
        Err(Error::Absent(_)) => r#"{"present":false}"#.to_string(),
        Err(e) => format!(r#"{{"present":true,"error":{}}}"#, json(&e.to_string())),
    };
    format!(
        r#"{{"inventory":[{}],"calibration":{{"calibrated":{},"offset_c":{},"warm_up_s":{},"load_settle_s":{},"smoothing_s":{},"terms":[{}]}},"sensors":{{{}}},"cpu":{cpu}}}"#,
        inventory.join(","),
        calibration.calibrated,
        num(calibration.offset, 2),
        num(calibration.warm_up, 1),
        num(calibration.load_settle, 1),
        num(calibration.smoothing, 1),
        terms.join(","),
        presence.join(","),
    )
}

fn emit(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{text}")?;
    out.flush()
}

fn finish(result: io::Result<()>, ok: bool) -> ExitCode {
    match result {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            eprintln!("opendot-room-temp: stdout: {e}");
            ExitCode::from(1)
        }
        Err(_) => ExitCode::SUCCESS,
        Ok(()) if ok => ExitCode::SUCCESS,
        Ok(()) => ExitCode::from(1),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(options) = parse_args(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let calibration = match &options.config {
        None => Ok(Calibration::default()),
        Some(path) => fs::read_to_string(path)
            .map_err(|e| format!("{path}: {e}"))
            .and_then(|text| Calibration::parse(&text).map_err(|e| format!("{path}: {e}"))),
    };
    let calibration = match calibration {
        Ok(c) => c,
        Err(message) => {
            eprintln!("opendot-room-temp: {message}");
            return ExitCode::from(1);
        }
    };
    let sysfs = Tree::new(&options.sysfs);
    let proc = Tree::new(&options.proc);
    if options.command == Command::Status {
        return finish(emit(&status_json(&calibration, &sysfs)), true);
    }
    let mut estimator = Estimator::new(calibration);
    let mut last: Option<Instant> = None;
    let mut done = 0u64;
    loop {
        let snapshot = Snapshot::take(&sysfs);
        let uptime = read_uptime(&proc);
        let estimate = match &uptime {
            Ok(uptime) => {
                let now = Instant::now();
                let elapsed = last.map_or(Duration::ZERO, |l| now.duration_since(l));
                last = Some(now);
                estimator.update(&Input {
                    snapshot: &snapshot,
                    elapsed,
                    uptime: *uptime,
                    loaded: options.loaded,
                })
            }
            Err(e) => Err(Error::invalid(
                "room temperature",
                format!("cannot read the uptime: {e}"),
            )),
        };
        let text = line(estimator.calibration(), &snapshot, &uptime, &estimate);
        if let Err(e) = emit(&text) {
            return finish(Err(e), true);
        }
        if options.command == Command::Read {
            return finish(Ok(()), estimate.is_ok());
        }
        done += 1;
        if options.count != 0 && done >= options.count {
            return ExitCode::SUCCESS;
        }
        std::thread::sleep(Duration::from_secs(options.interval));
    }
}
