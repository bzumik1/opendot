mod publication;
#[cfg(feature = "improv-store")]
use super::{Settings, packet};
#[cfg(feature = "improv-store")]
use ring::pbkdf2;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
#[cfg(feature = "improv-store")]
use std::{io::Write, num::NonZeroU32};

const ACTIVE: &str = "wpa_supplicant.conf";
const OLD: &str = "wpa_supplicant.conf.prev";
#[cfg(feature = "improv-store")]
const STAGE: &str = "wpa_supplicant.conf.new";
const LIMIT: u64 = 512;
const START: &[u8] = b"ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\nssid=";
const MIDDLE: &[u8] = b"\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=";

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn hex(out: &mut Vec<u8>, bytes: &[u8]) {
    const DIGITS: &[u8] = b"0123456789abcdef";
    for b in bytes {
        out.push(DIGITS[usize::from(b >> 4)]);
        out.push(DIGITS[usize::from(b & 15)]);
    }
}

#[cfg(feature = "improv-store")]
fn render(ssid: &[u8], key: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(LIMIT as usize);
    out.extend_from_slice(START);
    hex(&mut out, ssid);
    out.extend_from_slice(MIDDLE);
    hex(&mut out, key);
    out.extend_from_slice(b"\n}\n");
    let sum = Sha256::digest(&out);
    out.extend_from_slice(b"# opendot-sha256=");
    hex(&mut out, sum.as_ref());
    out.push(b'\n');
    out
}

#[cfg(feature = "improv-store")]
fn config(s: Settings<'_>) -> io::Result<Vec<u8>> {
    packet::checked(s.ssid, s.passphrase).map_err(|_| invalid())?;
    let mut psk = [0; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA1,
        NonZeroU32::new(4096).unwrap(),
        s.ssid,
        s.passphrase,
        &mut psk,
    );
    let bytes = render(s.ssid, &psk);
    psk.fill(0);
    std::hint::black_box(&psk);
    Ok(bytes)
}

fn valid(bytes: &[u8]) -> bool {
    let Some(rest) = bytes.strip_prefix(START) else {
        return false;
    };
    let Some(n) = rest.iter().position(|&b| b == b'\n') else {
        return false;
    };
    if !(2..=64).contains(&n) || n % 2 != 0 {
        return false;
    }
    let Some(key) = rest[n..].strip_prefix(MIDDLE).and_then(|s| s.get(..64)) else {
        return false;
    };
    let lower = |b: &u8| b.is_ascii_digit() || (b'a'..=b'f').contains(b);
    if !rest[..n].iter().chain(key).all(lower) {
        return false;
    }
    let mut ssid = Vec::with_capacity(32);
    for pair in rest[..n].as_chunks::<2>().0 {
        ssid.push(u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap());
    }
    let Ok(text) = std::str::from_utf8(&ssid) else {
        return false;
    };
    if text.chars().any(char::is_control) {
        return false;
    }
    let end = START.len() + n + MIDDLE.len() + 64;
    let Some(tail) = bytes[end..].strip_prefix(b"\n}\n# opendot-sha256=") else {
        return false;
    };
    let sum = Sha256::digest(&bytes[..end + 3]);
    let mut expected = Vec::with_capacity(65);
    hex(&mut expected, sum.as_ref());
    expected.push(b'\n');
    tail == expected
}

pub struct Store {
    dir: File,
    original: PathBuf,
}

fn private(meta: &Metadata, mode: u32) -> io::Result<()> {
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o7777 != mode {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn file_ok(meta: &Metadata) -> io::Result<()> {
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    private(meta, 0o600)
}

impl Store {
    pub fn open(path: &Path) -> io::Result<Self> {
        let dir = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        private(&dir.metadata()?, 0o700)?;
        dir.try_lock()?;
        Ok(Self {
            dir,
            original: path.to_owned(),
        })
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        let pinned = self.dir.metadata()?;
        private(&pinned, 0o700)?;
        let current = fs::symlink_metadata(&self.original)?;
        if (pinned.dev(), pinned.ino()) != (current.dev(), current.ino()) {
            return Err(invalid());
        }
        Ok(Path::new("/proc/self/fd")
            .join(self.dir.as_raw_fd().to_string())
            .join(name))
    }

    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let path = self.path(name)?;
        match fs::symlink_metadata(&path) {
            Ok(m) => file_ok(&m)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        file_ok(&file.metadata()?)?;
        let mut bytes = Vec::with_capacity(LIMIT as usize + 1);
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if !valid(&bytes) {
            return Err(invalid());
        }
        Ok(Some(bytes))
    }

    pub fn load(&self) -> io::Result<Vec<u8>> {
        match self.read(ACTIVE) {
            Ok(Some(bytes)) => Ok(bytes),
            Ok(None) => self
                .read(OLD)?
                .ok_or_else(|| io::ErrorKind::NotFound.into()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => self.read(OLD)?.ok_or(e),
            Err(e) => Err(e),
        }
    }

    #[cfg(feature = "improv-store")]
    fn replace(
        &self,
        name: &str,
        bytes: &[u8],
        checkpoint: &mut impl FnMut(&str, bool) -> io::Result<()>,
    ) -> io::Result<()> {
        let stage = self.path(STAGE)?;
        match fs::symlink_metadata(&stage) {
            Ok(meta) => {
                file_ok(&meta)?;
                fs::remove_file(&stage)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&stage)?;
        file_ok(&file.metadata()?)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        if self.read(STAGE)?.as_deref() != Some(bytes) {
            return Err(invalid());
        }
        checkpoint(name, false)?;
        fs::rename(&stage, self.path(name)?)?;
        checkpoint(name, true)?;
        self.dir.sync_all()
    }

    #[cfg(feature = "improv-store")]
    fn update(
        &self,
        s: Settings<'_>,
        mut checkpoint: impl FnMut(&str, bool) -> io::Result<()>,
    ) -> io::Result<Vec<u8>> {
        let next = config(s)?;
        let active = self.read(ACTIVE);
        let previous = match self.read(OLD) {
            Err(e) if e.kind() == io::ErrorKind::InvalidData && matches!(active, Ok(Some(_))) => {
                None
            }
            result => result?,
        };
        match active {
            Ok(Some(bytes)) => {
                if bytes == next {
                    self.dir.sync_all()?;
                    return Ok(next);
                }
                self.replace(OLD, &bytes, &mut checkpoint)?;
            }
            Ok(None) => (),
            Err(e) if e.kind() == io::ErrorKind::InvalidData && previous.is_some() => (),
            Err(e) => return Err(e),
        }
        self.replace(ACTIVE, &next, &mut checkpoint)?;
        Ok(next)
    }

    #[cfg(feature = "improv-store")]
    pub fn save(&self, s: Settings<'_>) -> io::Result<()> {
        self.update(s, |_, _| Ok(())).map(drop)
    }
}

#[cfg(all(test, feature = "improv-store"))]
mod tests;
