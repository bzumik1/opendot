use super::Weekly;
use bootctl::crc::crc32;
use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

const MAGIC: &[u8; 8] = b"ODSCRUB1";
const STATE_BYTES: usize = 44;
const STAMPED_BYTES: usize = 72;
const BOOT_MAGIC: &[u8; 8] = b"ODSCRUB2";
const ANCHORED_BYTES: usize = 80;
const ANCHOR_MAGIC: &[u8; 8] = b"ODSCRUB3";
type Boot = ([u8; 16], Duration);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Anchor {
    boot: Boot,
    elapsed: Duration,
}

impl Anchor {
    fn event(boot: Boot) -> Self {
        Self {
            boot,
            elapsed: Duration::ZERO,
        }
    }
}

const BODY_BYTES: usize = STATE_BYTES - 4;
const STATE: &CStr = c"weekly";
const STAGED: &CStr = c"weekly.new";

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn checkpoint(state: &Weekly, anchor: Option<Anchor>) -> Vec<u8> {
    let mut bytes = vec![0; BODY_BYTES];
    bytes[..8].copy_from_slice(match anchor {
        None => MAGIC,
        Some(a) if a.elapsed.is_zero() => BOOT_MAGIC,
        Some(_) => ANCHOR_MAGIC,
    });
    for (field, time) in bytes[8..BODY_BYTES]
        .as_chunks_mut::<16>()
        .0
        .iter_mut()
        .zip([state.last_success, state.last_attempt])
    {
        if let Some(time) = time {
            field[..4].copy_from_slice(&1u32.to_le_bytes());
            field[4..8].copy_from_slice(&time.subsec_nanos().to_le_bytes());
            field[8..].copy_from_slice(&time.as_secs().to_le_bytes());
        }
    }
    if let Some(Anchor {
        boot: (id, uptime),
        elapsed,
    }) = anchor
    {
        bytes.extend_from_slice(&id);
        bytes.extend_from_slice(&uptime.as_secs().to_le_bytes());
        bytes.extend_from_slice(&uptime.subsec_nanos().to_le_bytes());
        if !elapsed.is_zero() {
            let nanos = u64::try_from(elapsed.as_nanos()).expect("early poll within a week");
            bytes.extend_from_slice(&nanos.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&crc32(&bytes).to_le_bytes());
    bytes
}

fn restore(bytes: &[u8]) -> io::Result<(Weekly, Option<Anchor>)> {
    let anchor = match bytes.len() {
        STATE_BYTES => None,
        STAMPED_BYTES | ANCHORED_BYTES => {
            let id = bytes[40..56].try_into().unwrap();
            let seconds = u64::from_le_bytes(bytes[56..64].try_into().unwrap());
            let nanos = u32::from_le_bytes(bytes[64..68].try_into().unwrap());
            if nanos >= 1_000_000_000 {
                return Err(invalid("invalid maintenance uptime"));
            }
            let elapsed = if bytes.len() == ANCHORED_BYTES {
                Duration::from_nanos(u64::from_le_bytes(bytes[68..76].try_into().unwrap()))
            } else {
                Duration::ZERO
            };
            Some(Anchor {
                boot: (id, Duration::new(seconds, nanos)),
                elapsed,
            })
        }
        _ => return Err(invalid("invalid maintenance state length")),
    };
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let time = |at: usize| match (word(at), word(at + 4)) {
        (1, nanos @ 0..1_000_000_000) => {
            let secs = u64::from_le_bytes(bytes[at + 8..at + 16].try_into().unwrap());
            Some(Duration::new(secs, nanos))
        }
        _ => None,
    };
    let state = Weekly {
        last_success: time(8),
        last_attempt: time(24),
    };
    let ordered = match (state.last_success, state.last_attempt) {
        (None, None) => false,
        (Some(success), Some(attempt)) => success <= attempt,
        _ => true,
    };
    if !ordered || checkpoint(&state, anchor) != bytes {
        return Err(invalid("invalid maintenance state"));
    }
    if let Some(a) = anchor
        && !a.elapsed.is_zero()
    {
        let at = state
            .last_attempt
            .or(state.last_success)
            .unwrap()
            .checked_add(a.elapsed)
            .filter(|t| t.as_secs() <= u64::from(u32::MAX))
            .ok_or_else(|| invalid("invalid maintenance anchor"))?;
        if state.due(at)? {
            return Err(invalid("maintenance anchor past deadline"));
        }
    }
    Ok((state, anchor))
}

fn schedule_time(
    weekly: &Weekly,
    previous: Option<Anchor>,
    current: Option<Boot>,
    now: Duration,
) -> io::Result<Duration> {
    let Some(Anchor {
        boot: (saved_id, start),
        elapsed: offset,
    }) = previous
    else {
        return Ok(now);
    };
    let error = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "inconsistent maintenance clock",
        )
    };
    let (id, uptime) = current.ok_or_else(error)?;
    let last = weekly
        .last_attempt
        .or(weekly.last_success)
        .and_then(|event| event.checked_add(offset))
        .ok_or_else(error)?;
    if now < last {
        return Err(error());
    }
    if id != saved_id {
        return Ok(now);
    }
    let elapsed = uptime.checked_sub(start).ok_or_else(error)?;
    last.checked_add(elapsed)
        .filter(|time| time.as_secs() <= u64::from(u32::MAX))
        .ok_or_else(error)
}

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

