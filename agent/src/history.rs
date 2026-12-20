use opendot_peripherals::health::{FAULTS, History};
use std::{
    fs::{DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt},
    path::Path,
    time::Duration,
};

const FILE: &str = "ring-faults";
const FORMAT: &str = "opendot-ring-faults 1";
const SIZE: usize = 256;

pub type Clock = fn() -> io::Result<Duration>;

#[derive(Debug, PartialEq, Eq)]
struct Record {
    boot: String,
    held: bool,
    faults: Vec<u64>,
}

impl Record {
    fn encode(&self) -> Option<Vec<u8>> {
        let faults: Vec<_> = self.faults.iter().map(u64::to_string).collect();
        let body = format!(
            "{FORMAT}\n{}\n{}\n{}\n",
            self.boot,
            u8::from(self.held),
            faults.join(" ")
        );
        let body = format!("{body}{:016x}\n", sum(body.as_bytes()));
        let bytes = format!("{body:<width$}\n", width = SIZE - 1).into_bytes();
        (bytes.len() == SIZE).then_some(bytes)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut lines = str::from_utf8(bytes).ok()?.lines().skip(1);
        let record = Self {
            boot: lines.next()?.into(),
            held: lines.next()? == "1",
            faults: lines
                .next()?
                .split_whitespace()
                .map(|at| at.parse().ok())
                .collect::<Option<_>>()?,
        };
        (record.faults.len() <= FAULTS && record.encode()? == bytes).then_some(record)
    }
}

fn sum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn nanoseconds(time: Duration) -> io::Result<u64> {
    u64::try_from(time.as_nanos()).map_err(io::Error::other)
}

#[derive(Debug)]
pub struct Store {
    file: File,
    _lock: File,
    boot: String,
    clock: Clock,
}

impl Store {
    pub fn share_lock(&self) -> io::Result<File> {
        self._lock.try_clone()
    }

