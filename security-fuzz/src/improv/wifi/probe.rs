use super::*;
use crate::{improv::wpa, scratch::Scratch, source::Source};
use std::{cell::RefCell, rc::Rc};

const HEADER: &str = "network id / ssid / bssid / flags\n";
const FLAGS: [&str; 4] = ["[CURRENT]", "", "[TEMP-DISABLED]", "[DISABLED]"];

struct Reply(Vec<u8>);

impl Control for Reply {
    fn request(&mut self, _: &[u8]) -> io::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
}

pub fn listing(data: &[u8]) {
    let mut source = Source::new(data);
    let bytes = match source.below(4) {
        0 => source.rest().to_vec(),
        1 => {
            let words = [HEADER, "\t", "\n", "0", "1", "any", "[CURRENT]", "[DISABLED]", "+"];
            source.text(&words).into_bytes()
        }
        _ => {
            let mut text = HEADER.to_owned();
            for _ in 0..source.below(20) {
                let id = match source.below(8) {
                    0 => source.number().to_string(),
                    _ => source.byte().to_string(),
                };
                let flag = FLAGS[source.below(16).min(3)];
                text.push_str(&format!("{id}\thome{}\tany\t{flag}\n", source.byte()));
            }
            text.into_bytes()
        }
    };
    let Ok(list) = profiles(&mut Reply(bytes.clone())) else {
        return;
    };
    assert!(list.len() <= 17 && list.iter().filter(|profile| profile.current).count() <= 1);
    let text = std::str::from_utf8(&bytes).unwrap();
    assert_eq!(text.lines().count(), 1 + list.len());
    for (at, profile) in list.iter().enumerate() {
        assert!(profile.id <= i32::MAX as u32 && (!profile.current || profile.enabled));
        assert!(!list[..at].iter().any(|other| other.id == profile.id));
        assert!(text.contains(&format!("\n{}\t{}\t", profile.id, profile.name)));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    Refused,
    Lost,
    Garbled,
}

#[derive(Clone, Copy, PartialEq)]
enum Meddling {
    Adds,
    Renames,
    Toggles,
    Selects,
    Disconnects,
}

struct Supplicant {
    saved: Vec<Profile>,
    now: Vec<Profile>,
    next: u32,
    count: usize,
    faults: [Option<(usize, Fault)>; 2],
    reloaded: bool,
    secret: Vec<u8>,
    ssid: Vec<u8>,
    meddling: Option<(usize, Meddling)>,
    stranger: Option<u32>,
    ours: Option<u32>,
    unseen: bool,
}

fn copy(list: &[Profile]) -> Vec<Profile> {
    list.iter()
        .map(|profile| Profile {
            id: profile.id,
            name: profile.name.clone(),
            enabled: profile.enabled,
            current: profile.current,
        })
        .collect()
}

impl Supplicant {
    fn meddle(&mut self, meddling: Meddling) {
        self.unseen = true;
        match (meddling, self.now.first_mut()) {
            (Meddling::Adds, _) => {
                self.stranger = Some(self.next);
                self.add();
            }
            (_, None) => {}
            (Meddling::Disconnects, _) => {
                for profile in &mut self.now {
                    profile.current = false;
                }
            }
            (Meddling::Renames, Some(first)) => first.name = "renamed".into(),
            (Meddling::Toggles, Some(first)) => first.enabled ^= !first.current,
            (Meddling::Selects, Some(_)) => self.choose(0),
        }
    }

    fn add(&mut self) {
        self.now.push(Profile {
            id: self.next,
            name: String::new(),
            enabled: false,
            current: false,
        });
        self.next += 1;
    }

    fn choose(&mut self, chosen: usize) {
        for (at, profile) in self.now.iter_mut().enumerate() {
            profile.enabled = at == chosen;
            profile.current = at == chosen;
        }
    }

    fn apply(&mut self, command: &str) -> Option<String> {
        let words: Vec<&str> = command.splitn(4, ' ').collect();
        let id = words.get(1).and_then(|id| id.parse::<u32>().ok());
        let known = id.and_then(|id| self.now.iter().position(|profile| profile.id == id));
        match words[0] {
            "LIST_NETWORKS" => {
                let mut text = HEADER.to_owned();
                for profile in &self.now {
                    let flags = match (profile.current, profile.enabled) {
                        (true, _) => "[CURRENT]",
                        (_, true) => "",
                        _ => "[DISABLED]",
                    };
                    text.push_str(&format!("{}\t{}\tany\t{flags}\n", profile.id, profile.name));
                }
                return Some(text);
            }
            "ADD_NETWORK" => {
                let id = self.next;
                self.add();
                return Some(format!("{id}\n"));
            }
            "SET_NETWORK" => {
                assert_eq!(id, self.ours, "a network of somebody else was written");
                let profile = &mut self.now[known?];
                let value = words[3];
                match words[2] {
                    "ssid" => {
                        assert!(value.len() == 2 * self.ssid.len());
                        for (byte, pair) in self.ssid.iter().zip(value.as_bytes().chunks(2)) {
                            assert_eq!(format!("{byte:02x}").as_bytes(), pair);
                        }
                        profile.name = "candidate".into();
                    }
                    "psk" => assert_eq!(value.as_bytes(), self.secret),
                    "key_mgmt" => assert_eq!(value, "WPA-PSK"),
                    "proto" => assert_eq!(value, "RSN"),
                    other => panic!("unexpected field {other}"),
                }
            }
            "SELECT_NETWORK" => {
                self.choose(known?);
            }
            "REMOVE_NETWORK" => {
                let allowed = id != self.stranger || self.ours.is_none();
                assert!(allowed, "a network of somebody else was removed");
                self.now.remove(known?);
            }
            "ENABLE_NETWORK" => {
                assert_eq!(words[2], "no-connect");
                self.now[known?].enabled = true;
            }
            "REASSOCIATE" => {}
            "RECONFIGURE" => {
                self.now = copy(&self.saved);
                self.reloaded = true;
                self.unseen = false;
            }
            other => panic!("unexpected command {other}"),
        }
        Some("OK\n".into())
    }
}

#[derive(Clone)]
struct Shared(Rc<RefCell<Supplicant>>);

impl Control for Shared {
    fn request(&mut self, command: &[u8]) -> io::Result<Vec<u8>> {
        assert!(wpa::probe::accepted(command), "a command could inject another");
        let mut state = self.0.borrow_mut();
        let turn = state.count;
        state.count += 1;
        let fault = state.faults.into_iter().flatten().find(|(at, _)| *at == turn);
        let fault = fault.map(|(_, fault)| fault);
        if fault == Some(Fault::Refused) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if let Some((_, meddling)) = state.meddling.filter(|(at, _)| *at == turn) {
            state.meddle(meddling);
        }
        let reply = state.apply(std::str::from_utf8(command).unwrap());
        if fault.is_none() {
            state.unseen &= command != b"LIST_NETWORKS";
            if command == b"ADD_NETWORK" {
                state.ours = Some(state.next - 1);
            }
        }
        match fault {
            Some(Fault::Lost) => Err(io::ErrorKind::TimedOut.into()),
            Some(_) => Ok(b"FAIL-BUSY\n".to_vec()),
            None => Ok(reply.unwrap_or("FAIL\n".into()).into_bytes()),
        }
    }
}

pub fn selection(data: &[u8]) {
    let mut source = Source::new(data);
    let count = source.below(5);
    let current = source.below(6);
    let saved: Vec<_> = (0..count)
        .map(|at| Profile {
            id: at as u32 * 2,
            name: format!("home {at}"),
            enabled: at == current || source.bool(),
            current: at == current,
        })
        .collect();
    let faults = [(); 2].map(|()| {
        let at = source.below(40);
        let fault = source.pick(&[Fault::Refused, Fault::Lost, Fault::Garbled]);
        source.bool().then_some((at, fault))
    });
    let stop = source.bool();
    let publish = source.below(8) == 0;
    let cancel = AtomicBool::new(source.below(8) == 0);
    let (ssid, key) = (source.block(), source.block());
    let settings = Settings { ssid, passphrase: key };
    let meddling = source.bool().then(|| {
        let ways = [Meddling::Adds, Meddling::Renames, Meddling::Toggles, Meddling::Selects, Meddling::Disconnects];
        (1 + source.below(40), source.pick(&ways))
    });
    let settings = match Credentials::new(settings) {
        Ok(settings) => settings,
        Err(_) => Credentials::new(Settings {
            ssid: b"a \"quoted\" name",
            passphrase: b"psk \" and \\ marks",
        })
        .unwrap(),
    };
    let secret = [b"\"", settings.key.as_slice(), b"\""].concat();
    let state = Rc::new(RefCell::new(Supplicant {
        now: copy(&saved),
        saved,
        next: 100,
        count: 0,
        faults,
        reloaded: false,
        secret,
        ssid: settings.ssid.clone(),
        meddling,
        stranger: None,
        ours: None,
        unseen: false,
    }));
    let run = Scratch::new().unwrap();
    let marker = |name: &str| run.path().join(name).exists();
    let mut kept = false;
    let mut selected = false;
    if let Ok(mut selection) = Selection::begin(Shared(state.clone()), run.path()) {
        assert!(marker("improv-restore"));
        {
            let state = state.borrow();
            let (_, rest) = state.now.split_last().unwrap();
            assert!(rest == state.saved, "begun on changed networks");
        }
        selected = selection.select(&settings, &cancel).is_ok();
        assert!(!selected || !cancel.load(Ordering::Acquire));
        if publish {
            fs::write(run.path().join("improv-publish"), "").unwrap();
        } else if selected && !stop {
            kept = selection.committed().is_ok();
        }
    }
    let state = state.borrow();
    let same = same_profiles(&state.now, &state.saved);
    if kept {
        let [only] = state.now.as_slice() else {
            panic!("an old network was kept");
        };
        assert!(only.current && Some(only.id) == state.ours);
        assert!(only.name == "candidate" || meddling.is_some());
        assert!(!marker("improv-restore") && !marker("improv-renew"));
    } else if !marker("improv-restore") && !state.unseen {
        assert!(same, "the old networks are not back and nothing says so");
        let lost = state.now.iter().zip(&state.saved).any(|(a, b)| a.current != b.current);
        assert!(!lost || state.reloaded || meddling.is_some());
        assert!(marker("improv-renew") || (!selected && !state.reloaded));
    }
    if faults == [None, None] && meddling.is_none() && !publish && !stop {
        assert_eq!(kept, selected);
        assert!(kept || same);
    }
}
