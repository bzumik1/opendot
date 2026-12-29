#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(all(feature = "lab-install", feature = "cannoli-install"))]
compile_error!("lab-install and cannoli-install exclude each other");

#[cfg(feature = "cannoli-install")]
pub mod control;
#[cfg(feature = "cannoli-install")]
pub mod data;
#[cfg(feature = "cannoli-install")]
pub mod guard;
pub mod install;
pub mod maintenance;
#[cfg(feature = "trial-reach")]
pub mod reach;
#[cfg(feature = "cannoli-install")]
pub mod restart;
pub mod scrub;
mod sys;
mod target;
mod trial;
#[cfg(feature = "cannoli-install")]
pub mod uboot;
mod verify;

use core::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use bootctl::Seen;
use bootctl::file::VOLUME_LEB_BYTES;
use bootctl::record::{LEB_SIZE, PAD_BYTE};
use bootctl::store::{COPIES, IoError, RecordStore};

#[cfg(not(feature = "cannoli-install"))]
use target::identify;
use target::{MTD_CLASS, Target, UBI_CLASS, VOLUME_NODE};

const MACHINE: &str = "/proc/device-tree/compatible";
#[cfg(not(feature = "cannoli-install"))]
const LAB_MACHINE_NAME: &[u8] = b"linux,dummy-virt\0";
#[cfg(not(feature = "cannoli-install"))]
const LAB_FLASH: &str = "/proc/synthnand";

#[derive(Debug)]
pub enum UbiError {
    NotTheLab,
    WrongBoard,
    Unreadable {
        path: PathBuf,
        error: io::Error,
    },
    Foreign {
        path: PathBuf,
        found: String,
        want: String,
    },
    Unclear(PathBuf),
    ReadOnly,
    WrongNode(PathBuf),
    Changed,
    Busy,
    Io(io::Error),
}

impl fmt::Display for UbiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UbiError::NotTheLab => write!(f, "this is not the synthetic NAND guest"),
            UbiError::WrongBoard => write!(f, "this is not an Echo Dot 5"),
            UbiError::Unreadable { path, error } => write!(f, "{}: {error}", path.display()),
            UbiError::Foreign { path, found, want } => {
                write!(f, "{} is {found:?}, not {want:?}", path.display())
            }
            UbiError::Unclear(path) => write!(f, "{} is not understood", path.display()),
            UbiError::ReadOnly => write!(f, "UBI is in read-only mode"),
            UbiError::WrongNode(path) => {
                write!(f, "{} is not the cache volume", path.display())
            }
            UbiError::Changed => write!(f, "the volume changed while it was opened"),
            UbiError::Busy => write!(f, "another writer holds the volume"),
            UbiError::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for UbiError {}

#[derive(Debug)]
pub struct UbiStore {
    volume: Option<File>,
    target: Target,
    failed: bool,
    seen: Seen,
}

#[cfg(not(feature = "cannoli-install"))]
fn require_lab() -> Result<(), UbiError> {
    let machine = fs::read(MACHINE).map_err(|_| UbiError::NotTheLab)?;
    if machine != LAB_MACHINE_NAME || !Path::new(LAB_FLASH).exists() {
        return Err(UbiError::NotTheLab);
    }
    Ok(())
}

#[cfg(not(feature = "cannoli-install"))]
fn require_platform() -> Result<(), UbiError> {
    require_lab()
}

#[cfg(feature = "cannoli-install")]
fn require_platform() -> Result<(), UbiError> {
    let machine = fs::read(MACHINE).map_err(|_| UbiError::WrongBoard)?;
    if machine != std::hint::black_box(target::CANNOLI_COMPATIBLE) {
        return Err(UbiError::WrongBoard);
    }
    Ok(())
}

#[cfg(not(feature = "cannoli-install"))]
fn current_target() -> Result<Target, UbiError> {
    identify(Path::new(UBI_CLASS), Path::new(MTD_CLASS))
}

#[cfg(feature = "cannoli-install")]
fn current_target() -> Result<Target, UbiError> {
    target::cannoli_writable(
        Path::new(MACHINE),
        Path::new(UBI_CLASS),
        Path::new(MTD_CLASS),
    )
}

fn open_volume(target: &Target) -> Result<File, UbiError> {
    open_cache(target, true)
}