struct Saved {
    dir: File,
}

impl Drop for Saved {
    fn drop(&mut self) {
        let _ = self.dir.unlock();
    }
}

impl Saved {
    fn open(path: &Path) -> io::Result<Self> {
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        dir.try_lock()?;
        Ok(Self { dir })
    }

    fn open_at(&self, name: &CStr, flags: libc::c_int) -> io::Result<File> {
        let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let mode: libc::c_uint = 0o600;
        loop {
            let opened =
                check(unsafe { libc::openat(self.dir.as_raw_fd(), name.as_ptr(), flags, mode) });
            match opened {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                opened => return opened.map(|fd| unsafe { File::from_raw_fd(fd) }),
            }
        }
    }

    fn remove_staged(&self) -> io::Result<()> {
        check(unsafe { libc::unlinkat(self.dir.as_raw_fd(), STAGED.as_ptr(), 0) }).map(drop)
    }

    fn publish_staged(&self) -> io::Result<()> {
        let dir = self.dir.as_raw_fd();
        check(unsafe { libc::renameat(dir, STAGED.as_ptr(), dir, STATE.as_ptr()) }).map(drop)
    }

    fn load(&self) -> io::Result<(Weekly, Option<Anchor>)> {
        let file = match self.open_at(STATE, libc::O_RDONLY | libc::O_NONBLOCK) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Weekly::default(), None)),
            file => file?,
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(invalid("maintenance state is not a plain file"));
        }
        let mut bytes = Vec::with_capacity(ANCHORED_BYTES + 1);
        file.take(ANCHORED_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        restore(&bytes)
    }

    fn save(&self, state: &Weekly, anchor: Option<Anchor>) -> io::Result<()> {
        match self
            .open_at(STAGED, libc::O_PATH)
            .and_then(|file| file.metadata())
        {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(meta) if meta.is_file() && meta.nlink() == 1 => self.remove_staged()?,
            Ok(_) => return Err(invalid("staged maintenance state is not a plain file")),
        }
        let mut file = self.open_at(STAGED, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;
        file.write_all(&checkpoint(state, anchor))?;
        file.sync_all()?;
        self.publish_staged()?;
        self.dir.sync_all()
    }
}

pub fn poll_saved(
    dir: &Path,
    now: Duration,
    scan: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    poll_prepared(dir, now, None, || Ok(scan))
}

