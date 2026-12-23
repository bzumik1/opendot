use crate::{ENTRIES, Entry, FLOOR, sys};
use std::{
    fs::{File, Permissions, TryLockError},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    Written,
    Unchanged,
}

pub struct Store {
    dir: File,
    floor: u64,
    _lock: File,
}

fn denied(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn plain(stat: &libc::stat) -> bool {
    sys::is_regular(stat) && stat.st_nlink == 1
}

fn read_all(fd: RawFd, name: &str, limit: usize) -> io::Result<Vec<u8>> {
    let file = File::from(sys::openat(
        fd,
        name,
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        0,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(denied(format!("{name} is not a plain single-link file")));
    }
    let mut bytes = Vec::with_capacity(limit.saturating_add(1).min(1 << 17));
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn lock(path: &Path, wait: Duration) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(denied("the lock is not a regular file".into()));
    }
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::Error(e)) => return Err(e),
            Err(TryLockError::WouldBlock) => {
                if start.elapsed() >= wait {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out waiting for the data lock",
                    ));
                }
                thread::sleep(POLL.min(wait.saturating_sub(start.elapsed())));
            }
        }
    }
}

impl Store {
    pub fn open(dir: &Path, lock: &Path, wait: Duration) -> io::Result<Self> {
        Self::open_with(dir, lock, wait, FLOOR)
    }

    fn open_with(dir: &Path, path: &Path, wait: Duration, floor: u64) -> io::Result<Self> {
        let dir = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(dir)?;
        let meta = dir.metadata()?;
        if meta.uid() != sys::euid() || meta.mode() & 0o7777 != 0o700 {
            return Err(denied(
                "the data directory is not owned by this user with mode 0700".into(),
            ));
        }
        let lock = lock(path, wait)?;
        Ok(Self {
            dir,
            floor,
            _lock: lock,
        })
    }

    fn fd(&self) -> RawFd {
        self.dir.as_raw_fd()
    }

    fn unchanged(&self, entry: &Entry, stat: &libc::stat, bytes: &[u8]) -> io::Result<bool> {
        let same = stat.st_uid == sys::euid()
            && stat.st_mode & 0o7777 == entry.mode
            && u64::try_from(stat.st_size).is_ok_and(|size| size == bytes.len() as u64);
        if !same {
            return Ok(false);
        }
        Ok(read_all(self.fd(), entry.name, entry.limit)? == bytes)
    }

    fn clear(&self, temp: &str) -> io::Result<()> {
        match sys::lstatat(self.fd(), temp)? {
            None => Ok(()),
            Some(stat) if plain(&stat) => sys::unlinkat(self.fd(), temp),
            Some(_) => Err(denied(format!("{temp} is not a plain single-link file"))),
        }
    }

    fn fill(&self, file: &mut File, entry: &Entry, temp: &str, bytes: &[u8]) -> io::Result<()> {
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(denied(format!("{temp} is not a plain single-link file")));
        }
        file.write_all(bytes)?;
        file.set_permissions(Permissions::from_mode(entry.mode))?;
        file.sync_all()?;
        if read_all(self.fd(), temp, entry.limit)? != bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the staged file differs from the content",
            ));
        }
        Ok(())
    }

    pub fn save(&self, name: &str, bytes: &[u8]) -> io::Result<Saved> {
        let entry = ENTRIES
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown name"))?;
        if bytes.is_empty() || bytes.len() > entry.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} takes 1 to {} bytes", entry.limit),
            ));
        }
        if let Some(stat) = sys::lstatat(self.fd(), name)? {
            if !plain(&stat) {
                return Err(denied(format!("{name} is not a plain single-link file")));
            }
            if self.unchanged(entry, &stat, bytes)? {
                self.dir.sync_all()?;
                return Ok(Saved::Unchanged);
            }
        }
        let needed = self.floor.saturating_add(bytes.len() as u64);
        if sys::available(self.fd())? < needed {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "too little free space on the data volume",
            ));
        }
        let temp = format!(".{name}.new");
        self.clear(&temp)?;
        let mut file = File::from(sys::openat(
            self.fd(),
            &temp,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
            0o600,
        )?);
        let result = self
            .fill(&mut file, entry, &temp, bytes)
            .and_then(|()| sys::renameat(self.fd(), &temp, name));
        drop(file);
        if let Err(e) = result {
            let _ = sys::unlinkat(self.fd(), &temp);
            return Err(e);
        }
        self.dir.sync_all()?;
        Ok(Saved::Written)
    }
}

#[cfg(test)]
mod tests;
