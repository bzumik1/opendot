use opendot_datastore::{ENTRIES, Saved, Store, prepare, skip, wipe, writable};
use std::{
    env, fs,
    io::{self, Read},
    path::Path,
    process::ExitCode,
    time::Duration,
};

const DATA: &str = "/data";
const DIRECTORY: &str = "/data/opendot";
const LOCK: &str = "/run/opendot/data.lock";
const MOUNTINFO: &str = "/proc/self/mountinfo";
const WAIT: Duration = Duration::from_secs(5);
const UBI: &str = "/sys/class/ubi/ubi0";
const DEV: &str = "/dev";

struct Failure {
    code: u8,
    message: String,
}

fn failure(code: u8, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        let code = match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::ReadOnlyFilesystem => 3,
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => 4,
            _ => 1,
        };
        failure(code, error.to_string())
    }
}

fn check_mounted() -> Result<(), Failure> {
    let mountinfo = fs::read_to_string(MOUNTINFO)?;
    if writable(&mountinfo) {
        Ok(())
    } else {
        Err(failure(3, "/data is not the writable userdata volume"))
    }
}

fn open() -> Result<Store, Failure> {
    Ok(Store::open(Path::new(DIRECTORY), Path::new(LOCK), WAIT)?)
}

fn save(name: &str) -> Result<String, Failure> {
    let entry = ENTRIES
        .iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| failure(2, "unknown name"))?;
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(entry.limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() > entry.limit {
        return Err(failure(
            2,
            format!("{name} takes 1 to {} bytes", entry.limit),
        ));
    }
    check_mounted()?;
    let verb = match open()?.save(name, &bytes)? {
        Saved::Written => "saved",
        Saved::Unchanged => "unchanged",
    };
    Ok(format!("{verb} {name}"))
}

fn skip_marker(verb: &str) -> Result<String, Failure> {
    let set = match verb {
        "set" => Some(true),
        "clear" => Some(false),
        "show" => None,
        _ => return Err(failure(2, "--skip-marker takes set, clear or show")),
    };
    let volume = skip::find(Path::new(UBI), Path::new(DEV))?;
    let marked = match set {
        Some(set) => {
            skip::write(&volume, set)?;
            set
        }
        None => skip::read(&volume)?,
    };
    Ok(if marked { "probing" } else { "none" }.into())
}

fn run(args: &[String]) -> Result<String, Failure> {
    match args {
        [flag, verb] if flag == "--skip-marker" => skip_marker(verb),
        [flag] if flag == "--wipe-userdata" => {
            let target = wipe::find(Path::new(UBI), Path::new(DEV))?;
            Ok(format!("erased {}", wipe::wipe(&target)?))
        }
        [flag] if flag == "--prepare" => {
            check_mounted()?;
            prepare(Path::new(DATA))?;
            Ok("prepared".into())
        }
        [flag] if flag == "--check" => {
            check_mounted()?;
            open()?;
            Ok("ready".into())
        }
        [name] => save(name),
        _ => Err(failure(
            2,
            "usage: opendot-data-save NAME < content | --prepare | --check | --skip-marker set|clear|show | --wipe-userdata",
        )),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("opendot-data-save: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}
