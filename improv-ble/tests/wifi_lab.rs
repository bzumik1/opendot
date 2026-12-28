#![cfg(target_os = "linux")]

mod common;

use common::{
    contains, millis,
    panel::{Panel, World},
    phone::{Phone, Seen},
    radio::{Air, FakeRadio},
    wifi,
};
use improv_ble::{
    notice::Notice::{self, *},
    service::{Host, Service},
};
use opendot_peripherals::improv::{Settings, State, store::Store, wifi::WifiTrial};
use std::{
    cell::RefCell,
    env,
    fs::{self, DirBuilder, File},
    io::ErrorKind,
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        net::UnixDatagram,
    },
    path::Path,
    process::{Child, Command},
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard},
    thread::{self, JoinHandle},
};

const RUN: &str = "/run/wifi";
const CONTROL: &str = "/run/wpa_supplicant/wlan0";
const STORE: &str = "/run/store";
const ACTIVE: &str = "/run/store/wpa_supplicant.conf";
const HOME: (&[u8], &[u8]) = (b"home", b"home passphrase");
const NEW: (&[u8], &[u8]) = (b"la\"b \\ #}", b"new \"pass\\phrase#");
const WRONG: &[u8] = b"wrong passphrase";
const CLIENT: &str = "#!/bin/sh
set -eu
renew=0
trap 'renew=1' USR1
trap : USR2
echo \"$$\" > /run/wifi/udhcpc.pid
while :; do
	if [ \"$renew\" = 1 ]; then
		renew=0
		/run/lab/default.script renew
	fi
	sleep 0.02
done
";
const SCRIPT: &str = "#!/bin/sh
set -eu
export interface=wlan0 ip=192.0.2.7
\"$IMPROV_BLE_HOOK\" \"$1\"
exit 0
";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Network {
    id: u32,
    ssid: Vec<u8>,
    psk: Vec<u8>,
    enabled: bool,
}

#[derive(Default)]
struct Supplicant {
    networks: Vec<Network>,
    current: Option<u32>,
    commands: Vec<String>,
    stored: Vec<Vec<u8>>,
    locked: Vec<bool>,
    trials: Vec<(Vec<Network>, Option<u32>, Vec<u8>)>,
}

