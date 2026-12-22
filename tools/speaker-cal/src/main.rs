#![forbid(unsafe_code)]
#![deny(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable,
    clippy::unwrap_used
)]

use speaker_cal::{
    fit::{self, MAX_INPUT, Options},
    seal,
};
use std::{
    env,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "speaker-cal prepares and checks speaker profiles. It never plays or records sound.

usage:
  speaker-cal fit MEASUREMENT.csv (--measured | --device-local) [--filters N] [--from HZ] [--to HZ] [--tilt DB_PER_OCTAVE]
  speaker-cal seal DRAFT OUTPUT
  speaker-cal check PROFILE
  speaker-cal response PROFILE [--percent P]
";

enum Fail {
    Usage(String),
    Refused(String),
}

fn refused<T: ToString>(reason: T) -> Fail {
    Fail::Refused(reason.to_string())
}

fn usage(reason: &str) -> Fail {
    Fail::Usage(reason.to_owned())
}

fn out(text: &str) -> Result<(), Fail> {
    io::stdout()
        .lock()
        .write_all(text.as_bytes())
        .map_err(refused)
}

fn number<T: std::str::FromStr>(flag: &str, text: Option<&String>) -> Result<T, Fail> {
    text.and_then(|text| text.parse().ok())
        .ok_or_else(|| Fail::Usage(format!("{flag} needs a number")))
}

fn fit_options(args: &[String]) -> Result<Options, Fail> {
    let mut options = Options::default();
    let mut source = None;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--filters" => options.filters = number(flag, args.next())?,
            "--from" => options.from = number(flag, args.next())?,
            "--to" => options.to = number(flag, args.next())?,
            "--tilt" => options.tilt = number(flag, args.next())?,
            "--measured" | "--device-local" => {
                let local = flag == "--device-local";
                if source.is_some_and(|earlier| earlier != local) {
                    return Err(usage("--measured and --device-local exclude each other"));
                }
                source = Some(local);
            }
            _ => return Err(Fail::Usage(format!("unknown argument {flag}"))),
        }
    }
    options.device_local = source.ok_or_else(|| usage("fit needs --measured or --device-local"))?;
    options.check().map_err(Fail::Usage)?;
    Ok(options)
}

fn fit(args: &[String]) -> Result<(), Fail> {
    let (Some(path), rest) = (args.first(), args.get(1..).unwrap_or_default()) else {
        return Err(usage("fit needs a measurement file"));
    };
    let options = fit_options(rest)?;
    let bytes = seal::read_up_to(Path::new(path), MAX_INPUT + 1).map_err(refused)?;
    let made = fit::make(&bytes, &options).map_err(refused)?;
    let fitted = &made.fitted;
    eprintln!(
        "error before {:.2} dB RMS, after {:.2} dB RMS, {} filters",
        fitted.before,
        fitted.after,
        fitted.filters.len()
    );
    out(&made.draft)
}

fn seal_command(args: &[String]) -> Result<(), Fail> {
    let [draft, output] = args else {
        return Err(usage("seal needs a draft and an output file"));
    };
    let sealed = seal::seal_file(Path::new(draft), Path::new(output)).map_err(refused)?;
    out(&format!(
        "sealed, source {}, sha256 {}\n",
        seal::name(sealed.source),
        sealed.checksum
    ))
}

fn check(args: &[String]) -> Result<(), Fail> {
    let [path] = args else {
        return Err(usage("check needs a profile"));
    };
    let (accepted, lines) = seal::check_file(Path::new(path)).map_err(refused)?;
    out(&format!("{}\n", lines.join("\n")))?;
    if accepted {
        Ok(())
    } else {
        Err(Fail::Refused("the profile is refused".into()))
    }
}

fn response(args: &[String]) -> Result<(), Fail> {
    let (Some(path), rest) = (args.first(), args.get(1..).unwrap_or_default()) else {
        return Err(usage("response needs a profile"));
    };
    let percent = match rest {
        [] => 100,
        [flag, value] if flag == "--percent" => {
            let percent: u8 = number(flag, Some(value))?;
            if !(1..=100).contains(&percent) {
                return Err(usage("--percent must be from 1 to 100"));
            }
            percent
        }
        _ => return Err(usage("response takes only --percent P")),
    };
    let bytes =
        seal::read_up_to(Path::new(path), opendot_speaker_dsp::MAX_BYTES + 1).map_err(refused)?;
    out(&seal::response(&bytes, percent).map_err(refused)?)
}

fn run(args: &[String]) -> Result<(), Fail> {
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("fit") => fit(rest),
        Some("seal") => seal_command(rest),
        Some("check") => check(rest),
        Some("response") => response(rest),
        _ => Err(usage("a command is needed")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail::Refused(reason)) => {
            eprintln!("speaker-cal: {reason}");
            ExitCode::from(1)
        }
        Err(Fail::Usage(reason)) => {
            eprintln!("speaker-cal: {reason}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
