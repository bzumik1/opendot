use super::{Settings, lease::Lease, linux::Trial, packet, wpa::Wpa};
use std::{
    fmt::Write,
    fs, io, mem,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

trait Control {
    fn request(&mut self, command: &[u8]) -> io::Result<Vec<u8>>;

    fn ok(&mut self, command: &str) -> io::Result<()> {
        if self.request(command.as_bytes())? == b"OK\n" {
            Ok(())
        } else {
            Err(invalid())
        }
    }
}

impl Control for Wpa {
    fn request(&mut self, cmd: &[u8]) -> io::Result<Vec<u8>> {
        Wpa::request(self, cmd)
    }
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn number(value: &str) -> io::Result<u32> {
    let id = value.parse::<u32>().map_err(|_| invalid())?;
    if id > i32::MAX as u32 || id.to_string() != value {
        return Err(invalid());
    }
    Ok(id)
}

#[derive(PartialEq, Eq)]
struct Profile {
    id: u32,
    name: String,
    enabled: bool,
    current: bool,
}

fn profiles(control: &mut impl Control) -> io::Result<Vec<Profile>> {
    let reply = control.request(b"LIST_NETWORKS")?;
    let text = std::str::from_utf8(&reply).map_err(|_| invalid())?;
    let rows = text
        .strip_prefix("network id / ssid / bssid / flags\n")
        .ok_or_else(invalid)?;
    let mut list = Vec::<Profile>::new();
    if !rows.is_empty() && !rows.ends_with('\n') {
        return Err(invalid());
    }
    for line in rows.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let [id, name, _, flags] = fields.as_slice() else {
            return Err(invalid());
        };
        let id = number(id)?;
        let (current, enabled) = match *flags {
            "[CURRENT]" => (true, true),
            "" | "[TEMP-DISABLED]" => (false, true),
            "[DISABLED]" => (false, false),
            _ => return Err(invalid()),
        };
        if list.len() >= 17 || list.iter().any(|p| p.id == id || p.current && current) {
            return Err(invalid());
        }
        list.push(Profile {
            id,
            name: name.to_string(),
            enabled,
            current,
        });
    }
    Ok(list)
}

fn same_profiles(a: &[Profile], b: &[Profile]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.id == b.id && a.name == b.name && a.enabled == b.enabled)
}

struct Credentials {
    ssid: Vec<u8>,
    key: Vec<u8>,
}

impl Credentials {
    fn new(settings: Settings<'_>) -> io::Result<Self> {
        packet::checked(settings.ssid, settings.passphrase).map_err(|_| invalid())?;
        Ok(Self {
            ssid: settings.ssid.to_vec(),
            key: settings.passphrase.to_vec(),
        })
    }
    fn settings(&self) -> Settings<'_> {
        Settings {
            ssid: &self.ssid,
            passphrase: &self.key,
        }
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.key.fill(0);
        std::hint::black_box(&self.key);
    }
}

struct Selection<C: Control> {
    control: C,
    before: Vec<Profile>,
    candidate: Option<u32>,
    selected: bool,
    marker: PathBuf,
}