fn unhex(text: &str) -> Vec<u8> {
    let digits = text.as_bytes().chunks(2);
    digits
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn lock_is_held() -> bool {
    let lock = File::options().append(true).open("/run/wifi/recover.lock");
    lock.is_ok_and(|lock| lock.try_lock().is_err())
}

impl Supplicant {
    fn network(&mut self, id: &str) -> &mut Network {
        let id = id.parse().unwrap();
        self.networks.iter_mut().find(|n| n.id == id).unwrap()
    }

    fn associate(&mut self, id: u32) {
        let accepted = |n: &&Network| {
            n.id == id && [HOME, NEW].contains(&(n.ssid.as_slice(), n.psk.as_slice()))
        };
        self.current = self.networks.iter().find(accepted).map(|n| n.id);
    }

    fn list(&self) -> String {
        let mut text = String::from("network id / ssid / bssid / flags\n");
        for n in &self.networks {
            let ssid = String::from_utf8(n.ssid.clone()).unwrap();
            let ssid = ssid.replace('\\', "\\\\").replace('"', "\\\"");
            let flags = match (self.current == Some(n.id), n.enabled) {
                (true, _) => "[CURRENT]",
                (_, true) => "",
                _ => "[DISABLED]",
            };
            text += &format!("{}\t{ssid}\tany\t{flags}\n", n.id);
        }
        text
    }

    fn answer(&mut self, command: &str) -> String {
        let words: Vec<_> = command.split(' ').collect();
        match words.as_slice() {
            ["LIST_NETWORKS"] => return self.list(),
            ["STATUS"] => {
                return match self.current {
                    Some(id) => format!("id={id}\nwpa_state=COMPLETED\nip_address=192.0.2.7\n"),
                    None => "wpa_state=4WAY_HANDSHAKE\nip_address=192.0.2.7\n".into(),
                };
            }
            ["ADD_NETWORK"] => {
                let stored = fs::read(ACTIVE).unwrap();
                self.trials
                    .push((self.networks.clone(), self.current, stored));
                let id = self.networks.iter().map(|n| n.id + 1).max().unwrap_or(0);
                self.networks.push(Network {
                    id,
                    ssid: Vec::new(),
                    psk: Vec::new(),
                    enabled: false,
                });
                return format!("{id}\n");
            }
            ["SET_NETWORK", id, "ssid", hex] => self.network(id).ssid = unhex(hex),
            ["SET_NETWORK", _, "key_mgmt", "WPA-PSK"] | ["SET_NETWORK", _, "proto", "RSN"] => {}
            ["SET_NETWORK", id, "psk", ..] => {
                let value = command.splitn(4, ' ').last().unwrap();
                let value = value.strip_prefix('"').unwrap().rsplit_once('"').unwrap();
                assert_eq!(value.1, "");
                self.network(id).psk = value.0.into();
            }
            ["SELECT_NETWORK", id] => {
                let id = id.parse().unwrap();
                self.networks
                    .iter_mut()
                    .for_each(|n| n.enabled = n.id == id);
                self.associate(id);
                self.stored.push(fs::read(ACTIVE).unwrap());
                self.locked.push(lock_is_held());
            }
            ["ENABLE_NETWORK", id, "no-connect"] => self.network(id).enabled = true,
            ["REMOVE_NETWORK", id] => {
                let id = self.network(id).id;
                self.networks.retain(|n| n.id != id);
                self.current = self.current.filter(|&current| current != id);
            }
            ["REASSOCIATE"] => {}
            _ => return "UNKNOWN COMMAND\n".into(),
        }
        "OK\n".into()
    }
}

struct Lab {
    supplicant: Arc<Mutex<Supplicant>>,
    server: Option<JoinHandle<()>>,
    client: Child,
    before: Vec<Network>,
    profile: Vec<u8>,
}

fn private(path: &str) {
    DirBuilder::new().mode(0o700).create(path).unwrap();
}

fn script(path: &str, text: &str) {
    let staged = format!("{path}.new");
    let mut file = File::options();
    let file = file.write(true).create_new(true).mode(0o700).open(&staged);
    std::io::Write::write_all(&mut file.unwrap(), text.as_bytes()).unwrap();
    fs::rename(staged, path).unwrap();
}

impl Lab {
    fn new() -> Self {
        assert_eq!(env::var("IMPROV_BLE_LAB").as_deref(), Ok("1"));
        assert_eq!(fs::read_dir("/run").unwrap().count(), 0);
        for dir in [RUN, STORE, "/run/wpa_supplicant", "/run/lab"] {
            private(dir);
        }
        let (ssid, passphrase) = HOME;
        let store = Store::open(Path::new(STORE)).unwrap();
        store.save(Settings { ssid, passphrase }).unwrap();
        let network = |id, ssid: &[u8], psk: &[u8], enabled| Network {
            id,
            ssid: ssid.into(),
            psk: psk.into(),
            enabled,
        };
        let before = vec![
            network(0, HOME.0, HOME.1, true),
            network(1, b"spare", b"spare passphrase", true),
            network(2, b"off", b"never used", false),
        ];
        let supplicant = Arc::new(Mutex::new(Supplicant {
            networks: before.clone(),
            current: Some(0),
            ..Default::default()
        }));
        let socket = UnixDatagram::bind(CONTROL).unwrap();
        let shared = supplicant.clone();
        let server = thread::spawn(move || {
            let mut buf = [0; 1024];
            loop {
                let (len, peer) = socket.recv_from(&mut buf).unwrap();
                let command = std::str::from_utf8(&buf[..len]).unwrap();
                if command == "TERMINATE" {
                    return;
                }
                let mut state = shared.lock().unwrap();
                state.commands.push(command.into());
                let reply = state.answer(command);
                drop(state);
                socket
                    .send_to(reply.as_bytes(), peer.as_pathname().unwrap())
                    .unwrap();
            }
        });
        script("/run/lab/default.script", SCRIPT);
        script("/run/lab/udhcpc", CLIENT);
        let client = Command::new("/run/lab/udhcpc").spawn().unwrap();
        while !fs::read_to_string("/run/wifi/udhcpc.pid").is_ok_and(|pid| pid.ends_with('\n')) {
            thread::sleep(millis(5));
        }
        Self {
            supplicant,
            server: Some(server),
            client,
            before,
            profile: fs::read(ACTIVE).unwrap(),
        }
    }

    fn state(&self) -> MutexGuard<'_, Supplicant> {
        self.supplicant.lock().unwrap()
    }

    fn run(&self, phone: Phone, stop: impl Fn(&[Notice]) -> bool) -> (Vec<Notice>, Vec<Seen>) {
        let world = World::real();
        world.hold(millis(100), millis(5_050));
        world.hold(millis(5_700), millis(150));
        let air = Rc::new(Air::default());
        air.phones.borrow_mut().push_back(phone);
        let notices = RefCell::new(Vec::new());
        let log = RefCell::new(String::new());
        let clock = || world.now();
        let stop = || stop(&notices.borrow());
        let report = |notice: Notice| {
            *log.borrow_mut() += &format!("{notice} {notice:?}\n");
            notices.borrow_mut().push(notice);
        };
        let host = Host {
            clock: &clock,
            stop: &stop,
            report: &report,
        };
        let radio = FakeRadio(air.clone());
        Service::new(Panel::gate(&world), radio, host)
            .run(
                || Ok(()),
                |settings| {
                    let store = Store::open(Path::new(STORE))?;
                    WifiTrial::start(settings, move |settings| store.save(settings))
                },
            )
            .unwrap();
        assert!(!air.powered.get());
        assert!(!lock_is_held());
        for (ssid, passphrase) in [HOME, NEW, (b"unused", WRONG)] {
            assert!(!contains(log.borrow().as_bytes(), ssid));
            assert!(!contains(log.borrow().as_bytes(), passphrase));
            for dir in [RUN, STORE] {
                for entry in fs::read_dir(dir).unwrap() {
                    let bytes = fs::read(entry.unwrap().path()).unwrap();
                    assert!(!contains(&bytes, passphrase));
                }
            }
        }
        let seen = air.done.borrow_mut().remove(0).seen;
        (notices.into_inner(), seen)
    }

    fn assert_unchanged(&self) {
        let state = self.state();
        assert_eq!(state.networks, self.before);
        assert_eq!(state.current, Some(0));
        assert_eq!(fs::read(ACTIVE).unwrap(), self.profile);
        assert!(!marker("improv-restore"));
        assert!(!marker("improv-wait"));
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = self.client.kill();
        let _ = self.client.wait();
        if let Ok(socket) = UnixDatagram::unbound() {
            let _ = socket.send_to(b"TERMINATE", CONTROL);
        }
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
        for entry in fs::read_dir("/run").into_iter().flatten().flatten() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn marker(name: &str) -> bool {
    Path::new(RUN).join(name).exists()
}

fn closed(notices: &[Notice]) -> bool {
    notices.contains(&WindowClosed)
}

#[test]
#[ignore = "needs the namespace made by tools/improv-ble-check.sh"]
fn wrong_passphrase_keeps_working_wifi_and_a_retry_commits() {
    let lab = Lab::new();
    let phone = Phone::default()
        .sends(State::Authorized, wifi(NEW.0, WRONG))
        .prepares(State::Authorized, wifi(NEW.0, NEW.1));
    let (notices, seen) = lab.run(phone, closed);
    assert_eq!(notices[..2], [WindowOpened, TrialStarted]);
    assert!(matches!(
        notices[2],
        TrialCancelled | TrialFailed(ErrorKind::TimedOut)
    ));
    assert_eq!(notices[3..], [TrialStarted, ProfileSaved, WindowClosed]);
    assert_eq!(
        seen,
        [
            Seen::State(2),
            Seen::State(3),
            Seen::Error(3),
            Seen::State(2),
            Seen::Error(0),
            Seen::State(3),
            Seen::State(4),
            Seen::Result(vec![1, 0, 1])
        ]
    );
    let state = lab.state();
    let working = (lab.before.clone(), Some(0), lab.profile.clone());
    assert!(state.trials == [working.clone(), working]);
    let [saved] = state.networks.as_slice() else {
        panic!("{} networks remain", state.networks.len());
    };
    assert_eq!((saved.ssid.as_slice(), saved.psk.as_slice()), NEW);
    assert_eq!(state.current, Some(saved.id));
    assert!(state.stored.iter().all(|stored| *stored == lab.profile));
    assert_eq!(state.locked, [true; 3]);
    assert!(!state.commands.iter().any(|c| c == "SAVE_CONFIG"));
    drop(state);
    assert_ne!(fs::read(ACTIVE).unwrap(), lab.profile);
    let previous = fs::read("/run/store/wpa_supplicant.conf.prev").unwrap();
    assert_eq!(previous, lab.profile);
    assert!(!marker("improv-restore") && !marker("improv-wait"));
}

#[test]
#[ignore = "needs the namespace made by tools/improv-ble-check.sh"]
fn a_manual_recovery_hold_refuses_the_trial_and_stays() {
    let lab = Lab::new();
    File::create("/run/wifi/recover-hold").unwrap();
    let phone = Phone::default().sends(State::Authorized, wifi(NEW.0, NEW.1));
    let (notices, seen) = lab.run(phone, |notices| notices.len() >= 3);
    assert_eq!(
        notices,
        [
            WindowOpened,
            TrialStarted,
            TrialFailed(ErrorKind::ResourceBusy),
            WindowClosed
        ]
    );
    assert_eq!(seen[..3], [Seen::State(2), Seen::State(3), Seen::Error(3)]);
    assert!(marker("recover-hold"));
    assert!(lab.state().commands.is_empty());
    lab.assert_unchanged();
}

#[test]
#[ignore = "needs the namespace made by tools/improv-ble-check.sh"]
fn termination_during_a_trial_restores_working_wifi() {
    let lab = Lab::new();
    let phone = Phone::default().sends(State::Authorized, wifi(NEW.0, WRONG));
    let (notices, _) = lab.run(phone, |notices| {
        notices.contains(&TrialStarted) && !lab.state().stored.is_empty()
    });
    assert_eq!(
        notices,
        [WindowOpened, TrialStarted, TrialCancelled, WindowClosed]
    );
    assert_eq!(lab.state().locked, [true; 2]);
    assert!(marker("improv-renew"));
    lab.assert_unchanged();
}
