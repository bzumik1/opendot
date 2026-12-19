use core::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::mem::Fault;
use crate::record::{LEB_SIZE, PAD_BYTE};
use crate::store::{COPIES, IoError, RecordStore};

pub const VOLUME_LEBS: usize = 20;
pub const VOLUME_LEB_BYTES: usize = 258_048;
pub const MIN_IO_BYTES: usize = 4096;

const LOCK_NAME: &str = "lock";
const DEVICE_TREES: [&str; 3] = ["/dev", "/sys", "/proc"];

#[derive(Debug)]
pub enum FileError {
    Io(io::Error),
    DeviceTree(PathBuf),
    NotADirectory(PathBuf),
    NotARegularFile(PathBuf),
    WrongSize { path: PathBuf, bytes: u64 },
    Busy,
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Io(e) => write!(f, "{e}"),
            FileError::DeviceTree(p) => write!(f, "{} is in a device tree", p.display()),
            FileError::NotADirectory(p) => write!(f, "{} is not a directory", p.display()),
            FileError::NotARegularFile(p) => write!(f, "{} is not a regular file", p.display()),
            FileError::WrongSize { path, bytes } => {
                write!(f, "{} has {bytes} bytes", path.display())
            }
            FileError::Busy => write!(f, "another writer holds the volume"),
        }
    }
}

impl std::error::Error for FileError {}

impl From<io::Error> for FileError {
    fn from(e: io::Error) -> Self {
        FileError::Io(e)
    }
}

#[derive(Debug)]
pub struct FileStore {
    dir: PathBuf,
    lock: File,
    read_only: bool,
    powered: bool,
    ops: u64,
    fired: u32,
    faults: Vec<(u64, Fault)>,
}

pub fn leb_path(dir: &Path, lnum: usize) -> PathBuf {
    dir.join(format!("leb-{lnum:02}"))
}

fn new_path(dir: &Path, lnum: usize) -> PathBuf {
    dir.join(format!("leb-{lnum:02}.new"))
}

fn check_dir(dir: &Path) -> Result<PathBuf, FileError> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(FileError::NotADirectory(dir.to_owned()));
    }
    let real = fs::canonicalize(dir)?;
    refuse_device_tree(&real)?;
    Ok(real)
}

fn refuse_device_tree(real: &Path) -> Result<(), FileError> {
    if DEVICE_TREES.iter().any(|t| real.starts_with(t)) {
        return Err(FileError::DeviceTree(real.to_owned()));
    }
    Ok(())
}

fn check_regular(path: &Path) -> Result<u64, FileError> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(FileError::NotARegularFile(path.to_owned()));
    }
    Ok(meta.len())
}

