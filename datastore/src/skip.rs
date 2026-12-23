use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    mem::size_of,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

pub const RECORD: usize = 64;
pub const LEB: u32 = 2;
pub const VOLUME: &str = "cache";

const SET: &[u8] = b"opendot-data-skip 1 probing";
const CLEAR: &[u8] = b"opendot-data-skip 1 clear";
const UBI_IOCEBCH: u32 = 0x4004_4f02;

#[repr(C, packed)]
struct LebChange {
    lnum: i32,
    bytes: i32,
    dtype: i8,
    padding: [i8; 7],
}

const _: () = assert!(size_of::<LebChange>() == 16);

#[derive(Debug)]
pub struct Volume {
    pub device: PathBuf,
    pub leb_bytes: u64,
}

pub(crate) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

pub fn record(set: bool) -> [u8; RECORD] {
    let text = if set { SET } else { CLEAR };
    let mut out = [b'\n'; RECORD];
    out[..text.len()].copy_from_slice(text);
    out
}

pub fn marked(bytes: &[u8]) -> bool {
    bytes.get(..RECORD) == Some(&record(true)[..])
}

pub(crate) fn node(sysfs: &Path, volume: &str) -> io::Result<(String, PathBuf)> {
    let mut found = None;
    for entry in fs::read_dir(sysfs)? {
        let entry = entry?;
        let Some(node) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let number = node.strip_prefix("ubi0_").unwrap_or("");
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(name) = fs::read_to_string(entry.path().join("name")) else {
            continue;
        };
        if name.trim_end_matches('\n') != volume {
            continue;
        }
        if found.is_some() {
            return Err(invalid(&format!("more than one volume is named {volume}")));
        }
        found = Some((node, entry.path()));
    }
    found.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("no volume is named {volume}"),
        )
    })
}

pub(crate) fn number<T: std::str::FromStr>(directory: &Path, name: &str) -> Option<T> {
    fs::read_to_string(directory.join(name))
        .ok()?
        .trim_end_matches('\n')
        .parse()
        .ok()
}

pub fn find(sysfs: &Path, dev: &Path) -> io::Result<Volume> {
    let (node, directory) = node(sysfs, VOLUME)?;
    let leb_bytes = number::<u64>(&directory, "usable_eb_size")
        .filter(|&bytes| bytes >= RECORD as u64 && bytes <= i32::MAX as u64)
        .ok_or_else(|| invalid("cache has no valid eraseblock size"))?;
    Ok(Volume {
        device: dev.join(node),
        leb_bytes,
    })
}

pub fn read(volume: &Volume) -> io::Result<bool> {
    let mut file = File::open(&volume.device)?;
    file.seek(SeekFrom::Start(volume.leb_bytes * u64::from(LEB)))?;
    let mut bytes = Vec::with_capacity(RECORD);
    file.take(RECORD as u64).read_to_end(&mut bytes)?;
    Ok(marked(&bytes))
}

pub fn write(volume: &Volume, set: bool) -> io::Result<()> {
    let bytes = record(set);
    let mut file = File::options()
        .read(true)
        .write(true)
        .open(&volume.device)?;
    let request = LebChange {
        lnum: LEB as i32,
        bytes: RECORD as i32,
        dtype: 3,
        padding: [0; 7],
    };
    let result = unsafe { libc::ioctl(file.as_raw_fd(), UBI_IOCEBCH as _, &raw const request) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    file.write_all(&bytes)?;
    drop(file);
    if read(volume)? == set {
        Ok(())
    } else {
        Err(invalid("the skip marker does not read back"))
    }
}

#[cfg(test)]
mod tests;
