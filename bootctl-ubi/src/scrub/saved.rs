use super::Weekly;
use bootctl::crc::crc32;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAGIC: &[u8; 8] = b"ODSCRUB1";
const STATE_BYTES: usize = 44;
const BODY_BYTES: usize = STATE_BYTES - 4;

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

struct Saved {
    dir: File,
    path: PathBuf,
    staged: PathBuf,
}

impl Saved {
    fn open(path: &Path) -> io::Result<Self> {
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        Ok(Self {
            dir,
            path: path.join("weekly"),
            staged: path.join("weekly.new"),
        })
    }

    fn load(&self) -> io::Result<Weekly> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
        {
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
        match fs::symlink_metadata(&self.staged) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(meta) if meta.is_file() && meta.nlink() == 1 => fs::remove_file(&self.staged)?,
            Ok(_) => return Err(invalid("staged maintenance state is not a plain file")),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.staged)?;
        file.write_all(&encode(state))?;
        file.sync_all()?;
        fs::rename(&self.staged, &self.path)?;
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