    pub fn open(directory: &Path) -> Result<(Self, History), String> {
        let shown = directory.display();
        let failed = |e: io::Error| format!("cannot use --ring-history {shown}: {e}");
        match DirBuilder::new().mode(0o700).create(directory) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(failed(e)),
            _ => {}
        }
        if !system::in_memory(&File::open(directory).map_err(failed)?).map_err(failed)? {
            return Err(format!("--ring-history {shown} is not on a tmpfs"));
        }
        let boot = system::boot().map_err(failed)?;
        Self::with(directory, boot, system::since_boot)
    }

    pub fn with(directory: &Path, boot: String, clock: Clock) -> Result<(Self, History), String> {
        let shown = directory.display();
        let failed = |e: io::Error| format!("cannot use --ring-history {shown}: {e}");
        let lock = File::open(directory).map_err(failed)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(format!("--ring-history {shown} is used by another agent"));
            }
            Err(TryLockError::Error(e)) => return Err(failed(e)),
        }
        let path = directory.join(FILE);
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let (file, new) = match options.open(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                (options.create_new(true).open(&path).map_err(failed)?, true)
            }
            file => (file.map_err(failed)?, false),
        };
        if !file.metadata().map_err(failed)?.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        let store = Self {
            file,
            _lock: lock,
            boot,
            clock,
        };
        let history = if new {
            History::default()
        } else {
            store.load().map_err(failed)?
        };
        store.save(&history).map_err(failed)?;
        Ok((store, history))
    }

    fn load(&self) -> io::Result<History> {
        let unreadable = || {
            eprintln!("panel: the history of the ring's faults is damaged, taken as too many");
            History {
                held: true,
                faults: Vec::new(),
            }
        };
        let mut bytes = Vec::new();
        (&self.file).take(SIZE as u64 + 1).read_to_end(&mut bytes)?;
        let Some(record) = Record::decode(&bytes) else {
            return Ok(unreadable());
        };
        if record.boot != self.boot {
            return Ok(History::default());
        }
        let now = nanoseconds((self.clock)()?)?;
        let ages: Option<Vec<_>> = record
            .faults
            .iter()
            .map(|at| now.checked_sub(*at).map(Duration::from_nanos))
            .collect();
        Ok(ages.map_or_else(unreadable, |faults| History {
            held: record.held,
            faults,
        }))
    }

    pub fn save(&self, history: &History) -> io::Result<()> {
        self.write(history).inspect_err(|_| {
            let _ = self.file.set_len(0);
        })
    }

    fn write(&self, history: &History) -> io::Result<()> {
        let now = (self.clock)()?;
        let record = Record {
            boot: self.boot.clone(),
            held: history.held,
            faults: history
                .faults
                .iter()
                .map(|age| nanoseconds(now.saturating_sub(*age)))
                .collect::<io::Result<_>>()?,
        };
        let bytes = record
            .encode()
            .ok_or_else(|| io::Error::other("the history does not fit"))?;
        self.file.write_all_at(&bytes, 0)?;
        self.file.set_len(SIZE as u64)
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::{
        fs::{self, File},
        io,
        mem::MaybeUninit,
        os::fd::AsRawFd,
        time::Duration,
    };

    const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

    pub fn boot() -> io::Result<String> {
        let text = fs::read_to_string(BOOT_ID)?;
        let id = text.trim();
        if id.len() != 36 || !id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit()) {
            return Err(io::Error::other("the kernel gave no boot id"));
        }
        Ok(id.into())
    }

    pub fn since_boot() -> io::Result<Duration> {
        let mut time = MaybeUninit::<libc::timespec>::uninit();
        if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, time.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let time = unsafe { time.assume_init() };
        let seconds = u64::try_from(time.tv_sec).map_err(io::Error::other)?;
        let nanoseconds = u32::try_from(time.tv_nsec).map_err(io::Error::other)?;
        Ok(Duration::new(seconds, nanoseconds))
    }

    pub fn in_memory(directory: &File) -> io::Result<bool> {
        let mut found = MaybeUninit::<libc::statfs>::uninit();
        if unsafe { libc::fstatfs(directory.as_raw_fd(), found.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let found = unsafe { found.assume_init() };
        Ok(i128::from(found.f_type) == i128::from(libc::TMPFS_MAGIC))
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    use std::{fs::File, io, time::Duration};

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::other(
            "only Linux has the clock and the tmpfs for it",
        ))
    }

    pub fn boot() -> io::Result<String> {
        unsupported()
    }

    pub fn since_boot() -> io::Result<Duration> {
        unsupported()
    }

    pub fn in_memory(_: &File) -> io::Result<bool> {
        unsupported()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{
        cell::Cell,
        env, fs,
        os::unix::fs::symlink,
        path::PathBuf,
        process,
        sync::atomic::{AtomicUsize, Ordering},
    };

    const BOOT: &str = "00000000-0000-4000-8000-000000000001";
    const OTHER: &str = "00000000-0000-4000-8000-000000000002";

    thread_local! {
        static NOW: Cell<Duration> = const { Cell::new(Duration::from_secs(1000)) };
    }

    fn clock() -> io::Result<Duration> {
        Ok(NOW.get())
    }

    fn broken() -> io::Result<Duration> {
        Err(io::Error::other("no clock"))
    }

    pub struct Directory(pub PathBuf);

    impl Directory {
        pub fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let next = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!("opendot-history-{}-{next}", process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        pub fn store(&self, clock: Clock) -> Result<(Store, History), String> {
            Store::with(&self.0, BOOT.into(), clock)
        }

        pub fn file(&self) -> PathBuf {
            self.0.join(FILE)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn history(held: bool, ages: &[u64]) -> History {
        History {
            held,
            faults: ages.iter().copied().map(Duration::from_secs).collect(),
        }
    }

    #[test]
    fn faults_grow_older_while_no_agent_runs() {
        let directory = Directory::new();
        let (store, found) = directory.store(clock).unwrap();
        assert_eq!(found, History::default());
        store.save(&history(true, &[60, 30, 0])).unwrap();
        drop(store);
        NOW.set(NOW.get() + Duration::from_secs(100));
        let (_store, found) = directory.store(clock).unwrap();
        assert_eq!(found, history(true, &[160, 130, 100]));
    }

    #[test]
    fn another_boot_starts_without_faults() {
        let directory = Directory::new();
        let (store, _) = directory.store(clock).unwrap();
        store.save(&history(true, &[2, 1, 0])).unwrap();
        drop(store);
        let (_store, found) = Store::with(&directory.0, OTHER.into(), clock).unwrap();
        assert_eq!(found, History::default());
    }

    #[test]
    fn a_damaged_history_counts_as_too_many_faults() {
        let directory = Directory::new();
        drop(directory.store(clock).unwrap());
        let good = fs::read(directory.file()).unwrap();
        assert_eq!(good.len(), SIZE);
        let mut flipped = good.clone();
        flipped[FORMAT.len() + 40] ^= 1;
        let mut longer = good.clone();
        longer.push(b'\n');
        for bytes in [&[][..], &good[..SIZE - 1], &longer, &flipped, &[0xff; SIZE]] {
            fs::write(directory.file(), bytes).unwrap();
            let (store, found) = directory.store(clock).unwrap();
            assert_eq!(found, history(true, &[]));
            drop(store);
            let (_store, found) = directory.store(clock).unwrap();
            assert_eq!(found, history(true, &[]));
        }
    }

    #[test]
    fn a_fault_in_the_future_counts_as_damage() {
        let directory = Directory::new();
        let (store, _) = directory.store(clock).unwrap();
        store.save(&history(false, &[0])).unwrap();
        drop(store);
        NOW.set(NOW.get() - Duration::from_secs(1));
        let (_store, found) = directory.store(clock).unwrap();
        assert_eq!(found, history(true, &[]));
    }

    #[test]
    fn a_failed_write_leaves_no_older_history_behind() {
        let directory = Directory::new();
        let (mut store, _) = directory.store(clock).unwrap();
        store.clock = broken;
        assert!(store.save(&history(true, &[2, 1, 0])).is_err());
        drop(store);
        assert!(directory.store(broken).is_err());
        let (_store, found) = directory.store(clock).unwrap();
        assert_eq!(found, history(true, &[]));
    }

    #[test]
    fn two_agents_cannot_share_a_directory_and_two_directories_are_apart() {
        let (first, second) = (Directory::new(), Directory::new());
        let (store, _) = first.store(clock).unwrap();
        let refused = first.store(clock).unwrap_err();
        assert!(refused.ends_with("is used by another agent"), "{refused}");
        store.save(&history(true, &[0])).unwrap();
        assert_eq!(second.store(clock).unwrap().1, History::default());
    }

    #[test]
    fn only_a_regular_file_in_an_existing_directory_is_used() {
        let directory = Directory::new();
        let target = directory.0.join("target");
        fs::write(&target, "kept").unwrap();
        symlink(&target, directory.file()).unwrap();
        assert!(directory.store(clock).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"kept");
        fs::remove_file(directory.file()).unwrap();
        fs::create_dir(directory.file()).unwrap();
        assert!(directory.store(clock).is_err());
        assert!(Store::with(&directory.0.join("none"), BOOT.into(), clock).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_history_is_kept_on_a_tmpfs_only() {
        let directory = Directory(PathBuf::from(format!(
            "/dev/shm/opendot-history-{}",
            process::id()
        )));
        let (store, found) = Store::open(&directory.0).unwrap();
        assert_eq!(found, History::default());
        store.save(&history(true, &[0])).unwrap();
        drop(store);
        let (_store, found) = Store::open(&directory.0).unwrap();
        assert!(found.held && found.faults.len() == 1);
        assert!(found.faults[0] < Duration::from_secs(60));
        let refused = Store::open(&PathBuf::from("/proc/self")).unwrap_err();
        assert!(refused.ends_with("is not on a tmpfs"), "{refused}");
        assert!(Store::open(&PathBuf::from("/proc/none")).is_err());
    }
}
