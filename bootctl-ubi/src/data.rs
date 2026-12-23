use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const SERVICE: &str = "/etc/init.d/S42opendot-data";
pub const LOG: &str = "/dev/kmsg";
pub const LIMIT: Duration = Duration::from_secs(30);
const STEP: Duration = Duration::from_millis(50);

pub fn stop(service: &Path, limit: Duration) -> io::Result<bool> {
    match service.symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    let mut child = Command::new(service)
        .arg("stop")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let end = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(true)
            } else {
                Err(io::Error::other(format!("stop ended with {status}")))
            };
        }
        if Instant::now() >= end {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::other("stop did not end in time"));
        }
        sleep(STEP);
    }
}

pub fn stop_or_log(service: &Path, limit: Duration, log: &Path) -> bool {
    let error = match stop(service, limit) {
        Ok(_) => return true,
        Err(error) => error,
    };
    let line = format!(
        "opendot-ubi-install: {} was not stopped ({error}); the update goes on\n",
        service.display()
    );
    if let Ok(mut file) = OpenOptions::new().write(true).open(log) {
        let _ = file.write_all(line.as_bytes());
    }
    false
}

pub fn stop_before_update() {
    stop_or_log(Path::new(SERVICE), LIMIT, Path::new(LOG));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("data-stop-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn script(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("S42opendot-data");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn an_image_without_the_service_has_nothing_to_stop() {
        let dir = dir("missing");
        let log = dir.join("log");
        fs::write(&log, "").unwrap();
        assert!(!stop(&dir.join("S42opendot-data"), LIMIT).unwrap());
        assert!(stop_or_log(&dir.join("S42opendot-data"), LIMIT, &log));
        assert_eq!(fs::read_to_string(&log).unwrap(), "");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_service_is_called_once_with_stop_and_without_the_streams() {
        let dir = dir("called");
        let seen = dir.join("seen");
        let log = dir.join("log");
        fs::write(&log, "").unwrap();
        let service = script(
            &dir,
            &format!(
                "for fd in 0 1 2; do link=$(readlink /proc/$$/fd/$fd); echo \"$# $1 $link\" >> {}; done\necho noise\necho noise >&2",
                seen.display()
            ),
        );
        assert!(stop_or_log(&service, LIMIT, &log));
        assert_eq!(
            fs::read_to_string(&seen).unwrap(),
            "1 stop /dev/null\n1 stop /dev/null\n1 stop /dev/null\n"
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), "");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_stop_is_logged_and_does_not_fail() {
        let dir = dir("failed");
        let log = dir.join("log");
        fs::write(&log, "").unwrap();
        let service = script(&dir, "exit 1");
        assert!(stop(&service, LIMIT).is_err());
        assert!(!stop_or_log(&service, LIMIT, &log));
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.starts_with("opendot-ubi-install: "), "{text}");
        assert!(
            text.contains("S42opendot-data was not stopped (stop ended with"),
            "{text}"
        );
        assert!(text.ends_with("; the update goes on\n"), "{text}");
        assert_eq!(text.lines().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_service_that_cannot_run_is_logged_and_does_not_fail() {
        let dir = dir("plain");
        let log = dir.join("log");
        fs::write(&log, "").unwrap();
        let service = script(&dir, "exit 0");
        fs::set_permissions(&service, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!stop_or_log(&service, LIMIT, &log));
        assert!(
            fs::read_to_string(&log)
                .unwrap()
                .contains("was not stopped")
        );
        assert!(!stop_or_log(&service, LIMIT, &dir.join("no-such-dir/log")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stop_that_hangs_is_ended_and_logged() {
        let dir = dir("hangs");
        let log = dir.join("log");
        fs::write(&log, "").unwrap();
        let service = script(&dir, "exec sleep 600");
        let begin = Instant::now();
        assert!(!stop_or_log(&service, Duration::from_millis(300), &log));
        assert!(begin.elapsed() < Duration::from_secs(20));
        assert!(
            fs::read_to_string(&log)
                .unwrap()
                .contains("stop did not end in time")
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
