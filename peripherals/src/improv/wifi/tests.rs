use super::*;
use std::collections::VecDeque;

const BEFORE:&[u8]=b"network id / ssid / bssid / flags\n0\tbefore\tany\t[CURRENT]\n1\toff\tany\t[DISABLED]\n2\tsecond\tany\t\n";
const OK: &[u8] = b"OK\n";

fn credentials() -> Credentials {
    Credentials::new(Settings {
        ssid: b"lab",
        passphrase: b"abcdefgh",
    })
    .unwrap()
}

struct Script(VecDeque<(&'static str, Option<Vec<u8>>)>);

impl Control for &mut Script {
    fn request(&mut self, cmd: &[u8]) -> io::Result<Vec<u8>> {
        let (expected, response) = self.0.pop_front().expect("unexpected command");
        assert!(cmd == expected.as_bytes(), "command mismatch");
        response.ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

fn sequence() -> Script {
    Script(VecDeque::from([
        ("LIST_NETWORKS", Some(BEFORE.to_vec())),
        ("ADD_NETWORK", Some(b"3\n".to_vec())),
        (
            "LIST_NETWORKS",
            Some([BEFORE, b"3\t\tany\t[DISABLED]\n"].concat()),
        ),
        ("SET_NETWORK 3 ssid 6c6162", Some(OK.to_vec())),
        ("SET_NETWORK 3 key_mgmt WPA-PSK", Some(OK.to_vec())),
        ("SET_NETWORK 3 proto RSN", Some(OK.to_vec())),
        ("SET_NETWORK 3 psk \"abcdefgh\"", Some(OK.to_vec())),
        ("SELECT_NETWORK 3", Some(OK.to_vec())),
        ("REMOVE_NETWORK 3", Some(OK.to_vec())),
        ("SELECT_NETWORK 0", Some(OK.to_vec())),
        ("ENABLE_NETWORK 2 no-connect", Some(OK.to_vec())),
        ("REASSOCIATE", Some(OK.to_vec())),
        ("LIST_NETWORKS", Some(BEFORE.to_vec())),
    ]))
}

fn run(script: &mut Script) -> io::Result<u32> {
    Selection::begin(script)?.select(&credentials(), &AtomicBool::new(false))
}

#[test]
fn restores_current_and_enabled_only() {
    let mut script = sequence();
    assert_eq!(run(&mut script).unwrap(), 3);
    assert!(script.0.is_empty());
}

#[test]
fn missing_replies_before_and_during_selection_unwind() {
    for fault in 1..=7 {
        let mut script = sequence();
        script.0[fault].1 = None;
        if fault < 7 {
            script.0.drain(9..12);
            script.0.drain((fault + 1).max(3)..8);
        }
        assert!(run(&mut script).is_err());
        assert!(script.0.is_empty());
    }
}

#[test]
fn failed_inverse_command_reloads_runtime_configuration() {
    for fault in 8..=12 {
        let mut script = sequence();
        script.0[fault].1 = None;
        script.0.truncate(fault + 1);
        script.0.push_back(("RECONFIGURE", Some(OK.to_vec())));
        assert_eq!(run(&mut script).unwrap(), 3);
        assert!(script.0.is_empty());
    }
}

#[test]
fn cancellation_drops_disabled_candidate_before_network_selection() {
    let mut script = sequence();
    script.0.drain(9..12);
    script.0.drain(3..8);
    {
        let mut trial = Selection::begin(&mut script).unwrap();
        assert_eq!(
            trial
                .select(&credentials(), &AtomicBool::new(true))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }
    assert!(script.0.is_empty());
}

#[test]
fn malformed_or_ambiguous_snapshot_never_adds_a_network() {
    for line in [
        "0\textra\tany\t\n",
        "4\textra\tany\t[CURRENT]\n",
        "4\textra\tany\t[unknown]\n",
        "4\t\tany\t\n",
        "4\ttruncated",
    ] {
        let mut script = Script(VecDeque::from([(
            "LIST_NETWORKS",
            Some([BEFORE, line.as_bytes()].concat()),
        )]));
        assert!(Selection::begin(&mut script).is_err());
    }
}

#[test]
fn refuses_invalid_settings_even_when_constructed_outside_att() {
    for key in [b"".as_slice(), b"abcd\n1234", b"abcdefg", b"abcde\0fgh"] {
        assert!(
            Credentials::new(Settings {
                ssid: b"lab",
                passphrase: key
            })
            .is_err()
        );
    }
}

#[test]
#[ignore = "run in the isolated driver-none fixture"]
fn driver_none() {
    use std::path::Path;
    assert_eq!(std::fs::read("/lab-marker").unwrap(), b"improv\n");
    let new_control = || Wpa::connect(Path::new("/run/client"), Path::new("/run/ctrl/lo")).unwrap();
    let mut control = new_control();
    let before = profiles(&mut control).unwrap();
    assert_eq!(before.len(), 2);
    assert!(before[0].enabled && !before[1].enabled);
    for _ in 0..3 {
        {
            let mut selection = Selection::begin(new_control()).unwrap();
            let id = selection
                .select(&credentials(), &AtomicBool::new(false))
                .unwrap();
            let during = profiles(&mut control).unwrap();
            assert_eq!(during.len(), 3);
            assert!(during[0..2].iter().all(|p| !p.enabled));
            assert!(during[2].id == id && during[2].current && during[2].name == "lab");
        }
        assert!(same_profiles(&profiles(&mut control).unwrap(), &before));
    }
}