pub(crate) fn poll_prepared<F: FnOnce() -> io::Result<()>>(
    dir: &Path,
    now: Duration,
    boot: Option<Boot>,
    prepare: impl FnOnce() -> io::Result<F>,
) -> io::Result<bool> {
    let saved = Saved::open(dir)?;
    let (mut weekly, previous) = saved.load()?;
    let now = schedule_time(&weekly, previous, boot, now)?;
    if let Some((id, uptime)) = boot
        && previous.is_none_or(|a| a.boot.0 != id)
        && !weekly.due(now)?
    {
        let last = weekly.last_attempt.or(weekly.last_success).unwrap();
        let anchor = Anchor {
            boot: (id, uptime),
            elapsed: now - last,
        };
        drop(prepare()?);
        saved.save(&weekly, Some(anchor))?;
        return Ok(false);
    }
    let event = boot.map(Anchor::event);
    let attempt = Weekly {
        last_success: weekly.last_success,
        last_attempt: Some(now),
    };
    let scanned = weekly.poll(now, || {
        let scan = prepare()?;
        saved.save(&attempt, event)?;
        scan()
    })?;
    if scanned {
        saved.save(&weekly, event)?;
    }
    Ok(scanned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrub::{RETRY, WEEK};

    #[test]
    fn protected_checkpoint_rejects_damage_and_downgrade() {
        let state = Weekly::resume(Duration::from_secs(1800000000));
        let boot = Some(Anchor::event(([4; 16], Duration::new(47, 999999999))));
        let bytes = checkpoint(&state, boot);
        assert_eq!(bytes.len(), STAMPED_BYTES);
        let (loaded, stamp) = restore(&bytes).unwrap();
        assert_eq!(loaded.last_success, state.last_success);
        assert_eq!(stamp, boot);
        for i in 0..bytes.len() {
            let mut corrupted = bytes.clone();
            corrupted[i] ^= 1;
            assert!(restore(&corrupted).is_err());
            assert!(restore(&bytes[..i]).is_err());
        }
        let mut extended = bytes;
        extended.push(0);
        assert!(restore(&extended).is_err());
        assert!(schedule_time(&loaded, stamp, None, state.last_success.unwrap()).is_err());
    }

    #[test]
    fn legacy_checkpoint_anchors_on_first_poll_and_preserves_a_failed_attempt() {
        let dir = std::env::temp_dir().join(format!("opendot-upgrade-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let data = || std::fs::read(dir.join("weekly")).unwrap();
        let start = Duration::from_secs(1_800_000_000);
        let due = start + WEEK;
        let tick = Duration::from_nanos(1);
        assert!(poll_saved(&dir, start, || Ok(())).unwrap());
        let legacy = data();
        assert_eq!(legacy.len(), STATE_BYTES);
        let poll = |time, uptime, fail| {
            poll_prepared(&dir, time, Some(([8; 16], uptime)), || {
                Ok(move || {
                    if fail {
                        Err(io::Error::other("scan failed"))
                    } else {
                        Ok(())
                    }
                })
            })
        };
        assert!(!poll(due - tick, WEEK - tick, true).unwrap());
        assert_eq!(data().len(), ANCHORED_BYTES);
        assert_eq!(
            poll(due, WEEK, true).unwrap_err().to_string(),
            "scan failed"
        );
        let attempt = data();
        let (saved, stamp) = restore(&attempt).unwrap();
        assert_eq!(stamp, Some(Anchor::event(([8; 16], WEEK))));
        assert_eq!(saved.last_success, Some(start));
        assert_eq!(saved.last_attempt, Some(due));
        assert!(poll_saved(&dir, due + WEEK, || panic!("downgrade")).is_err());
        assert!(!poll(due + WEEK, WEEK + RETRY - tick, true).unwrap());
        assert_eq!(data(), attempt);
        assert!(poll(due + WEEK, WEEK + RETRY, false).unwrap());
        let (saved, _) = restore(&data()).unwrap();
        assert_eq!(saved.last_success, Some(due + RETRY));
        assert_eq!(saved.last_attempt, None);
        std::fs::remove_file(dir.join("weekly")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn early_anchor_never_records_a_scan_and_preserves_retry_across_two_reboots() {
        use std::os::unix::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("opendot-anchor-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let data = || std::fs::read(dir.join("weekly")).unwrap();
        let event = Duration::from_secs(1_800_000_000);
        let tick = Duration::from_nanos(1);
        let zero = Duration::ZERO;
        let boot = |id, t| Some(([id; 16], t));
        let fail = poll_prepared(&dir, event, boot(1, zero), || {
            Ok(|| Err(io::Error::other("failed")))
        });
        assert!(fail.is_err());
        let original = data();
        let no_open = || -> io::Result<fn() -> io::Result<()>> { panic!("unexpected preparation") };
        let blocked =
            || -> io::Result<fn() -> io::Result<()>> { Err(io::Error::other("ineligible")) };
        assert!(poll_prepared(&dir, event + tick, boot(2, zero), blocked).is_err());
        assert_eq!(data(), original);
        let never = || Ok(|| -> io::Result<()> { panic!("unexpected scan") });
        assert!(!poll_prepared(&dir, event + tick, boot(2, zero), never).unwrap());
        let first = data();
        assert_eq!(first.len(), ANCHORED_BYTES);
        let held = File::open(dir.join("weekly")).unwrap();
        assert!(!poll_prepared(&dir, event + WEEK, boot(2, RETRY - tick * 2), no_open).unwrap());
        assert!(poll_prepared(&dir, event, boot(3, zero), no_open).is_err());
        assert_eq!(data(), first);
        assert_eq!(
            held.metadata().unwrap().ino(),
            std::fs::metadata(dir.join("weekly")).unwrap().ino()
        );
        let second = event + RETRY - tick;
        assert!(!poll_prepared(&dir, second, boot(3, zero), never).unwrap());
        let (history, anchor) = restore(&data()).unwrap();
        assert_eq!(history.last_attempt, Some(event));
        assert_eq!(history.last_success, None);
        assert_eq!(anchor.unwrap().elapsed, RETRY - tick);
        assert!(!poll_prepared(&dir, event + WEEK, boot(3, zero), no_open).unwrap());
        assert!(poll_prepared(&dir, event + WEEK, boot(3, tick), || Ok(|| Ok(()))).unwrap());
        let (history, anchor) = restore(&data()).unwrap();
        assert_eq!(history.last_success, Some(event + RETRY));
        assert_eq!(history.last_attempt, None);
        assert_eq!(anchor.unwrap().elapsed, zero);
        std::fs::remove_file(dir.join("weekly")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn anchor_must_be_canonical_and_before_the_next_deadline() {
        let start = Duration::from_secs(1_800_000_000);
        let mut state = Weekly::resume(start);
        for interval in [WEEK, RETRY] {
            let record = |elapsed| {
                checkpoint(
                    &state,
                    Some(Anchor {
                        boot: ([7; 16], Duration::ZERO),
                        elapsed,
                    }),
                )
            };
            assert!(restore(&record(interval)).is_err());
            assert!(restore(&record(interval + Duration::from_secs(1))).is_err());
            let bytes = record(interval - Duration::from_nanos(1));
            assert!(restore(&bytes).is_ok());
            for i in 0..bytes.len() {
                let mut damaged = bytes.clone();
                damaged[i] ^= 1;
                assert!(restore(&damaged).is_err());
                assert!(restore(&bytes[..i]).is_err());
            }
            state.last_attempt = Some(start);
        }
    }

    #[test]
    fn same_boot_uses_elapsed_uptime_for_success_and_retry() {
        let start = Duration::from_secs(1800000000);
        let boot = |n, t| Some(([n; 16], t));
        let zero = Duration::ZERO;
        let tick = Duration::from_nanos(1);
        let mut state = Weekly::resume(start);
        for interval in [WEEK, RETRY] {
            let time = |id, at, now| {
                schedule_time(&state, boot(1, tick).map(Anchor::event), boot(id, at), now)
            };
            assert!(time(1, zero, start).is_err());
            assert!(time(1, tick, start - tick).is_err());
            assert_eq!(
                time(1, interval, start + WEEK * 100).unwrap(),
                start + interval - tick
            );
            assert_eq!(time(1, interval + tick, start).unwrap(), start + interval);
            assert_eq!(time(2, zero, start + interval).unwrap(), start + interval);
            state.last_attempt = Some(start);
        }
    }
}
