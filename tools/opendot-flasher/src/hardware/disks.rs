use crate::core::bytes::{nonce, sha};
use crate::core::simple::outside::{Disk, Disks};
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub disk: Option<String>,
    pub mounted: bool,
    pub writable: bool,
    pub free: u64,
}

type Look = Box<dyn Fn(&Path) -> Option<Volume> + Send + Sync>;

pub struct SystemDisks {
    roots: Vec<PathBuf>,
    system: PathBuf,
    salt: String,
    look: Look,
}

impl Default for SystemDisks {
    fn default() -> Self {
        Self::with(roots(), PathBuf::from("/"), Box::new(look))
    }
}

#[cfg(target_os = "macos")]
fn roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/Volumes")]
}

#[cfg(not(target_os = "macos"))]
fn roots() -> Vec<PathBuf> {
    let user = std::env::var("USER").unwrap_or_default();
    if user.is_empty() || user.contains('/') || user.starts_with('.') {
        return Vec::new();
    }
    ["/media", "/run/media"]
        .map(|base| Path::new(base).join(&user))
        .to_vec()
}

fn space(path: &CString) -> Option<(u64, bool)> {
    let mut found: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut found) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    let free = (found.f_bavail as u64).saturating_mul(found.f_frsize as u64);
    let writable = found.f_flag & libc::ST_RDONLY == 0
        && unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0;
    Some((free, writable))
}

#[cfg(target_os = "macos")]
fn device(path: &CString, _number: u64) -> Option<(Option<String>, bool)> {
    let mut found: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut found) } != 0 {
        return None;
    }
    let from = unsafe { std::ffi::CStr::from_ptr(found.f_mntfromname.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let shown = found.f_flags & libc::MNT_DONTBROWSE as u32 == 0;
    Some((Some(whole_disk(&from)), shown))
}

#[cfg(target_os = "macos")]
fn whole_disk(from: &str) -> String {
    let Some(rest) = from.strip_prefix("/dev/disk") else {
        return from.to_owned();
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    format!("disk{digits}")
}

#[cfg(not(target_os = "macos"))]
fn device(_path: &CString, number: u64) -> Option<(Option<String>, bool)> {
    let (major, minor) = (libc::major(number), libc::minor(number));
    let name = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}"))
        .ok()
        .and_then(|block| {
            let whole = if block.join("partition").exists() {
                block.parent()?
            } else {
                &block
            };
            Some(whole.file_name()?.to_string_lossy().into_owned())
        });
    Some((name, true))
}

fn look(path: &Path) -> Option<Volume> {
    let number = fs::metadata(path).ok()?.dev();
    let above = path.parent().and_then(|parent| fs::metadata(parent).ok());
    let text = CString::new(path.as_os_str().as_bytes()).ok()?;
    let (free, writable) = space(&text)?;
    let (disk, shown) = device(&text, number)?;
    Some(Volume {
        disk,
        mounted: shown && above.is_none_or(|above| above.dev() != number),
        writable,
        free,
    })
}

impl SystemDisks {
    pub fn with(roots: Vec<PathBuf>, system: PathBuf, look: Look) -> Self {
        Self {
            roots,
            system,
            salt: nonce(),
            look,
        }
    }

    fn found(&self, path: PathBuf, taken: &[Option<String>]) -> Option<Disk> {
        if !fs::symlink_metadata(&path).ok()?.is_dir() {
            return None;
        }
        let volume = (self.look)(&path)?;
        let known = volume.disk.is_some();
        if !volume.mounted || !volume.writable || !known || taken.contains(&volume.disk) {
            return None;
        }
        let name: String = path
            .file_name()?
            .to_string_lossy()
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        let mut seed = self.salt.clone().into_bytes();
        seed.extend_from_slice(path.as_os_str().as_bytes());
        Some(Disk {
            id: sha(&seed)[..16].to_owned(),
            name,
            free: volume.free,
            path,
        })
    }
}

impl Disks for SystemDisks {
    fn list(&self, session: &Path) -> Vec<Disk> {
        let (Some(session), Some(system)) = ((self.look)(session), (self.look)(&self.system))
        else {
            return Vec::new();
        };
        let taken = [session.disk, system.disk];
        let mut out: Vec<Disk> = self
            .roots
            .iter()
            .filter_map(|root| fs::read_dir(root).ok())
            .flatten()
            .filter_map(|entry| self.found(entry.ok()?.path(), &taken))
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }
}
