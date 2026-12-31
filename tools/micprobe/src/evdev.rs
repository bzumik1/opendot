use crate::cpld_sysfs::EventNode;
use crate::mute_events::{EVIOCSCLOCKID, EventDevice, KEY_MUTE};
use crate::mute_sensor::{
    EV_SW, Identity, Opener, SwitchDevice, eviocgbit, eviocgid, eviocgname, eviocgphys, eviocgsw,
    ioc_read,
};
use std::io;
use std::path::{Path, PathBuf};

pub const O_NONBLOCK: i32 = 0o4000;
pub const CLOCK_MONOTONIC: i32 = 1;

const INPUT_MAJOR: u64 = 13;
const TEXT_BYTES: u32 = 256;
const ID_BYTES: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub char_device: bool,
    pub rdev: u64,
}

pub trait Syscalls {
    type Fd;
    fn open(&self, path: &Path, flags: i32) -> io::Result<Self::Fd>;
    fn node(&self, fd: &Self::Fd) -> io::Result<Node>;
    fn ioctl(&self, fd: &Self::Fd, request: u64, arg: &mut [u8]) -> io::Result<usize>;
    fn read(&self, fd: &Self::Fd, buf: &mut [u8]) -> io::Result<usize>;
    fn monotonic_ns(&self) -> io::Result<u64>;
}

pub fn is_event_device(node: Node) -> bool {
    let EventNode { major, minor } = EventNode::from_rdev(node.rdev);
    node.char_device && major == INPUT_MAJOR && ((64..96).contains(&minor) || minor >= 256)
}

pub const fn request_bytes(request: u64) -> usize {
    ((request >> 16) & 0x3fff) as usize
}

pub struct Evdev<S: Syscalls> {
    sys: S,
    fd: S::Fd,
    node: Node,
}

impl<S: Syscalls> Evdev<S> {
    fn open(sys: S, path: &Path, flags: i32) -> io::Result<Evdev<S>> {
        let fd = sys.open(path, flags)?;
        let node = sys.node(&fd)?;
        if !node.char_device {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a character device",
            ));
        }
        Ok(Evdev { sys, fd, node })
    }

    fn query(&mut self, request: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.sys.ioctl(&self.fd, request, buf)?;
        if n > buf.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(n)
    }

    fn text(&mut self, request: u64) -> io::Result<String> {
        let mut buf = [0u8; TEXT_BYTES as usize];
        let n = match self.query(request, &mut buf) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            other => other?,
        };
        let end = buf[..n].iter().position(|&b| b == 0).unwrap_or(n);
        Ok(String::from_utf8_lossy(&buf[..end]).into_owned())
    }
}

impl<S: Syscalls> SwitchDevice for Evdev<S> {
    fn name(&mut self) -> io::Result<String> {
        self.text(eviocgname(TEXT_BYTES))
    }

    fn identity(&mut self) -> io::Result<Identity> {
        let name = self.name()?;
        let phys = self.text(eviocgphys(TEXT_BYTES))?;
        let mut id = [0u8; ID_BYTES as usize];
        self.query(eviocgid(), &mut id)?;
        Ok(Identity { name, phys, id })
    }

    fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.query(eviocgbit(0, buf.len() as u32), buf)
    }

    fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.query(eviocgbit(EV_SW as u32, buf.len() as u32), buf)
    }

    fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.query(eviocgsw(buf.len() as u32), buf)
    }
}

pub struct EvdevOpener<S> {
    pub sys: S,
    pub path: PathBuf,
}

impl<S: Syscalls + Clone> Opener for EvdevOpener<S> {
    type Device = Evdev<S>;

    fn open(&mut self) -> io::Result<Evdev<S>> {
        Evdev::open(self.sys.clone(), &self.path, O_NONBLOCK)
    }
}

pub struct EvdevPair<S: Syscalls> {
    events: Evdev<S>,
    state: Evdev<S>,
}

impl<S: Syscalls> SwitchDevice for EvdevPair<S> {
    fn name(&mut self) -> io::Result<String> {
        self.state.name()
    }

    fn identity(&mut self) -> io::Result<Identity> {
        let identity = self.state.identity()?;
        if self.events.identity()? != identity {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the two descriptors are different inputs",
            ));
        }
        Ok(identity)
    }

    fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.state.event_types(buf)
    }

    fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.state.switch_codes(buf)
    }

    fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.state.cached_switch_state(buf)
    }
}

