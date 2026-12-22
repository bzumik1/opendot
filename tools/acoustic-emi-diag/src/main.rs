#![forbid(unsafe_code)]

use acoustic_emi_diag::{
    amp::{Controls, Heat, MAX_TEXT, Verdict, verdict},
    analysis::channels,
    input::{Capture, Format, Layout},
    output::Report,
};
use std::{
    collections::HashSet,
    env, fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "\
Usage: acoustic-emi-diag CAPTURE [OPTION]...

Measure the noise floor, mains hum, impulses, DC offset and clipping of a
recorded capture (WAV, or raw samples with --raw). Works on files only.

  --raw FORMAT          raw samples: S16_LE, S24_3LE, S24_LE, S32_LE or FLOAT_LE
  --rate HZ             rate of the raw samples
  --channels N          channels of the raw samples
  --channel N           look only at this channel, counted from 0
  --baseline CAPTURE    a capture of the same layout to compare with
  --sensitivity DBFS    level of a 94 dB SPL, 1 kHz tone, for an estimate in dBA
  --amp-controls FILE   output of `od-alsactl get` for the MAX98396 controls
  --telemetry FILE      output of `opendot-peripherals telemetry`
  --json                print one JSON object
  --report FILE         write the noise floor of the one channel for the agent
  --captured-at TIME    when the capture was made, in seconds since 1970

Exit code 1: a MAX98396 setting is outside the limits. 2: an error.
";

#[derive(Default)]
struct Options {
    capture: Option<PathBuf>,
    raw: Option<Format>,
    rate: Option<u32>,
    channels: Option<u16>,
    channel: Option<u16>,
    baseline: Option<PathBuf>,
    sensitivity: Option<f64>,
    amp_controls: Option<PathBuf>,
    telemetry: Option<PathBuf>,
    json: bool,
    report: Option<PathBuf>,
    captured_at: Option<u64>,
}

fn parse(arguments: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut seen = HashSet::new();
    let mut arguments = arguments;
    while let Some(name) = arguments.next() {
        if !name.starts_with("--") {
            if options.capture.replace(name.into()).is_some() {
                return Err("only one capture can be given".into());
            }
            continue;
        }
        if !seen.insert(name.clone()) {
            return Err(format!("{name} is given twice"));
        }
        if name == "--json" {
            options.json = true;
            continue;
        }
        let mut value = || {
            arguments
                .next()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        fn number<T: std::str::FromStr>(name: &str, value: String) -> Result<Option<T>, String> {
            value
                .parse()
                .map(Some)
                .map_err(|_| format!("{name} has a wrong value"))
        }
        match name.as_str() {
            "--raw" => {
                let format = Format::parse(&value()?).ok_or("--raw has an unknown format")?;
                options.raw = Some(format);
            }
            "--rate" => options.rate = number(&name, value()?)?,
            "--channels" => options.channels = number(&name, value()?)?,
            "--channel" => options.channel = number(&name, value()?)?,
            "--baseline" => options.baseline = Some(value()?.into()),
            "--sensitivity" => options.sensitivity = number(&name, value()?)?,
            "--amp-controls" => options.amp_controls = Some(value()?.into()),
            "--telemetry" => options.telemetry = Some(value()?.into()),
            "--report" => options.report = Some(value()?.into()),
            "--captured-at" => options.captured_at = number(&name, value()?)?,
            _ => return Err(format!("unknown option {name}")),
        }
    }
    if options
        .sensitivity
        .is_some_and(|level| !(-120.0..=0.0).contains(&level))
    {
        return Err("--sensitivity must be -120 to 0 dBFS".into());
    }
    if options.report.is_some() != options.captured_at.is_some() {
        return Err("--report and --captured-at need each other".into());
    }
    Ok(options)
}

fn layout(options: &Options) -> Result<Option<Layout>, String> {
    match (options.raw, options.rate, options.channels) {
        (Some(format), Some(rate), Some(channels)) => Ok(Some(Layout {
            format,
            rate,
            channels,
        })),
        (None, None, None) => Ok(None),
        _ => Err("--raw, --rate and --channels need each other".into()),
    }
}

fn text(path: &Path, what: &str) -> Result<String, String> {
    let fail = |e: std::io::Error| format!("cannot read the {what}: {}", e.kind());
    if !fs::metadata(path).map_err(fail)?.is_file() {
        return Err(format!("the {what} are not in a regular file"));
    }
    let mut text = String::new();
    fs::File::open(path)
        .map_err(fail)?
        .take(MAX_TEXT + 1)
        .read_to_string(&mut text)
        .map_err(fail)?;
    if text.len() as u64 > MAX_TEXT {
        return Err(format!("the file with the {what} is too large"));
    }
    Ok(text)
}

fn store(path: &Path, text: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("cannot write the report: {}", e.kind());
    let mut name = path
        .file_name()
        .ok_or("the report needs a file name")?
        .to_owned();
    name.push(".new");
    let staged = path.with_file_name(name);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => {
                "an unfinished report ending in .new is in the way, delete it first".into()
            }
            _ => fail(e),
        })?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&staged, path))
        .map_err(|e| {
            let _ = fs::remove_file(&staged);
            fail(e)
        })
}

fn run(options: &Options) -> Result<ExitCode, String> {
    let path = options
        .capture
        .as_ref()
        .ok_or("no capture given, see --help")?;
    let raw = layout(options)?;
    let controls = options
        .amp_controls
        .as_ref()
        .map(|path| Ok::<_, String>(Controls::parse(&text(path, "amplifier controls")?)?))
        .transpose()?;
    let heat = options
        .telemetry
        .as_ref()
        .map(|path| Ok::<_, String>(Heat::parse(&text(path, "telemetry values")?)?))
        .transpose()?;
    let open = |path: &Path| Capture::open(path, raw).map_err(|e| e.to_string());
    let capture = open(path)?;
    let baseline = options.baseline.as_deref().map(open).transpose()?;
    if baseline
        .as_ref()
        .is_some_and(|b| b.layout != capture.layout)
    {
        return Err("the baseline has another format, rate or number of channels".into());
    }
    let measure = |capture: &Capture| channels(capture, options.channel).map_err(|e| e.to_string());
    let report = Report {
        layout: capture.layout,
        frames: capture.frames,
        sensitivity: options.sensitivity,
        channels: measure(&capture)?,
        baseline: baseline.as_ref().map(measure).transpose()?,
        controls,
        heat,
    };
    if let (Some(path), Some(time)) = (&options.report, options.captured_at) {
        store(path, &report.agent_report(time)?)?;
    }
    let output = if options.json {
        report.json()
    } else {
        report.human()
    };
    std::io::stdout()
        .write_all(output.as_bytes())
        .map_err(|e| format!("cannot print the result: {}", e.kind()))?;
    Ok(
        if verdict(report.controls.as_ref()) == Verdict::OutsideLimits {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        },
    )
}

fn main() -> ExitCode {
    let arguments: Result<Vec<String>, _> = env::args_os()
        .skip(1)
        .map(|argument| argument.into_string())
        .collect();
    let Ok(arguments) = arguments else {
        eprintln!("acoustic-emi-diag: an argument is not UTF-8");
        return ExitCode::from(2);
    };
    if arguments.iter().any(|a| a == "--help") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match parse(arguments.into_iter()).and_then(|options| run(&options)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("acoustic-emi-diag: {error}");
            ExitCode::from(2)
        }
    }
}