impl<C: Control> Selection<C> {
    fn begin(mut control: C, run: &Path) -> io::Result<Self> {
        let before = profiles(&mut control)?;
        if before.len() > 16 || before.iter().any(|p| p.name.is_empty()) {
            return Err(invalid());
        }
        let marker = run.join("improv-restore");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&marker)?;
        let mut selection = Self {
            marker,
            control,
            before,
            candidate: None,
            selected: false,
        };
        let reply = selection.control.request(b"ADD_NETWORK");
        let added = reply
            .as_ref()
            .ok()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| text.strip_suffix('\n'))
            .and_then(|id| number(id).ok())
            .filter(|&id| !selection.before.iter().any(|p| p.id == id));
        let list = match profiles(&mut selection.control) {
            Ok(list) => list,
            Err(e) => {
                selection.candidate = added;
                return Err(e);
            }
        };
        let Some((new, rest)) = list.split_last() else {
            return Err(invalid());
        };
        if !same_profiles(rest, &selection.before) || !new.name.is_empty() || new.enabled {
            return Err(invalid());
        }
        selection.candidate = Some(new.id);
        if added != Some(new.id) || rest != selection.before {
            return Err(invalid());
        }
        Ok(selection)
    }

    fn select(&mut self, credentials: &Credentials, cancel: &AtomicBool) -> io::Result<u32> {
        let id = self.candidate.ok_or_else(invalid)?;
        let mut ssid = format!("SET_NETWORK {id} ssid ");
        for b in &credentials.ssid {
            write!(ssid, "{b:02x}").unwrap();
        }
        for command in [
            ssid,
            format!("SET_NETWORK {id} key_mgmt WPA-PSK"),
            format!("SET_NETWORK {id} proto RSN"),
        ] {
            check(cancel)?;
            self.control.ok(&command)?;
        }
        check(cancel)?;
        let mut cmd = Vec::with_capacity(128);
        cmd.extend(format!("SET_NETWORK {id} psk \"").as_bytes());
        cmd.extend(&credentials.key);
        cmd.push(b'"');
        let reply = self.control.request(&cmd);
        cmd.fill(0);
        std::hint::black_box(&cmd);
        if reply? != b"OK\n" {
            return Err(invalid());
        }
        check(cancel)?;
        self.selected = true;
        self.control.ok(&format!("SELECT_NETWORK {id}"))?;
        Ok(id)
    }

    fn committed(&mut self) -> io::Result<()> {
        let id = self.candidate.take().ok_or_else(invalid)?;
        let current = profiles(&mut self.control)?;
        let (chosen, old) = current.split_last().ok_or_else(invalid)?;
        if chosen.id != id
            || !chosen.current
            || old.len() != self.before.len()
            || old
                .iter()
                .zip(&self.before)
                .any(|(now, then)| now.id != then.id || now.name != then.name || now.enabled)
        {
            return Err(invalid());
        }
        for profile in old {
            self.control.ok(&format!("REMOVE_NETWORK {}", profile.id))?;
        }
        if profiles(&mut self.control)? != std::slice::from_ref(chosen) {
            return Err(invalid());
        }
        fs::remove_file(&self.marker)
    }

    fn restore(&mut self, id: u32) -> io::Result<()> {
        self.control.ok(&format!("REMOVE_NETWORK {id}"))?;
        if self.selected {
            if let Some(old) = self.before.iter().find(|p| p.current) {
                self.control.ok(&format!("SELECT_NETWORK {}", old.id))?;
            }
            for p in &self.before {
                if p.enabled && !p.current {
                    self.control
                        .ok(&format!("ENABLE_NETWORK {} no-connect", p.id))?;
                }
            }
            if self.before.iter().any(|p| p.enabled) {
                self.control.ok("REASSOCIATE")?;
            }
        }
        let restored = profiles(&mut self.control)?;
        if !same_profiles(&restored, &self.before) {
            return Err(invalid());
        }
        Ok(())
    }
}

impl<C: Control> Drop for Selection<C> {
    fn drop(&mut self) {
        let Some(id) = self.candidate.take() else {
            return;
        };
        if self
            .marker
            .with_file_name("improv-publish")
            .try_exists()
            .unwrap_or(true)
        {
            return;
        }
        let reloaded = self.restore(id).is_err();
        if reloaded && self.control.ok("RECONFIGURE").is_err() {
            return;
        }
        if self.selected || reloaded {
            let _ = fs::rename(&self.marker, self.marker.with_file_name("improv-renew"));
        } else {
            let _ = fs::remove_file(&self.marker);
        }
    }
}

