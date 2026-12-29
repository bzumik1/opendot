use crate::api::{Outcome, Stop};
use crate::core::bytes::{self, Hasher};
use crate::core::stop::plain;
use sha2::Digest as _;
use std::ffi::CString;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const BLOCK: usize = 4_194_304;
pub const READ_LIMIT: u64 = 33_554_432;

pub trait Source: Send + Sync {
    fn size(&self) -> u64;
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Outcome<()>;

    fn read(&self, offset: u64, length: usize) -> Outcome<Vec<u8>> {
        let mut out = vec![0u8; length];
        self.read_at(offset, &mut out)?;
        Ok(out)
    }
}

pub struct BytesSource(pub Vec<u8>);

impl Source for BytesSource {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Outcome<()> {
        let start = offset as usize;
        let end = start
            .checked_add(buffer.len())
            .filter(|end| *end <= self.0.len())
            .ok_or_else(|| plain("read past the end of the data"))?;
        buffer.copy_from_slice(&self.0[start..end]);
        Ok(())
    }
}

pub struct FileSource {
    file: File,
    size: u64,
}

impl Source for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Outcome<()> {
        if offset + buffer.len() as u64 > self.size {
            return Err(plain("read past the end of the file"));
        }
        self.file.read_exact_at(buffer, offset).map_err(|e| {
            Stop::new(
                "E_FILE",
                format!("A file in the session folder could not be read: {e}"),
            )
        })
    }
}

pub struct Writer {
    file: Option<File>,
    parent: OwnedFd,
    part: CString,
    name: CString,
}

impl Writer {
    pub fn write(&mut self, data: &[u8]) -> Outcome<()> {
        self.file
            .as_mut()
            .expect("writer is open")
            .write_all(data)
            .map_err(io_stop)
    }

    pub fn close(mut self) -> Outcome<()> {
        let file = self.file.take().expect("writer is open");
        file.sync_all().map_err(io_stop)?;
        drop(file);
        let status = unsafe {
            libc::renameat(
                self.parent.as_raw_fd(),
                self.part.as_ptr(),
                self.parent.as_raw_fd(),
                self.name.as_ptr(),
            )
        };
        if status != 0 {
            let error = std::io::Error::last_os_error();
            self.discard();
            return Err(io_stop(error));
        }
        let status = unsafe { libc::fsync(self.parent.as_raw_fd()) };
        if status != 0 {
            return Err(io_stop(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn discard(&mut self) {
        unsafe {
            libc::unlinkat(self.parent.as_raw_fd(), self.part.as_ptr(), 0);
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            self.discard();
        }
    }
}

fn io_stop(error: std::io::Error) -> Stop {
    if error.raw_os_error() == Some(libc::ENOSPC) {
        return Stop::new("E_DISK", "The disk is full. Free some space and try again.");
    }
    Stop::new(
        "E_FILE",
        format!("The session folder could not be written: {error}"),
    )
}

fn cstring(text: &str) -> Outcome<CString> {
    CString::new(text).map_err(|_| plain("a file name has a zero byte"))
}

fn sound(path: &str) -> Outcome<Vec<&str>> {
    let parts: Vec<&str> = path.split('/').collect();
    let good = !parts.is_empty()
        && parts.iter().all(|part| {
            !part.is_empty()
                && *part != "."
                && *part != ".."
                && part.len() <= 128
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        });
    if good {
        Ok(parts)
    } else {
        Err(plain(format!("{path} is not a valid session file name.")))
    }
}

fn open_dir(parent: i32, name: &CString, create: bool) -> Outcome<Option<OwnedFd>> {
    if create {
        let made = unsafe { libc::mkdirat(parent, name.as_ptr(), 0o700) };
        if made != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EEXIST) {
                return Err(io_stop(error));
            }
        }
    }
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd >= 0 {
        return Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }));
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOENT) => Ok(None),
        Some(libc::ELOOP) | Some(libc::ENOTDIR) => Err(Stop::new(
            "E_FILE",
            "The session folder holds a link or a file where a folder belongs.",
        )),
        _ => Err(io_stop(error)),
    }
}

pub struct Store {
    label: String,
    root: PathBuf,
    dir: OwnedFd,
}

