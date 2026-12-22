use std::{
    ffi::CString,
    io, mem,
    os::fd::{FromRawFd, OwnedFd, RawFd},
};

fn name(name: &str) -> io::Result<CString> {
    CString::new(name).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

pub fn euid() -> u32 {
    unsafe { libc::geteuid() }
}

pub fn openat(dir: RawFd, path: &str, flags: libc::c_int, mode: u32) -> io::Result<OwnedFd> {
    let path = name(path)?;
    let fd = check(unsafe {
        libc::openat(
            dir,
            path.as_ptr(),
            flags | libc::O_CLOEXEC,
            libc::c_uint::from(mode),
        )
    })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

pub fn lstatat(dir: RawFd, path: &str) -> io::Result<Option<libc::stat>> {
    let path = name(path)?;
    let mut stat: libc::stat = unsafe { mem::zeroed() };
    let result = unsafe { libc::fstatat(dir, path.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) };
    match check(result) {
        Ok(_) => Ok(Some(stat)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn unlinkat(dir: RawFd, path: &str) -> io::Result<()> {
    let path = name(path)?;
    check(unsafe { libc::unlinkat(dir, path.as_ptr(), 0) }).map(drop)
}

pub fn renameat(dir: RawFd, from: &str, to: &str) -> io::Result<()> {
    let from = name(from)?;
    let to = name(to)?;
    check(unsafe { libc::renameat(dir, from.as_ptr(), dir, to.as_ptr()) }).map(drop)
}

pub fn mkdirat(dir: RawFd, path: &str, mode: u32) -> io::Result<bool> {
    let path = name(path)?;
    match check(unsafe { libc::mkdirat(dir, path.as_ptr(), mode) }) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn available(fd: RawFd) -> io::Result<u64> {
    let mut stat: libc::statvfs = unsafe { mem::zeroed() };
    check(unsafe { libc::fstatvfs(fd, &mut stat) })?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

pub fn is_regular(stat: &libc::stat) -> bool {
    stat.st_mode & libc::S_IFMT == libc::S_IFREG
}
