use std::{
    fmt,
    fs::OpenOptions,
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX: usize = 256;
pub const MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const MAX_AHEAD: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Absent,
    Unreadable,
    Malformed,
    Stale,
    Future,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Problem::Absent => "absent",
            Problem::Unreadable => "unreadable",
            Problem::Malformed => "malformed",
            Problem::Stale => "older than a day",
            Problem::Future => "from the future",
        })
    }
}

pub fn read(path: &Path, now: SystemTime) -> Result<f32, Problem> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => Problem::Absent,
            _ => Problem::Unreadable,
        })?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(Problem::Unreadable);
    }
    let mut bytes = Vec::with_capacity(MAX + 1);
    (&mut file)
        .take(MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Problem::Unreadable)?;
    if bytes.len() > MAX {
        return Err(Problem::Malformed);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Problem::Malformed)?;
    let (level, measured) = parse(text).ok_or(Problem::Malformed)?;
    let measured = UNIX_EPOCH
        .checked_add(Duration::from_secs(measured))
        .ok_or(Problem::Malformed)?;
    match now.duration_since(measured) {
        Ok(age) if age > MAX_AGE => Err(Problem::Stale),
        Err(e) if e.duration() > MAX_AHEAD => Err(Problem::Future),
        _ => Ok(level),
    }
}

fn parse(text: &str) -> Option<(f32, u64)> {
    let (mut level, mut measured) = (None, None);
    for line in text.strip_suffix('\n')?.split('\n') {
        let (key, value) = line.split_once(" = ")?;
        match key {
            "noise_floor_dbfs" if level.is_none() => level = Some(decibels(value)?),
            "measured_at" if measured.is_none() => measured = Some(seconds(value)?),
            _ => return None,
        }
    }
    Some((level?, measured?))
}

fn decibels(text: &str) -> Option<f32> {
    let plain = text
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'-' || b == b'.');
    let level: f32 = text.parse().ok().filter(|_| plain)?;
    (-200.0..=0.0).contains(&level).then_some(level)
}

fn seconds(text: &str) -> Option<u64> {
    text.parse()
        .ok()
        .filter(|_| text.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, path::PathBuf};

    struct File(PathBuf);

    impl File {
        fn new(name: &str) -> Self {
            let name = format!("opendot-report-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_file(&path);
            Self(path)
        }

        fn read(&self, bytes: &[u8], now: u64) -> Result<f32, Problem> {
            fs::write(&self.0, bytes).unwrap();
            read(&self.0, at(now))
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    const GOOD: &str = "noise_floor_dbfs = -72.31\nmeasured_at = 1000000\n";

    #[test]
    fn a_report_counts_for_a_day() {
        let file = File::new("age");
        for (now, wanted) in [
            (1_000_000, Ok(-72.31)),
            (1_086_400, Ok(-72.31)),
            (1_086_401, Err(Problem::Stale)),
            (999_700, Ok(-72.31)),
            (999_699, Err(Problem::Future)),
            (0, Err(Problem::Future)),
        ] {
            assert_eq!(file.read(GOOD.as_bytes(), now), wanted, "{now}");
        }
    }

    #[test]
    fn anything_but_the_two_lines_is_malformed() {
        let file = File::new("malformed");
        for index in 0..GOOD.len() {
            let short = file.read(&GOOD.as_bytes()[..index], 1_000_000);
            assert_eq!(short, Err(Problem::Malformed), "{index}");
        }
        for (from, to) in [
            ("-72.31", "nan"),
            ("-72.31", "-inf"),
            ("-72.31", "-7e1"),
            ("-72.31", "0.1"),
            ("-72.31", "-200.1"),
            ("-72.31", ""),
            ("1000000", "+1000000"),
            ("1000000", "18446744073709551615"),
            ("1000000", "18446744073709551616"),
            ("measured_at", "noise_floor_dbfs"),
            ("measured_at", "device"),
            ("\nmeasured", "\n\nmeasured"),
            (" = ", "="),
        ] {
            let text = GOOD.replace(from, to);
            assert_eq!(
                file.read(text.as_bytes(), 1_000_000),
                Err(Problem::Malformed),
                "{text}"
            );
        }
        let repeated = format!("{GOOD}measured_at = 1000000\n");
        assert!(file.read(repeated.as_bytes(), 1_000_000).is_err());
        assert_eq!(file.read(&[0xff; 20], 0), Err(Problem::Malformed));
        assert_eq!(file.read(&[b'a'; 257], 0), Err(Problem::Malformed));
    }

    #[test]
    fn only_a_regular_file_is_read() {
        let file = File::new("regular");
        assert_eq!(read(&file.0, at(0)), Err(Problem::Absent));
        assert_eq!(read(&std::env::temp_dir(), at(0)), Err(Problem::Unreadable));
        assert_eq!(
            read(Path::new("/dev/zero"), at(0)),
            Err(Problem::Unreadable)
        );
        file.read(GOOD.as_bytes(), 0).unwrap_err();
        let link = File::new("link");
        symlink(&file.0, &link.0).unwrap();
        assert_eq!(read(&link.0, at(1_000_000)), Err(Problem::Unreadable));
    }
}
