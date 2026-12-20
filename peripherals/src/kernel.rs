use crate::input::{EventDevice, request_bytes};
use std::{
    ffi::{c_int, c_short, c_ulong, c_void},
    fs::File,
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
    time::Duration,
};

const O_NONBLOCK: c_int = 0o4000;
const POLLIN: c_short = 1;

#[cfg(target_env = "musl")]
type Request = c_int;
#[cfg(not(target_env = "musl"))]
type Request = c_ulong;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

unsafe extern "C" {
    fn ioctl(fd: c_int, request: Request, ...) -> c_int;
    fn poll(fds: *mut PollFd, count: c_ulong, timeout: c_int) -> c_int;
}

pub struct Evdev(File);

impl Evdev {
    pub fn open(path: &Path) -> io::Result<Evdev> {
        File::options()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(path)
            .map(Evdev)
    }

    pub(crate) fn claim_buttons(&self) -> io::Result<()> {
        self.0.try_lock().map_err(Into::into)
    }

    pub fn wait(&self, timeout: Duration) -> io::Result<bool> {
        let mut fd = PollFd {
            fd: self.0.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        let timeout = c_int::try_from(timeout.as_millis()).unwrap_or(c_int::MAX);
        match unsafe { poll(&mut fd, 1, timeout) } {
            -1 => match io::Error::last_os_error() {
                e if e.kind() == io::ErrorKind::Interrupted => Ok(false),
                e => Err(e),
            },
            n => Ok(n > 0),
        }
    }
}

impl EventDevice for Evdev {
    fn device_number(&self) -> io::Result<(u32, u32)> {
        let meta = self.0.metadata()?;
        if !meta.file_type().is_char_device() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a character device",
            ));
        }
        let rdev = meta.rdev();
        let major = (rdev >> 8 & 0xfff) | (rdev >> 32 & !0xfff);
        let minor = (rdev & 0xff) | (rdev >> 12 & !0xff);
        Ok((major as u32, minor as u32))
    }

    fn query(&self, request: u32, buf: &mut [u8]) -> io::Result<usize> {
        if buf.len() < request_bytes(request) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let done = unsafe {
            ioctl(
                self.0.as_raw_fd(),
                request as Request,
                buf.as_mut_ptr().cast::<c_void>(),
            )
        };
        usize::try_from(done).map_err(|_| io::Error::last_os_error())
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
