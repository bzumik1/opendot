use std::{
    fs, io,
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixDatagram,
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const SSID: &[u8] = b"synthetic-lab";
const PASSPHRASE: &[u8] = b"synthetic-secret-1";
const OK: &[u8] = b"OK\n";
const LIST: &[u8] = b"LIST_NETWORKS";
const HEADER: &str = "network id / ssid / bssid / flags\n";

fn profiles(rows: &str) -> Vec<u8> {
    format!("{HEADER}{rows}").into_bytes()
}

struct Sequence {
    step: usize,
    completed_statuses: Arc<AtomicUsize>,
}

impl Sequence {
    fn reply(&mut self, command: &[u8], associated: bool) -> Option<Vec<u8>> {
        let reply = match (self.step, command) {
            (0, LIST) => profiles("0\toriginal-lab\tany\t[CURRENT]\n"),
            (1, b"ADD_NETWORK") => b"4\n".to_vec(),
            (2, LIST) => profiles("0\toriginal-lab\tany\t[CURRENT]\n4\t\tany\t[DISABLED]\n"),
            (3, b"SET_NETWORK 4 ssid 73796e7468657469632d6c6162")
            | (4, b"SET_NETWORK 4 key_mgmt WPA-PSK")
            | (5, b"SET_NETWORK 4 proto RSN")
            | (6, b"SET_NETWORK 4 psk \"synthetic-secret-1\"")
            | (7, b"SELECT_NETWORK 4") => OK.to_vec(),
            (8, b"STATUS") => b"wpa_state=SCANNING\n".to_vec(),
            (9, b"STATUS") if associated => {
                self.completed_statuses.fetch_add(1, Ordering::Release);
                return Some(b"wpa_state=COMPLETED\nid=4\nip_address=192.0.2.7\n".to_vec());
            }
            (9, b"STATUS") => return Some(b"wpa_state=SCANNING\n".to_vec()),
            (9, LIST) if self.completed_statuses.load(Ordering::Acquire) >= 4 => {
                profiles("0\toriginal-lab\tany\t[DISABLED]\n4\tsynthetic-lab\tany\t[CURRENT]\n")
            }
            (10, b"REMOVE_NETWORK 0") => OK.to_vec(),
            (11, LIST) => profiles("4\tsynthetic-lab\tany\t[CURRENT]\n"),
            _ => return None,
        };
        self.step += 1;
        Some(reply)
    }
}

fn identity(path: &Path) -> Option<(u64, u64, i64, i64)> {
    let meta = path.symlink_metadata().ok()?;
    meta.file_type()
        .is_socket()
        .then(|| (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
}

fn serve(
    socket: UnixDatagram,
    stop: &AtomicBool,
    associated: &AtomicBool,
    completed_statuses: Arc<AtomicUsize>,
) -> io::Result<bool> {
    let mut sequence = Sequence {
        step: 0,
        completed_statuses,
    };
    let mut command = [0; 513];
    for _ in 0..512 {
        let (size, peer) = loop {
            match socket.recv_from(&mut command) {
                Ok(packet) => break packet,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if stop.load(Ordering::Acquire) {
                        return Ok(sequence.step == 12);
                    }
                }
                Err(error) => return Err(error),
            }
        };
        let reply = sequence.reply(&command[..size], associated.load(Ordering::Acquire));
        let peer = peer.as_pathname().ok_or(io::ErrorKind::InvalidData)?;
        socket.send_to(reply.as_deref().unwrap_or(b"FAIL\n"), peer)?;
        if reply.is_none() {
            return Ok(false);
        }
    }
    Ok(false)
}

pub(super) struct Supplicant {
    path: PathBuf,
    identity: (u64, u64, i64, i64),
    stop: Arc<AtomicBool>,
    associated: Arc<AtomicBool>,
    completed_statuses: Arc<AtomicUsize>,
    worker: Option<JoinHandle<io::Result<bool>>>,
}

impl Supplicant {
    pub(super) fn start(ssid: &[u8], passphrase: &[u8]) -> Self {
        assert!(
            ssid == SSID && passphrase == PASSPHRASE,
            "invalid fixture settings"
        );
        assert!(
            cfg!(all(target_os = "linux", target_arch = "aarch64"))
                && Path::new("/improv-lab").is_file()
                && fs::read("/proc/device-tree/compatible")
                    .is_ok_and(|tag| tag == b"linux,dummy-virt\0")
                && fs::read_to_string("/proc/cmdline").is_ok_and(|line| {
                    line.split_ascii_whitespace()
                        .any(|arg| arg == "opendot.improv=1")
                }),
            "supplicant fixture requires the Improv guest"
        );
        let dir = Path::new("/run/wpa_supplicant");
        match fs::create_dir(dir) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => panic!("cannot create fixture control directory: {error}"),
        }
        assert!(dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()));
        Self::bind(dir.join("wlan0"))
    }

    fn bind(path: PathBuf) -> Self {
        let socket = UnixDatagram::bind(&path).expect("fixture control bind failed");
        let mut fixture = Self {
            identity: identity(&path).expect("fixture control socket vanished"),
            path,
            stop: Arc::new(AtomicBool::new(false)),
            associated: Arc::new(AtomicBool::new(false)),
            completed_statuses: Arc::new(AtomicUsize::new(0)),
            worker: None,
        };
        let timeout = Some(Duration::from_millis(50));
        socket.set_read_timeout(timeout).unwrap();
        socket.set_write_timeout(timeout).unwrap();
        let stop = Arc::clone(&fixture.stop);
        let associated = Arc::clone(&fixture.associated);
        let completed_statuses = Arc::clone(&fixture.completed_statuses);
        fixture.worker = Some(thread::spawn(move || {
            serve(socket, &stop, &associated, completed_statuses)
        }));
        fixture
    }

    pub(super) fn associated(&self) {
        self.associated.store(true, Ordering::Release);
    }

    pub(super) fn completed_statuses(&self) -> usize {
        self.completed_statuses.load(Ordering::Acquire)
    }

    pub(super) fn finish(mut self) {
        self.stop.store(true, Ordering::Release);
        let committed = self.worker.take().unwrap().join();
        assert!(
            matches!(committed, Ok(Ok(true))),
            "supplicant fixture did not observe exactly one complete commit"
        );
    }
}

impl Drop for Supplicant {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if identity(&self.path) == Some(self.identity) {
            fs::remove_file(&self.path).expect("fixture control socket cleanup failed");
        }
    }
}
