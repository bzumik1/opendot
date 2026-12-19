use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use bootctl::identity::{BuildIdentity, SystemId, hex};
use sha2::{Digest, Sha256};

use crate::approved::Package;

pub const CHUNK: usize = 64 * 1024;

pub fn open_regular(path: &Path, options: &OpenOptions) -> io::Result<File> {
    let named = fs::symlink_metadata(path)?;
    if !named.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    if (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
        return Err(io::Error::other("replaced while it was opened"));
    }
    Ok(file)
}

pub fn read_only(path: &Path) -> io::Result<File> {
    open_regular(path, OpenOptions::new().read(true))
}

pub fn digest(file: &mut File, limit: u64) -> io::Result<(u64, [u8; 32])> {
    file.rewind()?;
    let mut buffer = [0; CHUNK];
    let mut hash = Sha256::new();
    let mut bytes = 0;
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok((bytes, hash.finalize().into())),
            n => {
                hash.update(&buffer[..n]);
                bytes += n as u64;
            }
        }
        if bytes > limit {
            return Err(io::Error::other("longer than its limit"));
        }
    }
}

#[derive(Debug)]
pub struct Sources {
    system: File,
    fit: File,
}

pub fn system_path(builds: &Path, package: &Package) -> PathBuf {
    builds.join(format!("{}.sqfs", hex(&package.identity.system.sha256)))
}

pub fn fit_path(builds: &Path, package: &Package) -> PathBuf {
    builds.join(format!("{}.itb", hex(&package.identity.fit_sha256)))
}

impl Sources {
    pub fn open(builds: &Path, package: &Package) -> io::Result<Sources> {
        let mut sources = Sources {
            system: read_only(&system_path(builds, package))?,
            fit: read_only(&fit_path(builds, package))?,
        };
        let (system_bytes, system) =
            digest(&mut sources.system, package.identity.system.bytes.into())?;
        let (fit_bytes, fit) = digest(&mut sources.fit, package.fit_bytes.into())?;
        let found = Package {
            fit_bytes: u32::try_from(fit_bytes).map_err(io::Error::other)?,
            identity: BuildIdentity {
                fit_sha256: fit,
                system: SystemId {
                    bytes: u32::try_from(system_bytes).map_err(io::Error::other)?,
                    sha256: system,
                },
            },
        };
        if found != *package {
            return Err(io::Error::other("not the approved build"));
        }
        Ok(sources)
    }

    pub fn send(&mut self, package: &Package, to: &mut impl Write) -> io::Result<()> {
        copy(&mut self.system, package.identity.system.bytes.into(), to)?;
        copy(&mut self.fit, package.fit_bytes.into(), to)
    }
}

fn copy(file: &mut File, bytes: u64, to: &mut impl Write) -> io::Result<()> {
    file.rewind()?;
    let mut buffer = [0; CHUNK];
    let mut from = file.take(bytes);
    let mut sent = 0;
    while sent < bytes {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        to.write_all(&buffer[..n])?;
        sent += n as u64;
    }
    Ok(())
}
