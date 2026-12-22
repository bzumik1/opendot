use std::ffi::{CStr, OsString};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::sys;

pub const STOP_SCRIPT: &str = "/etc/init.d/rcK";
pub const SETTLE: Duration = Duration::from_secs(2);
pub const STOP_LIMIT: Duration = Duration::from_secs(30);
const AGAIN: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Try(&'static CStr),
}

pub fn select(argument: &str) -> Option<Mode> {
    match argument {
        "normal" => Some(Mode::Normal),
        "try-a" => Some(Mode::Try(c"try-a")),
        "try-b" => Some(Mode::Try(c"try-b")),
        _ => None,
    }
}

pub fn mode(mut args: impl Iterator<Item = OsString>) -> Option<Mode> {
    let first = args.next()?;
    if args.next().is_some() {
        return None;
    }
    select(first.to_str()?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    Done,
    Failed,
    TimedOut,
    Missing,
}

pub fn stop_services(script: &Path, limit: Duration) -> Stopped {
    if !script.is_file() {
        return Stopped::Missing;
    }
    let mut command = Command::new(script);
    command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return Stopped::Failed;
    };
    let end = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Stopped::Done,
            Ok(Some(_)) => return Stopped::Failed,
            Ok(None) if Instant::now() < end => sleep(Duration::from_millis(50)),
            _ => {
                sys::kill_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Stopped::TimedOut;
            }
        }
    }
}

pub fn run(args: impl Iterator<Item = OsString>) -> io::Error {
    let Some(mode) = mode(args) else {
        return io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected normal, try-a or try-b",
        );
    };
    if sys::effective_user() != 0 {
        return io::Error::new(io::ErrorKind::PermissionDenied, "must run as root");
    }
    if sys::process() == 1 {
        return io::Error::new(io::ErrorKind::InvalidInput, "must not run as init");
    }
    sys::ignore_hangup_and_terminate();
    sleep(SETTLE);
    stop_services(Path::new(STOP_SCRIPT), STOP_LIMIT);
    sys::flush_disks();
    if let Mode::Try(argument) = mode {
        let error = sys::restart_with(argument);
        eprintln!("opendot-ota-restart: {error}");
        sys::flush_disks();
    }
    loop {
        let error = sys::restart_normally();
        eprintln!("opendot-ota-restart: {error}");
        sleep(AGAIN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn args(list: &[&str]) -> impl Iterator<Item = OsString> {
        list.iter()
            .map(OsString::from)
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn script(name: &str, body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("restart-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("rcK");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn only_three_exact_words_select_a_restart() {
        assert_eq!(select("normal"), Some(Mode::Normal));
        assert_eq!(select("try-a"), Some(Mode::Try(c"try-a")));
        assert_eq!(select("try-b"), Some(Mode::Try(c"try-b")));
        for bad in [
            "", "try", "try-c", "Try-a", "try-a ", "normal\n", "reboot", "--help",
        ] {
            assert_eq!(select(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn exactly_one_argument_is_required() {
        assert_eq!(mode(args(&["try-b"])), Some(Mode::Try(c"try-b")));
        assert_eq!(mode(args(&[])), None);
        assert_eq!(mode(args(&["normal", "normal"])), None);
        assert_eq!(mode(args(&["try-a", ""])), None);
    }

    #[test]
    fn a_missing_stop_script_is_skipped() {
        assert_eq!(
            stop_services(Path::new("/nonexistent/rcK"), STOP_LIMIT),
            Stopped::Missing
        );
    }

    #[test]
    fn the_stop_script_is_waited_for_and_judged() {
        let path = script("ok", "test $# -eq 0");
        assert_eq!(stop_services(&path, Duration::from_secs(10)), Stopped::Done);
        let path = script("bad", "exit 3");
        assert_eq!(
            stop_services(&path, Duration::from_secs(10)),
            Stopped::Failed
        );
    }

    #[test]
    fn an_overrunning_stop_script_and_its_children_are_killed() {
        let marker = std::env::temp_dir().join(format!("restart-late-{}", std::process::id()));
        let _ = fs::remove_file(&marker);
        let path = script(
            "slow",
            &format!("(sleep 3; touch {}) &\nsleep 60", marker.display()),
        );
        let began = Instant::now();
        assert_eq!(
            stop_services(&path, Duration::from_millis(300)),
            Stopped::TimedOut
        );
        assert!(began.elapsed() < Duration::from_secs(5));
        sleep(Duration::from_secs(4));
        assert!(!marker.exists());
    }
}
