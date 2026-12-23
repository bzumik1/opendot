use opendot_accel::{
    Error, accel,
    files::Tree,
    json,
    watch::{self, Options},
};
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

const USAGE: &str = "usage: opendot-accel [--root DIR] read|status|watch-tap [--count N] [--timeout SECONDS] [--debounce-ms N]";

enum Failure {
    Usage(String),
    Error(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Failure::Error(error)
    }
}

enum Command {
    Read,
    Status,
    Watch {
        options: Options,
        timeout: Option<Duration>,
    },
}

fn usage(reason: impl Into<String>) -> Failure {
    Failure::Usage(format!("{}; {USAGE}", reason.into()))
}

fn value<'a>(args: &mut impl Iterator<Item = &'a String>, flag: &str) -> Result<&'a str, Failure> {
    args.next()
        .map(String::as_str)
        .ok_or_else(|| usage(format!("{flag} needs a value")))
}

fn parse(args: &[String]) -> Result<(PathBuf, Command), Failure> {
    let mut args = args.iter();
    let mut root = PathBuf::from("/");
    let mut command = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => root = value(&mut args, arg)?.into(),
            "read" | "status" | "watch-tap" => {
                command = Some(arg.as_str());
                break;
            }
            other => return Err(usage(format!("unknown argument {other:?}"))),
        }
    }
    let command = match command {
        Some("read") => Command::Read,
        Some("status") => Command::Status,
        Some(_) => {
            let mut options = Options::default();
            let mut timeout = None;
            while let Some(arg) = args.next() {
                if !["--count", "--debounce-ms", "--timeout"].contains(&arg.as_str()) {
                    return Err(usage(format!("unknown argument {arg:?}")));
                }
                let text = value(&mut args, arg)?;
                let number = || -> Result<u64, Failure> {
                    text.parse()
                        .map_err(|_| usage(format!("{arg} needs a whole number")))
                };
                match arg.as_str() {
                    "--count" => match number()? {
                        0 => return Err(usage("--count must be at least 1")),
                        n => options.count = Some(n),
                    },
                    "--debounce-ms" => options.debounce = Duration::from_millis(number()?),
                    _ => {
                        timeout = Some(
                            text.parse::<f64>()
                                .ok()
                                .and_then(|s| Duration::try_from_secs_f64(s).ok())
                                .ok_or_else(|| usage("--timeout needs a number of seconds"))?,
                        );
                    }
                }
            }
            Command::Watch { options, timeout }
        }
        None => return Err(usage("missing command")),
    };
    if let Some(extra) = args.next() {
        return Err(usage(format!("unexpected argument {extra:?}")));
    }
    Ok((root, command))
}

fn out(text: &str) -> Result<(), Failure> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{text}")
        .and_then(|()| stdout.flush())
        .map_err(|e| Failure::Error(Error::Io("stdout".into(), e)))
}

#[cfg(target_os = "linux")]
fn watch(
    root: &std::path::Path,
    options: Options,
    timeout: Option<Duration>,
) -> Result<(), Failure> {
    let tree = Tree::new(root.join("sys"));
    let found = accel::discover(&tree)?;
    let node = root.join("dev").join(&found.device);
    let mut stdout = io::stdout().lock();
    watch::run(
        &tree,
        &tree,
        &found.device,
        || opendot_accel::kernel::Reader::open(&node, timeout),
        &mut stdout,
        &options,
    )?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn watch(_: &std::path::Path, _: Options, _: Option<Duration>) -> Result<(), Failure> {
    Err(Failure::Error(Error::Unsupported))
}

fn execute(args: &[String]) -> Result<(), Failure> {
    let (root, command) = parse(args)?;
    let tree = Tree::new(root.join("sys"));
    match command {
        Command::Read => out(&json::reading(&accel::read(&tree)?)),
        Command::Status => match accel::status(&tree) {
            Ok(status) => out(&json::status(&status)),
            Err(e @ Error::Absent) => out(&json::not_present("absent", &e.to_string())),
            Err(e @ Error::Unbound { .. }) => out(&json::not_present("unbound", &e.to_string())),
            Err(e) => Err(e.into()),
        },
        Command::Watch { options, timeout } => watch(&root, options, timeout),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (kind, message, code) = match execute(&args) {
        Ok(()) => return ExitCode::SUCCESS,
        Err(Failure::Usage(message)) => ("usage", message, 2),
        Err(Failure::Error(e)) => match e {
            Error::Absent | Error::Unbound { .. } | Error::Unsupported => {
                (e.kind(), e.to_string(), 3)
            }
            _ => (e.kind(), e.to_string(), 1),
        },
    };
    let _ = writeln!(io::stderr(), "{}", json::error(kind, &message));
    ExitCode::from(code)
}