fn open_cache(target: &Target, writable: bool) -> Result<File, UbiError> {
    let wrong = || UbiError::WrongNode(VOLUME_NODE.into());
    let rdev = libc::makedev(target.major, target.minor);
    let is_target = |meta: &fs::Metadata| meta.file_type().is_char_device() && meta.rdev() == rdev;
    if !is_target(&fs::symlink_metadata(VOLUME_NODE).map_err(UbiError::Io)?) {
        return Err(wrong());
    }
    let volume = OpenOptions::new()
        .read(true)
        .write(writable)
        .custom_flags(if writable {
            libc::O_NOFOLLOW
        } else {
            libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY
        })
        .open(VOLUME_NODE)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::EBUSY) => UbiError::Busy,
            _ => UbiError::Io(e),
        })?;
    if !is_target(&volume.metadata().map_err(UbiError::Io)?) {
        return Err(wrong());
    }
    Ok(volume)
}

pub fn observe_cache() -> Result<bootctl::Snapshot, UbiError> {
    require_platform()?;
    observe(current_target()?, current_target)
}

#[cfg(feature = "cannoli-read-only")]
pub struct CannoliObserver(Target);

#[cfg(feature = "cannoli-read-only")]
impl CannoliObserver {
    fn target() -> Result<Target, UbiError> {
        target::cannoli(
            Path::new(MACHINE),
            Path::new(UBI_CLASS),
            Path::new(MTD_CLASS),
        )
    }

    pub fn new() -> Result<Self, UbiError> {
        Self::target().map(Self)
    }

    pub fn observe(&self) -> Result<bootctl::Snapshot, UbiError> {
        if Self::target()? != self.0 {
            return Err(UbiError::Changed);
        }
        observe(self.0, Self::target)
    }
}

fn observe(
    target: Target,
    current: fn() -> Result<Target, UbiError>,
) -> Result<bootctl::Snapshot, UbiError> {
    let volume = open_cache(&target, false)?;
    if current()? != target {
        return Err(UbiError::Changed);
    }
    sample(
        |buf, offset| volume.read_at(buf, offset),
        || current().map(|t| t == target),
    )
}

fn sample(
    mut read_at: impl FnMut(&mut [u8], u64) -> io::Result<usize>,
    unchanged: impl FnOnce() -> Result<bool, UbiError>,
) -> Result<bootctl::Snapshot, UbiError> {
    let mut read = |lnum: usize| {
        let mut data = vec![0; LEB_SIZE];
        let count = read_at(&mut data, (lnum * VOLUME_LEB_BYTES) as u64).map_err(UbiError::Io)?;
        if count != LEB_SIZE {
            return Err(UbiError::Io(io::ErrorKind::UnexpectedEof.into()));
        }
        Ok(data)
    };
    let a = read(0)?;
    let b = read(1)?;
    if a != read(0)? || b != read(1)? || !unchanged()? {
        return Err(UbiError::Changed);
    }
    Ok(bootctl::Snapshot::load(
        &mut bootctl::mem::MemStore::with_copies(a, b),
    ))
}

impl UbiStore {
    pub fn open() -> Result<UbiStore, UbiError> {
        UbiStore::open_noting(&Seen::default())
    }

    pub fn open_noting(seen: &Seen) -> Result<UbiStore, UbiError> {
        require_platform()?;
        #[cfg(feature = "cannoli-install")]
        guard::require_store()?;
        let target = current_target()?;
        if target.read_only {
            return Err(UbiError::ReadOnly);
        }
        let volume = open_volume(&target)?;
        if current_target()? != target {
            return Err(UbiError::Changed);
        }
        Ok(UbiStore {
            volume: Some(volume),
            target,
            failed: false,
            seen: seen.clone(),
        })
    }

    pub fn read_only(&self) -> bool {
        self.failed
    }

    fn fail(&mut self, error: IoError) -> IoError {
        self.failed = true;
        self.volume = None;
        let same = |t: &Target| (t.major, t.minor) == (self.target.major, self.target.minor);
        self.volume = current_target()
            .ok()
            .filter(same)
            .and_then(|t| open_volume(&t).ok());
        error
    }

    fn fetch(&self, lnum: usize) -> Result<Vec<u8>, IoError> {
        if lnum >= COPIES {
            return Err(IoError::Read);
        }
        let volume = self.volume.as_ref().ok_or(IoError::Read)?;
        let mut data = vec![0; LEB_SIZE];
        match volume.read_at(&mut data, (lnum * VOLUME_LEB_BYTES) as u64) {
            Ok(LEB_SIZE) => Ok(data),
            _ => Err(IoError::Read),
        }
    }

