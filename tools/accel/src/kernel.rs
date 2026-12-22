use crate::{
    Error, Result,
    tap::{EventSource, RECORD, Wake},
};
use std::{
    ffi::c_int,
    fs::File,
    io, mem,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    ptr,
    time::{Duration, Instant},
};

const GET_EVENT_FD: libc::Ioctl = 0x8004_6990u32 as libc::Ioctl;
const BATCH: usize = RECORD * 32;
const CHECK: Duration = Duration::from_secs(1);

pub struct Reader {
    events: OwnedFd,
    signals: OwnedFd,
    deadline: Option<Instant>,
    previous: libc::sigset_t,
}

fn io_error(place: &str) -> Error {
    Error::Io(place.into(), io::Error::last_os_error())
}

impl Reader {
    pub fn open(path: &Path, timeout: Option<Duration>) -> Result<Reader> {
        let place = path.display().to_string();
        let file = File::open(path).map_err(|e| Error::Io(place.clone(), e))?;
        let mut fd: c_int = -1;
        if unsafe { libc::ioctl(file.as_raw_fd(), GET_EVENT_FD, &mut fd) } < 0 {
            return Err(io_error(&place));
        }
        let events = unsafe { OwnedFd::from_raw_fd(fd) };
        Reader::from_fd(events, timeout)
    }

    pub fn from_fd(events: OwnedFd, timeout: Option<Duration>) -> Result<Reader> {
        let mut set: libc::sigset_t = unsafe { mem::zeroed() };
        let mut previous: libc::sigset_t = unsafe { mem::zeroed() };
        unsafe {
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGHUP);
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigaddset(&mut set, libc::SIGTERM);
        }
        let flags = unsafe { libc::fcntl(events.as_raw_fd(), libc::F_GETFL) };
        if flags < 0
            || unsafe { libc::fcntl(events.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) }
                < 0
        {
            return Err(io_error("event fd"));
        }
        let code = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut previous) };
        if code != 0 {
            return Err(Error::Io(
                "pthread_sigmask".into(),
                io::Error::from_raw_os_error(code),
            ));
        }
        let fd = unsafe { libc::signalfd(-1, &set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK) };
        if fd < 0 {
            let error = io_error("signalfd");
            unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &previous, ptr::null_mut()) };
            return Err(error);
        }
        Ok(Reader {
            events,
            signals: unsafe { OwnedFd::from_raw_fd(fd) },
            deadline: timeout.and_then(|t| Instant::now().checked_add(t)),
            previous,
        })
    }

    fn timeout_ms(&self) -> c_int {
        let left = self.deadline.map_or(CHECK, |deadline| {
            deadline
                .saturating_duration_since(Instant::now())
                .min(CHECK)
        });
        left.as_nanos().div_ceil(1_000_000) as c_int
    }

    fn take_signal(&self) {
        let mut info = [0u8; mem::size_of::<libc::signalfd_siginfo>()];
        unsafe {
            libc::read(
                self.signals.as_raw_fd(),
                info.as_mut_ptr().cast(),
                info.len(),
            )
        };
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.previous, ptr::null_mut()) };
    }
}

impl EventSource for Reader {
    fn wait(&mut self) -> Result<Wake> {
        loop {
            let mut fds = [
                libc::pollfd {
                    fd: self.events.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.signals.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, self.timeout_ms()) };
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(io_error("poll"));
            }
            if ready == 0 || fds[0].revents != 0 {
                let mut buf = [0u8; BATCH];
                let n = unsafe {
                    libc::read(self.events.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len())
                };
                if n < 0 {
                    let error = io::Error::last_os_error();
                    match error.raw_os_error() {
                        Some(libc::EINTR | libc::EAGAIN) => {
                            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                                return Ok(Wake::Timeout);
                            }
                            continue;
                        }
                        Some(libc::ENODEV) => return Err(Error::Gone),
                        _ => return Err(Error::Io("event fd".into(), error)),
                    }
                }
                if n == 0 {
                    return Err(Error::Gone);
                }
                return Ok(Wake::Events(buf[..n as usize].to_vec()));
            }
            self.take_signal();
            return Ok(Wake::Stopped);
        }
    }
}