fn create_file(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(data)?;
    file.sync_all()
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn discard_new(dir: &Path) -> io::Result<()> {
    (0..COPIES).try_for_each(|lnum| remove_if_present(&new_path(dir, lnum)))
}

impl Drop for FileStore {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

impl FileStore {
    pub fn create(dir: &Path) -> Result<FileStore, FileError> {
        let parent = match dir.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        refuse_device_tree(&fs::canonicalize(parent)?)?;
        fs::create_dir(dir)?;
        let real = check_dir(dir)?;
        let erased = vec![PAD_BYTE; VOLUME_LEB_BYTES];
        for lnum in 0..VOLUME_LEBS {
            create_file(&leb_path(&real, lnum), &erased)?;
        }
        create_file(&real.join(LOCK_NAME), &[])?;
        File::open(&real)?.sync_all()?;
        FileStore::open(dir)
    }

    pub fn open(dir: &Path) -> Result<FileStore, FileError> {
        let dir = check_dir(dir)?;
        let lock_path = dir.join(LOCK_NAME);
        check_regular(&lock_path)?;
        let lock = File::open(&lock_path)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(FileError::Busy),
            Err(TryLockError::Error(e)) => return Err(FileError::Io(e)),
        }
        for lnum in 0..VOLUME_LEBS {
            let path = leb_path(&dir, lnum);
            let bytes = check_regular(&path)?;
            if bytes != VOLUME_LEB_BYTES as u64 {
                return Err(FileError::WrongSize { path, bytes });
            }
        }
        discard_new(&dir)?;
        Ok(FileStore {
            dir,
            lock,
            read_only: false,
            powered: true,
            ops: 0,
            fired: 0,
            faults: Vec::new(),
        })
    }

    pub fn inject(&mut self, at_op: u64, fault: Fault) {
        self.faults.push((at_op, fault));
    }

    pub fn clear_faults(&mut self) {
        self.faults.clear();
    }

    pub fn reattach(&mut self) -> io::Result<()> {
        discard_new(&self.dir)?;
        self.read_only = false;
        Ok(())
    }

    pub fn ops(&self) -> u64 {
        self.ops
    }

    pub fn fired(&self) -> u32 {
        self.fired
    }

    pub fn powered(&self) -> bool {
        self.powered
    }

    pub fn read_only(&self) -> bool {
        self.read_only
    }

    pub fn cut_power(&mut self) -> IoError {
        self.powered = false;
        IoError::PowerLost
    }

    fn next_op(&mut self, applies: fn(Fault) -> bool) -> Result<Option<Fault>, IoError> {
        if !self.powered {
            return Err(IoError::PowerLost);
        }
        let index = self.ops;
        self.ops += 1;
        let fault = self
            .faults
            .iter()
            .find(|(at, f)| *at == index && applies(*f))
            .map(|(_, f)| *f);
        self.fired += u32::from(fault.is_some());
        Ok(fault)
    }

    fn read_leb(&self, lnum: usize) -> Result<Vec<u8>, FileError> {
        let path = leb_path(&self.dir, lnum);
        let bytes = check_regular(&path)?;
        if bytes != VOLUME_LEB_BYTES as u64 {
            return Err(FileError::WrongSize { path, bytes });
        }
        let mut data = vec![0; LEB_SIZE];
        File::open(&path)?.read_exact(&mut data)?;
        Ok(data)
    }

    fn write_new(&self, lnum: usize, data: &[u8]) -> io::Result<()> {
        let path = new_path(&self.dir, lnum);
        remove_if_present(&path)?;
        create_file(&path, data)
    }

    fn map_new(&self, lnum: usize) -> io::Result<()> {
        fs::rename(new_path(&self.dir, lnum), leb_path(&self.dir, lnum))?;
        File::open(&self.dir)?.sync_all()
    }

    fn replace(&self, lnum: usize, leb: &[u8]) -> io::Result<()> {
        self.write_new(lnum, leb)?;
        self.map_new(lnum)
    }

    fn fail_write(&mut self) -> IoError {
        self.read_only = true;
        IoError::Write
    }
}

impl RecordStore for FileStore {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        if lnum >= COPIES {
            return Err(IoError::Read);
        }
        let fault = self.next_op(Fault::hits_read)?;
        match fault {
            Some(f) if f.is_power_cut() => return Err(self.cut_power()),
            Some(Fault::ReadFails) => return Err(IoError::Read),
            _ => {}
        }
        let mut data = self.read_leb(lnum).map_err(|_| IoError::Read)?;
        match fault {
            Some(Fault::ReadCorrupt { offset, xor }) => {
                if let Some(b) = data.get_mut(offset) {
                    *b ^= xor;
                }
            }
            Some(Fault::ReadShort(len)) => data.truncate(len),
            _ => {}
        }
        Ok(data)
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        if lnum >= COPIES || data.len() != LEB_SIZE {
            return Err(IoError::Write);
        }
        if self.powered && self.read_only {
            return Err(IoError::ReadOnly);
        }
        let fault = self.next_op(Fault::hits_change)?;
        let mut leb = vec![PAD_BYTE; VOLUME_LEB_BYTES];
        leb[..LEB_SIZE].copy_from_slice(data);
        if let Some(Fault::WriteLandsCorrupt { offset, xor }) = fault
            && let Some(b) = leb.get_mut(offset)
        {
            *b ^= xor;
        }
        let done = match fault {
            Some(Fault::PowerCutBefore) => return Err(self.cut_power()),
            Some(Fault::PowerCutTorn(n)) => self.write_new(lnum, &leb[..n.min(leb.len())]),
            Some(Fault::WriteFails) => return Err(self.fail_write()),
            _ => self.replace(lnum, &leb),
        };
        if done.is_err() {
            return Err(self.fail_write());
        }
        match fault {
            Some(f) if f.is_power_cut() => Err(self.cut_power()),
            Some(Fault::WriteFailsLanded) => Err(self.fail_write()),
            _ => Ok(()),
        }
    }
}

#[test]
fn dropping_the_store_releases_the_writer_even_with_a_duplicate_descriptor() {
    let dir = std::env::temp_dir().join(format!("opendot-store-{}", std::process::id()));
    let store = FileStore::create(&dir).unwrap();
    let duplicate = store.lock.try_clone().unwrap();
    assert!(matches!(FileStore::open(&dir), Err(FileError::Busy)));
    drop(store);
    let reopened = FileStore::open(&dir);
    drop(duplicate);
    fs::remove_dir_all(&dir).unwrap();
    reopened.unwrap();
}
