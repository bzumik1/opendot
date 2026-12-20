use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

const UBI_IOCEBCH: u32 = 0x4004_4f02;
const DTYPE_UNKNOWN: i8 = 3;

#[repr(C, packed)]
struct LebChange {
    lnum: i32,
    bytes: i32,
    dtype: i8,
    padding: [i8; 7],
}

const _: () = assert!(size_of::<LebChange>() == 16);

pub fn start_leb_change(volume: &File, lnum: i32, bytes: i32) -> io::Result<()> {
    let request = LebChange {
        lnum,
        bytes,
        dtype: DTYPE_UNKNOWN,
        padding: [0; 7],
    };
    let result = unsafe { libc::ioctl(volume.as_raw_fd(), UBI_IOCEBCH as _, &raw const request) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn start_volume_update(volume: &File, bytes: u32) -> io::Result<()> {
    const UBI_IOCVOLUP: u32 = 0x4008_4f00;
    let length = i64::from(bytes);
    let result = unsafe { libc::ioctl(volume.as_raw_fd(), UBI_IOCVOLUP as _, &raw const length) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