impl<S: Syscalls> EventDevice for EvdevPair<S> {
    fn use_monotonic_clock(&mut self) -> io::Result<()> {
        self.events
            .query(EVIOCSCLOCKID, &mut CLOCK_MONOTONIC.to_ne_bytes())
            .map(|_| ())
    }

    fn require_released_mute_key(&mut self) -> io::Result<()> {
        let mut keys = [0u8; 16];
        let n = self
            .state
            .query(ioc_read(0x18, keys.len() as u32), &mut keys)?;
        let byte = usize::from(KEY_MUTE / 8);
        if n <= byte || keys[byte] & (1 << (KEY_MUTE % 8)) != 0 {
            return Err(io::Error::other("mute key is held or unavailable"));
        }
        Ok(())
    }

    fn read_events(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.events.sys.read(&self.events.fd, buf)
    }
}

pub struct EvdevPairOpener<S> {
    pub sys: S,
    pub path: PathBuf,
}

impl<S: Syscalls + Clone> Opener for EvdevPairOpener<S> {
    type Device = EvdevPair<S>;

    fn open(&mut self) -> io::Result<EvdevPair<S>> {
        let events = Evdev::open(self.sys.clone(), &self.path, O_NONBLOCK)?;
        let state = Evdev::open(self.sys.clone(), &self.path, O_NONBLOCK)?;
        if events.node != state.node {
            return Err(io::Error::other("the input changed between two opens"));
        }
        Ok(EvdevPair { events, state })
    }
}

pub struct BoundPairOpener<S, F> {
    pub pair: EvdevPairOpener<S>,
    pub input: EventNode,
    pub bound: F,
}

impl<S, F> Opener for BoundPairOpener<S, F>
where
    S: Syscalls + Clone,
    F: FnMut() -> io::Result<()>,
{
    type Device = EvdevPair<S>;

    fn open(&mut self) -> io::Result<EvdevPair<S>> {
        let pair = self.pair.open()?;
        for node in [pair.events.node, pair.state.node] {
            if EventNode::from_rdev(node.rdev) != self.input {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the path leads to another input than at the start",
                ));
            }
        }
        (self.bound)()?;
        Ok(pair)
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub mod linux {
    use super::{CLOCK_MONOTONIC, Node, Syscalls, is_event_device, request_bytes};
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
    use std::path::Path;

    #[cfg(target_env = "musl")]
    type Request = c_int;
    #[cfg(not(target_env = "musl"))]
    type Request = std::ffi::c_ulong;

    const O_PATH: c_int = 0o10000000;
    const O_CLOEXEC: c_int = 0o2000000;

    #[repr(C)]
    struct Timespec {
        sec: i64,
        nsec: i64,
    }

    unsafe extern "C" {
        fn open(path: *const c_char, flags: c_int, ...) -> c_int;
        fn ioctl(fd: c_int, request: Request, ...) -> c_int;
        fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    }

    fn pin(path: &Path) -> io::Result<File> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        let fd = unsafe { open(path.as_ptr(), O_PATH | O_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Kernel;

    impl Syscalls for Kernel {
        type Fd = File;

        fn open(&self, path: &Path, flags: i32) -> io::Result<File> {
            let pinned = pin(path)?;
            let node = self.node(&pinned)?;
            if !is_event_device(node) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a Linux input event device",
                ));
            }
            let file = File::options()
                .read(true)
                .custom_flags(flags)
                .open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))?;
            if self.node(&file)? != node {
                return Err(io::Error::other("the input changed while it was opened"));
            }
            Ok(file)
        }

        fn node(&self, fd: &File) -> io::Result<Node> {
            let meta = fd.metadata()?;
            Ok(Node {
                char_device: meta.file_type().is_char_device(),
                rdev: meta.rdev(),
            })
        }

        fn ioctl(&self, fd: &File, request: u64, arg: &mut [u8]) -> io::Result<usize> {
            if arg.len() < request_bytes(request) {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            let r = unsafe {
                ioctl(
                    fd.as_raw_fd(),
                    request as Request,
                    arg.as_mut_ptr().cast::<c_void>(),
                )
            };
            if r < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(r as usize)
            }
        }

        fn read(&self, fd: &File, buf: &mut [u8]) -> io::Result<usize> {
            let mut file = fd;
            file.read(buf)
        }

        fn monotonic_ns(&self) -> io::Result<u64> {
            let mut t = Timespec { sec: 0, nsec: 0 };
            if unsafe { clock_gettime(CLOCK_MONOTONIC, &raw mut t) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(t.sec as u64 * 1_000_000_000 + t.nsec as u64)
        }
    }
}
