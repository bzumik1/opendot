use crate::profile::{MAX_BYTES, Refusal};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const PRIVATE: u32 = 0o600;

pub struct Marker {
    path: PathBuf,
}

impl Marker {
    pub fn stopped_cleanly(self) -> io::Result<()> {
        fs::remove_file(self.path)
    }
}

pub fn open(
    profile: &Path,
    marker: &Path,
    owner: u32,
) -> (Result<Vec<u8>, Refusal>, Option<Marker>) {
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE)
        .open(marker);
    let held = Marker {
        path: marker.to_path_buf(),
    };
    match created {
        Ok(_) => (read(profile, owner), Some(held)),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            (Err(Refusal::Crashed), Some(held))
        }
        Err(_) => (Err(Refusal::Unreadable), None),
    }
}

pub fn read(path: &Path, owner: u32) -> Result<Vec<u8>, Refusal> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => Refusal::Missing,
            _ if error.raw_os_error() == Some(libc::ELOOP) => Refusal::Unprotected,
            _ => Refusal::Unreadable,
        })?;
    let about = file.metadata().map_err(|_| Refusal::Unreadable)?;
    if !about.is_file() || about.uid() != owner || about.mode() & 0o7777 != PRIVATE {
        return Err(Refusal::Unprotected);
    }
    whole(file)
}

fn whole(file: File) -> Result<Vec<u8>, Refusal> {
    let mut bytes = Vec::with_capacity(MAX_BYTES + 1);
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::Unreadable)?;
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(Refusal::Size);
    }
    Ok(bytes)
}