fn check(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

fn disabled(control: &mut impl Control, id: u32) -> io::Result<bool> {
    let reply = control.request(b"LIST_NETWORKS")?;
    let row = format!("{id}\t");
    Ok(reply
        .split(|&b| b == b'\n')
        .any(|line| line.starts_with(row.as_bytes()) && line.ends_with(b"[TEMP-DISABLED]")))
}

const PATIENCE: Duration = Duration::from_secs(15);
const AFTER_FIRST_REJECTION: Duration = Duration::from_secs(7);

#[derive(Default)]
struct Handshake {
    pending: bool,
    first_rejection: Option<Duration>,
}

impl Handshake {
    fn observe(
        &mut self,
        control: &mut impl Control,
        id: u32,
        status: &str,
        waited: Duration,
    ) -> io::Result<()> {
        if status
            .lines()
            .any(|line| line == "wpa_state=4WAY_HANDSHAKE")
        {
            self.pending = true;
        } else if mem::take(&mut self.pending) && disabled(control, id)? {
            let first = *self.first_rejection.get_or_insert(waited);
            if waited >= PATIENCE.max(first + AFTER_FIRST_REJECTION) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            control.ok(&format!("SELECT_NETWORK {id}"))?;
        }
        Ok(())
    }
}

const UNSEEN: Duration = Duration::from_secs(8);

#[derive(Default)]
struct NameSearch {
    settled: bool,
}

impl NameSearch {
    fn observe(
        &mut self,
        control: &mut impl Control,
        id: u32,
        status: &str,
        waited: Duration,
    ) -> io::Result<()> {
        let found = status.lines().any(|line| {
            matches!(
                line,
                "wpa_state=AUTHENTICATING"
                    | "wpa_state=ASSOCIATING"
                    | "wpa_state=ASSOCIATED"
                    | "wpa_state=4WAY_HANDSHAKE"
                    | "wpa_state=GROUP_HANDSHAKE"
            )
        });
        if found {
            self.settled = true;
        } else if !self.settled && waited >= UNSEEN {
            self.settled = true;
            control.ok(&format!("SET_NETWORK {id} scan_ssid 1"))?;
            control.ok(&format!("SELECT_NETWORK {id}"))?;
        }
        Ok(())
    }
}

struct Candidate {
    selection: Selection<Wpa>,
    lease: Lease,
    credentials: Credentials,
}

impl Candidate {
    fn status(&mut self) -> io::Result<String> {
        let bytes = self.selection.control.request(b"STATUS")?;
        String::from_utf8(bytes).map_err(|_| invalid())
    }

    fn run(cred: Credentials, cancel: &AtomicBool) -> io::Result<Self> {
        let start = Instant::now();
        let lease = Lease::acquire()?;
        check(cancel)?;
        let selection = Selection::begin(Wpa::open()?, Path::new("/run/wifi"))?;
        let mut candidate = Self {
            selection,
            lease,
            credentials: cred,
        };
        let id = candidate.selection.select(&candidate.credentials, cancel)?;
        let mut associated = false;
        let mut handshake = Handshake::default();
        let mut search = NameSearch::default();
        while start.elapsed() < super::CONNECTION {
            check(cancel)?;
            let status = candidate.status()?;
            if associated {
                if candidate.lease.ready(&status)? {
                    return Ok(candidate);
                }
            } else if status.lines().any(|line| line == "wpa_state=COMPLETED") {
                candidate.lease.renew(id, &status)?;
                associated = true;
            } else {
                let waited = start.elapsed();
                search.observe(&mut candidate.selection.control, id, &status, waited)?;
                handshake.observe(&mut candidate.selection.control, id, &status, waited)?;
            }
            thread::sleep(Duration::from_millis(100));
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}

pub struct WifiTrial<F: FnOnce(Settings<'_>) -> io::Result<()>> {
    worker: Option<JoinHandle<io::Result<Candidate>>>,
    cancel: Arc<AtomicBool>,
    candidate: Option<Candidate>,
    store: Option<F>,
}

impl<F: FnOnce(Settings<'_>) -> io::Result<()>> WifiTrial<F> {
    pub fn start(settings: Settings<'_>, store: F) -> io::Result<Self> {
        let cred = Credentials::new(settings)?;
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let worker = thread::Builder::new().spawn(move || Candidate::run(cred, &flag))?;
        Ok(Self {
            worker: Some(worker),
            cancel,
            candidate: None,
            store: Some(store),
        })
    }
}

impl<F: FnOnce(Settings<'_>) -> io::Result<()>> Trial for WifiTrial<F> {
    fn ready(&mut self) -> io::Result<bool> {
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            let worker = self.worker.take().ok_or_else(invalid)?;
            self.candidate = Some(worker.join().map_err(|_| invalid())??);
        }
        let Some(candidate) = &mut self.candidate else {
            return Ok(false);
        };
        let status = candidate.status()?;
        if !candidate.lease.ready(&status)? {
            return Err(invalid());
        }
        Ok(true)
    }
    fn persist(mut self) -> io::Result<()> {
        let mut candidate = self.candidate.take().ok_or_else(invalid)?;
        self.store.take().ok_or_else(invalid)?(candidate.credentials.settings())?;
        candidate.selection.committed()
    }
}

impl<F: FnOnce(Settings<'_>) -> io::Result<()>> Drop for WifiTrial<F> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(feature = "improv-store")]
pub fn saved_trial(settings: Settings<'_>) -> io::Result<impl Trial + use<>> {
    let store = super::store::Store::for_trial()?;
    WifiTrial::start(settings, move |credentials| store.save_wifi(credentials))
}
