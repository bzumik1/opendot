#![forbid(unsafe_code)]

#[path = "common/input.rs"]
mod input;

use bootctl::identity::{BootId, hex, unhex};
use bootctl::{BootReason, DeviceLink, RunningSystem, SupervisorLink};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

fn refused() -> io::Error {
    io::Error::other("trial reachability refused")
}

fn request(mut input: impl Read) -> io::Result<BootId> {
    let mut line = [0; 39];
    input.read_exact(&mut line)?;
    if !line.starts_with(b"reach ") || line[38] != b'\n' || input.read(&mut [0])? != 0 {
        return Err(refused());
    }
    let id = std::str::from_utf8(&line[6..38]).map_err(|_| refused())?;
    unhex(id).ok_or_else(refused)
}

fn pinned(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn directory(path: &Path) -> io::Result<File> {
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let meta = dir.metadata()?;
    if meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(refused());
    }
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", dir.as_raw_fd()))?;
    let id = info
        .lines()
        .find_map(|s| s.strip_prefix("mnt_id:"))
        .ok_or_else(refused)?
        .trim();
    let mounts = fs::read_to_string("/proc/self/mountinfo")?;
    if !mounts.lines().any(|line| {
        line.split_whitespace().next() == Some(id)
            && line
                .split_once(" - ")
                .is_some_and(|(_, fs)| fs.starts_with("tmpfs "))
    }) {
        return Err(refused());
    }
    Ok(dir)
}

fn publish(marker: &Path, latched: bool) -> io::Result<()> {
    if !latched {
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(marker)
        {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
    }
    let meta = marker.symlink_metadata()?;
    if !meta.is_file()
        || meta.uid() != 0
        || meta.mode() & 0o022 != 0
        || meta.nlink() != 1
        || meta.len() != 0
    {
        return Err(refused());
    }
    Ok(())
}

fn reach(id: BootId) -> io::Result<()> {
    let running = RunningSystem::read().map_err(|_| refused())?;
    if running.boot().reason != BootReason::Trial || running.boot_id() != &id {
        return Err(refused());
    }
    let run = directory(Path::new("/run"))?;
    let state = directory(&pinned(&run).join("opendot"))?;
    let mut link = DeviceLink::default();
    let report = link.health(&running).map_err(|_| refused())?.supervisor;
    let live = fs::symlink_metadata("/run/opendot")?;
    let held = state.metadata()?;
    if !live.is_dir()
        || (live.dev(), live.ino()) != (held.dev(), held.ino())
        || !report.allows_reach(&running, link.now().map_err(|_| refused())?)
    {
        return Err(refused());
    }
    publish(
        &pinned(&state).join("reachable"),
        report.confirmed().is_some(),
    )
}

fn main() -> io::Result<()> {
    if std::env::args_os().skip(1).ne(["--stdio"]) {
        return Err(refused());
    }
    let id = input::timed_input(|| request(io::stdin().lock()))?;
    reach(id)?;
    writeln!(io::stdout().lock(), "ok {}", hex(&id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_ambiguous_markers_without_modifying_them() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("reach-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let marker = dir.join("reachable");
        let target = dir.join("target");
        assert!(publish(&marker, true).is_err());
        assert!(!marker.exists());
        fs::write(&target, []).unwrap();
        symlink(&target, &marker).unwrap();
        for latched in [false, true] {
            assert!(publish(&marker, latched).is_err());
            assert!(marker.is_symlink());
        }
        fs::remove_file(&marker).unwrap();
        fs::hard_link(&target, &marker).unwrap();
        assert!(publish(&marker, false).is_err());
        fs::remove_file(&target).unwrap();
        fs::write(&marker, b"other").unwrap();
        assert!(publish(&marker, false).is_err());
        assert_eq!(fs::read(&marker).unwrap(), b"other");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_canonical_request_only() {
        let line = format!("reach {}\n", "af".repeat(16));
        assert_eq!(request(line.as_bytes()).unwrap(), [0xaf; 16]);
        for bad in [
            line.to_uppercase(),
            line.replace("af", "AF"),
            line.trim_end().to_owned(),
            line.replace('\n', "\r\n"),
            line.replace("reach ", "reach  "),
            line.repeat(2),
            line.replace("reach", "other"),
            line.replace("af", "gg"),
            line.replace("af", "a"),
        ] {
            assert!(request(bad.as_bytes()).is_err());
        }
    }
}
