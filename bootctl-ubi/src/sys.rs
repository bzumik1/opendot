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

#[cfg(any(not(feature = "volume-update-writer"), feature = "cannoli-install"))]
pub fn erase_leb(volume: &File, lnum: i32) -> io::Result<()> {
    const UBI_IOCEBER: u32 = 0x4004_4f01;
    let result = unsafe { libc::ioctl(volume.as_raw_fd(), UBI_IOCEBER as _, &raw const lnum) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(not(feature = "volume-update-writer"), feature = "cannoli-install"))]
pub fn leb_mapped(volume: &File, lnum: i32) -> io::Result<bool> {
    const UBI_IOCEBISMAP: u32 = 0x8004_4f05;
    match unsafe { libc::ioctl(volume.as_raw_fd(), UBI_IOCEBISMAP as _, &raw const lnum) } {
        0 => Ok(false),
        1 => Ok(true),
        result if result < 0 => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other("unclear slot LEB mapping")),
    }
}

#[cfg(feature = "volume-update-writer")]
pub fn start_volume_update(volume: &File, bytes: u32) -> io::Result<()> {
    const UBI_IOCVOLUP: u32 = 0x4008_4f00;
    let length = i64::from(bytes);
    let result = unsafe { libc::ioctl(volume.as_raw_fd(), UBI_IOCVOLUP as _, &raw const length) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(feature = "install")]
pub fn wait_readable(file: &File, timeout: i32) -> io::Result<()> {
    let mut entry = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    match unsafe { libc::poll(&raw mut entry, 1, timeout) } {
        -1 => Err(io::Error::last_os_error()),
        0 => Err(io::ErrorKind::TimedOut.into()),
        _ if entry.revents & (libc::POLLIN | libc::POLLHUP) != 0 => Ok(()),
        _ => Err(io::Error::other("install input unavailable")),
    }
}

#[cfg(feature = "cannoli-install")]
pub use cannoli::*;

#[cfg(feature = "cannoli-install")]
mod cannoli {
    use std::ffi::CStr;
    use std::io;
    use std::os::fd::RawFd;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    fn check(result: libc::c_int) -> io::Result<()> {
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn detach(command: &mut Command) {
        unsafe {
            command.pre_exec(|| check(libc::setsid()).map(drop));
        }
    }

    pub fn ignore_hangup_and_terminate() {
        for signal in [libc::SIGHUP, libc::SIGTERM] {
            unsafe {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }

    pub fn private_files() -> libc::mode_t {
        unsafe { libc::umask(0o077) }
    }

    pub fn restore_files(mask: libc::mode_t) {
        unsafe {
            libc::umask(mask);
        }
    }

    pub fn readable(fd: RawFd, timeout: i32) -> io::Result<bool> {
        let mut entry = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        match unsafe { libc::poll(&raw mut entry, 1, timeout) } {
            -1 => match io::Error::last_os_error() {
                e if e.kind() == io::ErrorKind::Interrupted => Ok(false),
                e => Err(e),
            },
            0 => Ok(false),
            _ => Ok(true),
        }
    }

    pub fn effective_user() -> u32 {
        unsafe { libc::geteuid() }
    }

    pub fn process() -> u32 {
        unsafe { libc::getpid() as u32 }
    }

    pub fn flush_disks() {
        unsafe { libc::sync() }
    }

    pub fn kill_group(group: u32) {
        unsafe {
            libc::kill(-(group as libc::pid_t), libc::SIGKILL);
        }
    }

    pub fn restart_with(argument: &CStr) -> io::Error {
        let result = unsafe {
            libc::syscall(
                libc::SYS_reboot,
                libc::LINUX_REBOOT_MAGIC1,
                libc::LINUX_REBOOT_MAGIC2,
                libc::LINUX_REBOOT_CMD_RESTART2,
                argument.as_ptr(),
            )
        };
        if result < 0 {
            return io::Error::last_os_error();
        }
        io::Error::other("the restart call returned")
    }

    pub fn restart_normally() -> io::Error {
        let result = unsafe { libc::reboot(libc::RB_AUTOBOOT) };
        if result < 0 {
            return io::Error::last_os_error();
        }
        io::Error::other("the restart call returned")
    }
}