    fn replace(&self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        match current_target() {
            Ok(t) if t == self.target => {}
            Ok(t) if t.read_only => return Err(IoError::ReadOnly),
            _ => return Err(IoError::Write),
        }
        let mut volume = self.volume.as_ref().ok_or(IoError::Write)?;
        let refused = |e: io::Error| match e.raw_os_error() {
            Some(libc::EROFS) => IoError::ReadOnly,
            _ => IoError::Write,
        };
        sys::start_leb_change(volume, lnum as i32, LEB_SIZE as i32).map_err(refused)?;
        match volume.write(data) {
            Ok(LEB_SIZE) => Ok(()),
            Ok(_) => Err(IoError::Write),
            Err(e) => Err(refused(e)),
        }
    }
}

impl RecordStore for UbiStore {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        let read = self.fetch(lnum);
        self.seen.note(lnum, &read);
        read
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        if lnum >= COPIES || data.len() != LEB_SIZE || data.iter().all(|b| *b == PAD_BYTE) {
            return Err(IoError::Write);
        }
        if self.failed {
            return Err(IoError::ReadOnly);
        }
        self.replace(lnum, data).map_err(|e| self.fail(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_read_of_a_store_is_noted() {
        let path = std::env::temp_dir().join(format!("noted-{}", std::process::id()));
        let good = bootctl::Record {
            seq: 5,
            active: bootctl::Slot::A,
            flags: 3,
            max_fail: 3,
            commit_time: 0,
            build_id: [[1; 8]; 2],
        }
        .encode()
        .unwrap();
        let mut torn = good.clone();
        torn[20] ^= 1;
        let mut flash = vec![0xff; 2 * VOLUME_LEB_BYTES];
        flash[..LEB_SIZE].copy_from_slice(&torn);
        flash[VOLUME_LEB_BYTES..][..LEB_SIZE].copy_from_slice(&good);
        fs::write(&path, flash).unwrap();
        let seen = Seen::default();
        let mut store = UbiStore {
            volume: Some(File::open(&path).unwrap()),
            target: Target {
                major: 0,
                minor: 0,
                read_only: false,
            },
            failed: false,
            seen: seen.clone(),
        };
        fs::remove_file(&path).unwrap();
        assert_eq!(store.read(0), Ok(torn));
        assert_eq!(store.read(1), Ok(good));
        assert!(store.read(COPIES).is_err());
        let noted = bootctl::Snapshot::load(&mut store).copies[1].clone();
        assert!(noted.record().is_some());
        store.volume = None;
        assert!(store.read(1).is_err());
        assert_eq!((seen.copy(0), seen.copy(1)), (None, Some(noted)));
    }

    #[cfg(feature = "cannoli-install")]
    #[test]
    fn nothing_opens_outside_the_echo() {
        assert!(matches!(observe_cache(), Err(UbiError::WrongBoard)));
        assert!(matches!(UbiStore::open(), Err(UbiError::WrongBoard)));
    }

    #[cfg(not(feature = "cannoli-install"))]
    #[test]
    fn nothing_opens_outside_the_lab() {
        assert!(!Path::new(LAB_FLASH).exists());
        assert!(matches!(observe_cache(), Err(UbiError::NotTheLab)));
        assert!(matches!(UbiStore::open(), Err(UbiError::NotTheLab)));
    }

    #[test]
    fn observation_rejects_changes_short_reads_and_io_errors() {
        let offsets = [0, VOLUME_LEB_BYTES as u64, 0, VOLUME_LEB_BYTES as u64];
        for bad in 0..4 {
            for short in [false, true] {
                let mut n = 0;
                let result = sample(
                    |buf, offset| {
                        assert_eq!(offset, offsets[n]);
                        n += 1;
                        if n - 1 == bad {
                            if short {
                                return Ok(buf.len() - 1);
                            }
                            return Err(io::Error::from_raw_os_error(libc::EBADMSG));
                        }
                        Ok(buf.len())
                    },
                    || panic!("accepted a partial sample"),
                );
                assert!(matches!(result, Err(UbiError::Io(_))));
                assert_eq!(n, bad + 1);
            }
        }
        for changed in [Some(2), Some(3), None] {
            for stable in [false, true] {
                let mut n = 0;
                let result = sample(
                    |buf, offset| {
                        assert_eq!(offset, offsets[n]);
                        assert_eq!(buf.len(), LEB_SIZE);
                        buf.fill(0xff);
                        if changed == Some(n) {
                            buf[LEB_SIZE - 1] = 0;
                        }
                        n += 1;
                        Ok(buf.len())
                    },
                    || Ok(stable),
                );
                if changed.is_some() || !stable {
                    assert!(matches!(result, Err(UbiError::Changed)));
                } else {
                    let snapshot = result.unwrap();
                    assert!(snapshot.fully_readable() && snapshot.newest().is_none());
                    assert_eq!(n, 4);
                }
            }
        }
    }
}