impl Store {
    pub fn open_session(path: &Path) -> Outcome<Store> {
        let bad = |text: &str| Stop::new("E_SESSION", text.to_owned());
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return Err(bad("The session folder must not be a link."));
            }
            if !meta.is_dir() {
                return Err(bad("The session path is not a folder."));
            }
        } else {
            std::fs::create_dir_all(path).map_err(io_stop)?;
        }
        let absolute = std::fs::canonicalize(path).map_err(io_stop)?;
        let c_path = CString::new(absolute.as_os_str().as_bytes())
            .map_err(|_| bad("The session path is not valid."))?;
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io_stop(std::io::Error::last_os_error()));
        }
        let dir = unsafe { OwnedFd::from_raw_fd(fd) };
        let meta = File::from(dir.try_clone().map_err(io_stop)?)
            .metadata()
            .map_err(io_stop)?;
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(bad("The session folder belongs to another user."));
        }
        if absolute
            .ancestors()
            .any(|folder| folder.join(".git").exists())
        {
            return Err(bad(
                "The session folder is inside a git work tree. Choose a folder outside every repository.",
            ));
        }
        if meta.mode() & 0o077 != 0 {
            let changed = unsafe { libc::fchmod(dir.as_raw_fd(), 0o700) };
            if changed != 0 {
                return Err(io_stop(std::io::Error::last_os_error()));
            }
        }
        let end = Instant::now() + Duration::from_secs(1);
        while unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            if Instant::now() >= end {
                return Err(bad(
                    "This session folder is already open in another program.",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let label = absolute
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "session".to_owned());
        Ok(Store {
            label,
            root: absolute,
            dir,
        })
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn parent(&self, parts: &[&str], create: bool) -> Outcome<Option<OwnedFd>> {
        let mut current = self.dir.try_clone().map_err(io_stop)?;
        for part in parts {
            match open_dir(current.as_raw_fd(), &cstring(part)?, create)? {
                Some(next) => current = next,
                None => return Ok(None),
            }
        }
        Ok(Some(current))
    }

    pub fn open(&self, path: &str) -> Outcome<Option<Box<dyn Source>>> {
        let parts = sound(path)?;
        let (name, dirs) = parts.split_last().expect("path has a name");
        let Some(parent) = self.parent(dirs, false)? else {
            return Ok(None);
        };
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                cstring(name)?.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ENOENT) => Ok(None),
                Some(libc::ELOOP) => Err(Stop::new(
                    "E_FILE",
                    format!("{path} in the session folder is a link and is not used."),
                )),
                _ => Err(io_stop(error)),
            };
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let meta = file.metadata().map_err(io_stop)?;
        if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } {
            return Err(Stop::new(
                "E_FILE",
                format!("{path} in the session folder is not a plain file of this user."),
            ));
        }
        Ok(Some(Box::new(FileSource {
            size: meta.len(),
            file,
        })))
    }

    pub fn create(&self, path: &str) -> Outcome<Writer> {
        let parts = sound(path)?;
        let (name, dirs) = parts.split_last().expect("path has a name");
        let parent = self
            .parent(dirs, true)?
            .ok_or_else(|| plain("the session folder is gone"))?;
        let part = cstring(&format!("{name}.part"))?;
        unsafe {
            libc::unlinkat(parent.as_raw_fd(), part.as_ptr(), 0);
        }
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                part.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io_stop(std::io::Error::last_os_error()));
        }
        Ok(Writer {
            file: Some(unsafe { File::from_raw_fd(fd) }),
            parent,
            part,
            name: cstring(name)?,
        })
    }

    pub fn remove(&self, path: &str) -> Outcome<()> {
        let parts = sound(path)?;
        let (name, dirs) = parts.split_last().expect("path has a name");
        let Some(parent) = self.parent(dirs, false)? else {
            return Ok(());
        };
        let status = unsafe { libc::unlinkat(parent.as_raw_fd(), cstring(name)?.as_ptr(), 0) };
        if status != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ENOENT) {
                return Err(io_stop(error));
            }
        }
        let status = unsafe { libc::fsync(parent.as_raw_fd()) };
        if status != 0 {
            return Err(io_stop(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    pub fn load(&self, path: &str, limit: Option<u64>) -> Outcome<Vec<u8>> {
        let source = self.open(path)?.ok_or_else(|| missing(path))?;
        read_all(source.as_ref(), limit)
    }

    pub fn save(&self, path: &str, data: &[u8]) -> Outcome<()> {
        let mut writer = self.create(path)?;
        writer.write(data)?;
        writer.close()
    }
}

pub fn missing(path: &str) -> Stop {
    Stop::new(
        "E_FILE",
        format!("{path} is missing in the session folder."),
    )
}

pub fn read_all(source: &dyn Source, limit: Option<u64>) -> Outcome<Vec<u8>> {
    if source.size() > limit.unwrap_or(READ_LIMIT) {
        return Err(Stop::new("E_SIZE", "A file is larger than expected."));
    }
    source.read(0, source.size() as usize)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Digest {
    pub bytes: u64,
    pub sha256: String,
    pub full: String,
}

pub fn digest_source(
    source: &dyn Source,
    capacity: u64,
    progress: &mut dyn FnMut(u64),
) -> Outcome<Digest> {
    let mut hash: Hasher = bytes::hasher();
    let size = source.size();
    let mut buffer = vec![0u8; BLOCK.min(size as usize)];
    let mut at = 0u64;
    while at < size {
        let take = (BLOCK as u64).min(size - at) as usize;
        source.read_at(at, &mut buffer[..take])?;
        hash.update(&buffer[..take]);
        at += take as u64;
        progress(at);
    }
    let sha256 = bytes::hex(&hash.clone().finalize());
    let mut rest = capacity.saturating_sub(size);
    let blank = bytes::padded(BLOCK.min(rest as usize));
    while rest > 0 {
        let take = (blank.len() as u64).min(rest) as usize;
        hash.update(&blank[..take]);
        rest -= take as u64;
    }
    Ok(Digest {
        bytes: size,
        sha256,
        full: bytes::hex(&hash.finalize()),
    })
}

pub fn plain_digest(source: &dyn Source) -> Outcome<Digest> {
    digest_source(source, 0, &mut |_| {})
}

struct Prefix<'a>(&'a dyn Source, u64);

impl Source for Prefix<'_> {
    fn size(&self) -> u64 {
        self.1
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Outcome<()> {
        self.0.read_at(offset, buffer)
    }
}

pub fn prefix_digest(source: &dyn Source, length: u64) -> Outcome<String> {
    Ok(plain_digest(&Prefix(source, length))?.sha256)
}

pub fn copy_file(from: &Store, to: &Store, path: &str) -> Outcome<()> {
    let source = from.open(path)?.ok_or_else(|| missing(path))?;
    if let Some(present) = to.open(path)?
        && present.size() == source.size()
        && plain_digest(source.as_ref())?.sha256 == plain_digest(present.as_ref())?.sha256
    {
        return Ok(());
    }
    let mut writer = to.create(path)?;
    let mut buffer = vec![0u8; BLOCK.min(source.size() as usize)];
    let mut at = 0u64;
    while at < source.size() {
        let take = (BLOCK as u64).min(source.size() - at) as usize;
        source.read_at(at, &mut buffer[..take])?;
        writer.write(&buffer[..take])?;
        at += take as u64;
    }
    writer.close()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn folder(name: &str) -> PathBuf {
        let base = std::env::var_os("OPENDOT_TEST_TMP")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let path = base.join(format!("store-{name}-{}", bytes::nonce()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn writes_are_private_and_atomic() {
        let root = folder("atomic");
        let store = Store::open_session(&root.join("s")).unwrap();
        store.save("backup/part.bin", b"hello").unwrap();
        assert_eq!(store.load("backup/part.bin", None).unwrap(), b"hello");
        let file = std::fs::metadata(root.join("s/backup/part.bin")).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
        let dir = std::fs::metadata(root.join("s/backup")).unwrap();
        assert_eq!(dir.permissions().mode() & 0o777, 0o700);
        let mut writer = store.create("backup/other.bin").unwrap();
        writer.write(b"half").unwrap();
        drop(writer);
        assert!(store.open("backup/other.bin").unwrap().is_none());
        assert!(!root.join("s/backup/other.bin.part").exists());
        store.remove("backup/part.bin").unwrap();
        assert!(store.open("backup/part.bin").unwrap().is_none());
    }

    #[test]
    fn links_and_odd_names_are_refused() {
        let root = folder("links");
        let store = Store::open_session(&root.join("s")).unwrap();
        std::fs::write(root.join("target"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("target"), root.join("s/link.bin")).unwrap();
        assert_eq!(store.open("link.bin").err().unwrap().code, "E_FILE");
        std::fs::create_dir(root.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere"), root.join("s/dir")).unwrap();
        assert!(store.create("dir/file.bin").is_err());
        assert!(root.join("elsewhere").read_dir().unwrap().next().is_none());
        for bad in ["../x", "a//b", "/abs", "a/./b", "", "a b", "x\\y"] {
            assert!(store.open(bad).is_err(), "{bad}");
        }
        let link = root.join("link-session");
        std::os::unix::fs::symlink(root.join("s"), &link).unwrap();
        assert_eq!(Store::open_session(&link).err().unwrap().code, "E_SESSION");
    }

    #[test]
    fn one_engine_per_folder_and_no_git() {
        let root = folder("lock");
        let first = Store::open_session(&root.join("s")).unwrap();
        assert_eq!(
            Store::open_session(&root.join("s")).err().unwrap().code,
            "E_SESSION"
        );
        drop(first);
        Store::open_session(&root.join("s")).unwrap();
        std::fs::create_dir_all(root.join("repo/.git")).unwrap();
        assert_eq!(
            Store::open_session(&root.join("repo/inside"))
                .err()
                .unwrap()
                .code,
            "E_SESSION"
        );
    }

    #[test]
    fn digest_pads_to_capacity() {
        let source = BytesSource(vec![1, 2, 3]);
        let digest = digest_source(&source, 10, &mut |_| {}).unwrap();
        let mut full = vec![1u8, 2, 3];
        full.extend_from_slice(&[0xff; 7]);
        assert_eq!(digest.sha256, bytes::sha(&[1, 2, 3]));
        assert_eq!(digest.full, bytes::sha(&full));
        assert_eq!(prefix_digest(&source, 2).unwrap(), bytes::sha(&[1, 2]));
    }
}
