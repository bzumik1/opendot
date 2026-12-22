use std::{
    fs::File,
    io,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

use crate::skip::{invalid, node, number};

pub const VOLUME: &str = "userdata";

const UBI_IOCEBER: u32 = 0x4004_4f01;

#[derive(Debug)]
pub struct Target {
    pub device: PathBuf,
    pub lebs: i32,
}

pub fn find(sysfs: &Path, dev: &Path) -> io::Result<Target> {
    let (node, directory) = node(sysfs, VOLUME)?;
    if std::fs::read_to_string(directory.join("type"))?.trim_end_matches('\n') != "dynamic" {
        return Err(invalid("userdata is not a dynamic volume"));
    }
    let lebs = number::<i32>(&directory, "reserved_ebs")
        .filter(|&lebs| lebs > 0)
        .ok_or_else(|| invalid("userdata has no valid size"))?;
    Ok(Target {
        device: dev.join(node),
        lebs,
    })
}

pub fn each(lebs: i32, mut erase: impl FnMut(i32) -> io::Result<()>) -> io::Result<i32> {
    for leb in 0..lebs {
        erase(leb)?;
    }
    Ok(lebs)
}

pub fn wipe(target: &Target) -> io::Result<i32> {
    let file = File::options()
        .read(true)
        .write(true)
        .open(&target.device)?;
    each(target.lebs, |leb| {
        let result = unsafe { libc::ioctl(file.as_raw_fd(), UBI_IOCEBER as _, &raw const leb) };
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    })
}

#[cfg(test)]
mod tests;
