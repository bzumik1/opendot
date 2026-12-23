use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::Path;

pub const VOLUP: u32 = 0x4008_4f00;
pub const EBER: u32 = 0x4004_4f01;
pub const EBCH: u32 = 0x4004_4f02;
pub const EBMAP: u32 = 0x4008_4f03;
pub const EBUNMAP: u32 = 0x4004_4f04;
pub const SETVOLPROP: u32 = 0x4010_4f06;
pub const RMVOL: u32 = 0x4004_6f01;
pub const RSVOL: u32 = 0x400c_6f02;
pub const ATT: u32 = 0x4018_6f40;
pub const DET: u32 = 0x4004_6f41;
pub const MEMERASE: u32 = 0x4008_4d02;
pub const MEMSETBADBLOCK: u32 = 0x4008_4d0c;

pub fn call<T>(file: &File, request: u32, argument: &T) -> io::Result<i32> {
    match unsafe { libc::ioctl(file.as_raw_fd(), request as _, std::ptr::from_ref(argument)) } {
        result if result < 0 => Err(io::Error::last_os_error()),
        result => Ok(result),
    }
}

pub fn open(path: impl AsRef<Path>, read: bool, write: bool) -> io::Result<File> {
    OpenOptions::new().read(read).write(write).open(path)
}

pub fn volume(id: u32) -> io::Result<File> {
    open(format!("/dev/ubi0_{id}"), true, true)
}

#[repr(C, packed)]
struct LebChange {
    lnum: i32,
    bytes: i32,
    dtype: i8,
    padding: [i8; 7],
}

pub fn change(id: u32, lnum: i32, data: &[u8]) -> io::Result<()> {
    let mut file = volume(id)?;
    let request = LebChange {
        lnum,
        bytes: data.len() as i32,
        dtype: 3,
        padding: [0; 7],
    };
    call(&file, EBCH, &request)?;
    if data.is_empty() {
        return Ok(());
    }
    let mut left = data;
    while !left.is_empty() {
        match file.write(left)? {
            0 => return Err(io::ErrorKind::WriteZero.into()),
            n => left = &left[n..],
        }
    }
    Ok(())
}

pub fn erase(id: u32, lnum: i32) -> io::Result<()> {
    call(&volume(id)?, EBER, &lnum).map(|_| ())
}

pub fn unmap(id: u32, lnum: i32) -> io::Result<()> {
    call(&volume(id)?, EBUNMAP, &lnum).map(|_| ())
}

#[repr(C)]
struct Attach {
    ubi_num: i32,
    mtd_num: i32,
    vid_hdr_offset: i32,
    max_beb_per1024: i16,
    padding: [i8; 10],
}

pub fn attach(ubi: i32, mtd: i32) -> io::Result<()> {
    let request = Attach {
        ubi_num: ubi,
        mtd_num: mtd,
        vid_hdr_offset: 0,
        max_beb_per1024: 0,
        padding: [0; 10],
    };
    call(&open("/dev/ubi_ctrl", true, true)?, ATT, &request)?;
    Ok(())
}
