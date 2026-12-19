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
const BODY_BYTES: usize = STATE_BYTES - 4;
const STATE: &CStr = c"weekly";
const STAGED: &CStr = c"weekly.new";

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn encode(state: &Weekly) -> [u8; STATE_BYTES] {
    let mut bytes = [0; STATE_BYTES];
    bytes[..8].copy_from_slice(MAGIC);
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
    let crc = crc32(&bytes[..BODY_BYTES]);
    bytes[BODY_BYTES..].copy_from_slice(&crc.to_le_bytes());
    bytes
}

fn decode(bytes: &[u8; STATE_BYTES]) -> io::Result<Weekly> {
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
    if !ordered || encode(&state) != *bytes {
        return Err(invalid("invalid maintenance state"));
    }
    Ok(state)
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

    fn load(&self) -> io::Result<Weekly> {
        let file = match self.open_at(STATE, libc::O_RDONLY | libc::O_NONBLOCK) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Weekly::default()),
            file => file?,
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(invalid("maintenance state is not a plain file"));
        }
        let mut bytes = Vec::with_capacity(STATE_BYTES + 1);
        file.take(STATE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        decode(
            bytes
                .as_slice()
                .try_into()
                .map_err(|_| invalid("invalid maintenance state length"))?,
        )
    }

    fn save(&self, state: &Weekly) -> io::Result<()> {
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
        file.write_all(&encode(state))?;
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
    poll_prepared(dir, now, || Ok(scan))
}

pub(crate) fn poll_prepared<F: FnOnce() -> io::Result<()>>(
    dir: &Path,
    now: Duration,
    prepare: impl FnOnce() -> io::Result<F>,
) -> io::Result<bool> {
    let saved = Saved::open(dir)?;
    let mut weekly = saved.load()?;
    let attempt = Weekly {
        last_success: weekly.last_success,
        last_attempt: Some(now),
    };
    let scanned = weekly.poll(now, || {
        let scan = prepare()?;
        saved.save(&attempt)?;
        scan()
    })?;
    if scanned {
        saved.save(&weekly)?;
    }
    Ok(scanned)
}
