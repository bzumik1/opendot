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

struct Runtime(PathBuf);
impl Runtime {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "improv-run-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn run(script: &mut Script) -> io::Result<u32> {
    let run = Runtime::new();
    let result = Selection::begin(script, &run.0)?.select(&credentials(), &AtomicBool::new(false));
    assert!(!run.0.join("improv-restore").exists());
    result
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
        let run = Runtime::new();
        let mut trial = Selection::begin(&mut script, &run.0).unwrap();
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
        assert!(Selection::begin(&mut script, &Runtime::new().0).is_err());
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
    if Path::new("/run/empty.conf").exists() {
        let run = Path::new("/run/client");
        assert!(before.is_empty());
        {
            let mut selection = Selection::begin(new_control(), run).unwrap();
            let id = selection
                .select(&credentials(), &AtomicBool::new(false))
                .unwrap();
            let during = profiles(&mut control).unwrap();
            assert!(
                during.len() == 1
                    && during[0].id == id
                    && during[0].current
                    && during[0].name == "lab"
            );
        }
        assert!(profiles(&mut control).unwrap().is_empty());
        assert!(!run.join("improv-restore").exists());
        fs::remove_file(run.join("improv-renew")).unwrap();
        let mut selection = Selection::begin(new_control(), run).unwrap();
        let id = selection
            .select(&credentials(), &AtomicBool::new(false))
            .unwrap();
        selection.committed().unwrap();
        drop(selection);
        let after = profiles(&mut control).unwrap();
        assert!(
            after.len() == 1 && after[0].current && after[0].id == id && after[0].name == "lab"
        );
        assert!(!run.join("improv-restore").exists());
        assert!(!run.join("improv-renew").exists());
        return;
    }
    assert_eq!(before.len(), 2);
    assert!(before[0].enabled && !before[1].enabled);
    if Path::new("/run/commit").exists() {
        let run = Path::new("/run/client");
        let mut selection = Selection::begin(new_control(), run).unwrap();
        let id = selection
            .select(&credentials(), &AtomicBool::new(false))
            .unwrap();
        selection.committed().unwrap();
        drop(selection);
        let after = profiles(&mut control).unwrap();
        assert!(
            after.len() == 1 && after[0].current && after[0].id == id && after[0].name == "lab"
        );
        assert!(!run.join("improv-restore").exists());
        return;
    }
    if Path::new("/run/crash").exists() {
        let lock = fs::File::create("/run/client/recover.lock").unwrap();
        lock.try_lock().unwrap();
        let mut selection = Selection::begin(new_control(), Path::new("/run/client")).unwrap();
        let id = selection
            .select(&credentials(), &AtomicBool::new(false))
            .unwrap();
        assert!(
            profiles(&mut control)
                .unwrap()
                .iter()
                .any(|p| p.id == id && p.current)
        );
        fs::write("/run/selected", []).unwrap();
        loop {
            std::thread::park();
        }
    }
    for round in 0..3 {
        if round == 1 {
            control.ok("SELECT_NETWORK 0").unwrap();
            assert!(profiles(&mut control).unwrap()[0].current);
        }
        {
            let mut selection = Selection::begin(new_control(), Path::new("/run/client")).unwrap();
            let id = selection
                .select(&credentials(), &AtomicBool::new(false))
                .unwrap();
            let during = profiles(&mut control).unwrap();
            assert_eq!(during.len(), 3);
            assert!(during[0..2].iter().all(|p| !p.enabled));
            assert!(during[2].id == id && during[2].current && during[2].name == "lab");
        }
        let restored = profiles(&mut control).unwrap();
        assert!(same_profiles(&restored, &before));
        if round >= 1 {
            assert!(restored[0].current);
        }
        fs::remove_file("/run/client/improv-renew").unwrap();
    }
}

#[test]
fn failed_reload_keeps_marker_and_blocks_another_add() {
    let run = Runtime::new();
    let mut script = sequence();
    script.0.truncate(8);
    script.0.extend([
        ("REMOVE_NETWORK 3", None),
        ("RECONFIGURE", None),
        ("LIST_NETWORKS", Some(BEFORE.to_vec())),
    ]);
    Selection::begin(&mut script, &run.0)
        .unwrap()
        .select(&credentials(), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(fs::read(run.0.join("improv-restore")).unwrap(), b"");
    assert!(Selection::begin(&mut script, &run.0).is_err());
    assert!(script.0.is_empty());
}

fn commit_sequence() -> Script {
    let mut script = sequence();
    script.0.truncate(8);
    let header = b"network id / ssid / bssid / flags\n".as_slice();
    let old = b"0\tbefore\tany\t[DISABLED]\n1\toff\tany\t[DISABLED]\n2\tsecond\tany\t[DISABLED]\n"
        .as_slice();
    let chosen = b"3\tlab\tany\t[CURRENT]\n".as_slice();
    script.0.extend([
        ("LIST_NETWORKS", Some([header, old, chosen].concat())),
        ("REMOVE_NETWORK 0", Some(OK.to_vec())),
        ("REMOVE_NETWORK 1", Some(OK.to_vec())),
        ("REMOVE_NETWORK 2", Some(OK.to_vec())),
        ("LIST_NETWORKS", Some([header, chosen].concat())),
    ]);
    script
}

#[test]
fn post_commit_faults_leave_a_reload_marker_without_rolling_back() {
    for fault in 8..=13 {
        let run = Runtime::new();
        let mut script = commit_sequence();
        if fault == 13 {
            script.0[8].1 = Some(BEFORE.to_vec());
            script.0.truncate(9);
        } else {
            script.0[fault].1 = None;
            script.0.truncate(fault + 1);
        }
        let mut trial = Selection::begin(&mut script, &run.0).unwrap();
        trial
            .select(&credentials(), &AtomicBool::new(false))
            .unwrap();
        assert!(trial.committed().is_err());
        drop(trial);
        assert!(script.0.is_empty());
        assert!(run.0.join("improv-restore").is_file());
    }
}

#[test]
fn committed_selection_disarms_restore() {
    let run = Runtime::new();
    let mut script = commit_sequence();
    let mut trial = Selection::begin(&mut script, &run.0).unwrap();
    trial
        .select(&credentials(), &AtomicBool::new(false))
        .unwrap();
    assert!(run.0.join("improv-restore").exists());
    trial.committed().unwrap();
    drop(trial);
    assert_eq!(fs::read_dir(&run.0).unwrap().count(), 0);
    assert!(script.0.is_empty());
}

#[test]
fn interrupted_publication_defers_selection_to_recovery() {
    let run = Runtime::new();
    let mut script = sequence();
    script.0.truncate(8);
    let mut trial = Selection::begin(&mut script, &run.0).unwrap();
    trial
        .select(&credentials(), &AtomicBool::new(false))
        .unwrap();
    fs::rename(run.0.join("improv-restore"), run.0.join("improv-publish")).unwrap();
    drop(trial);
    assert!(script.0.is_empty());
    assert!(run.0.join("improv-publish").is_file());
    assert!(!run.0.join("improv-renew").exists());
}

const HANDSHAKE: &str = "wpa_state=4WAY_HANDSHAKE\n";
const DISCONNECTED: &str = "wpa_state=DISCONNECTED\n";

fn listed(row: &[u8]) -> (&'static str, Option<Vec<u8>>) {
    ("LIST_NETWORKS", Some([BEFORE, row].concat()))
}

fn observe(script: &mut Script, statuses: &[(u64, &str)]) -> io::Result<()> {
    let mut handshake = Handshake::default();
    let mut control = script;
    for &(seconds, status) in statuses {
        handshake.observe(&mut control, 3, status, Duration::from_secs(seconds))?;
    }
    Ok(())
}

#[test]
fn rejected_handshakes_are_tried_again_until_the_patience_ends() {
    let rejected = b"3\tlab\tany\t[TEMP-DISABLED]\n";
    let mut script = Script(VecDeque::from([
        listed(rejected),
        ("SELECT_NETWORK 3", Some(OK.to_vec())),
        listed(rejected),
        ("SELECT_NETWORK 3", Some(OK.to_vec())),
        listed(rejected),
    ]));
    let error = observe(
        &mut script,
        &[
            (2, HANDSHAKE),
            (3, HANDSHAKE),
            (6, DISCONNECTED),
            (7, DISCONNECTED),
            (8, HANDSHAKE),
            (12, DISCONNECTED),
            (14, HANDSHAKE),
            (18, DISCONNECTED),
        ],
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(script.0.is_empty());
}

#[test]
fn patience_also_counts_from_a_late_first_rejection() {
    let rejected = b"3\tlab\tany\t[TEMP-DISABLED]\n";
    let mut script = Script(VecDeque::from([
        listed(rejected),
        ("SELECT_NETWORK 3", Some(OK.to_vec())),
        listed(rejected),
        ("SELECT_NETWORK 3", Some(OK.to_vec())),
        listed(rejected),
    ]));
    let error = observe(
        &mut script,
        &[
            (17, HANDSHAKE),
            (21, DISCONNECTED),
            (23, HANDSHAKE),
            (27, DISCONNECTED),
            (29, HANDSHAKE),
            (33, DISCONNECTED),
        ],
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(script.0.is_empty());
}

#[test]
fn one_rejected_handshake_selects_the_candidate_again() {
    let mut script = Script(VecDeque::from([
        listed(b"3\tlab\tany\t[CURRENT][TEMP-DISABLED]\n"),
        ("SELECT_NETWORK 3", Some(OK.to_vec())),
        listed(b"3\tlab\tany\t[CURRENT]\n"),
    ]));
    observe(
        &mut script,
        &[
            (30, HANDSHAKE),
            (34, DISCONNECTED),
            (35, "wpa_state=SCANNING\n"),
            (36, HANDSHAKE),
            (40, DISCONNECTED),
        ],
    )
    .unwrap();
    assert!(script.0.is_empty());
}

#[test]
fn networks_are_not_listed_without_an_observed_handshake() {
    let mut script = Script(VecDeque::new());
    observe(
        &mut script,
        &[
            (20, DISCONNECTED),
            (21, "wpa_state=ASSOCIATING\n"),
            (22, DISCONNECTED),
        ],
    )
    .unwrap();
}

fn search(script: &mut Script, statuses: &[(u64, &str)]) -> io::Result<()> {
    let mut names = NameSearch::default();
    let mut control = script;
    for &(seconds, status) in statuses {
        names.observe(&mut control, 3, status, Duration::from_secs(seconds))?;
    }
    Ok(())
}

#[test]
fn a_network_not_seen_for_eight_seconds_is_asked_for_by_name_once() {
    let mut early = Script(VecDeque::new());
    search(
        &mut early,
        &[(0, DISCONNECTED), (7, "wpa_state=SCANNING\n")],
    )
    .unwrap();
    let mut script = Script(VecDeque::from([
        ("SET_NETWORK 3 scan_ssid 1", Some(OK.to_vec())),
        ("SELECT_NETWORK 3", Some(OK.to_vec())),
    ]));
    search(
        &mut script,
        &[
            (0, DISCONNECTED),
            (7, "wpa_state=SCANNING\n"),
            (8, "wpa_state=SCANNING\n"),
            (20, DISCONNECTED),
        ],
    )
    .unwrap();
    assert!(script.0.is_empty());
}

#[test]
fn a_network_that_was_seen_is_never_asked_for_by_name() {
    for seen in [HANDSHAKE, "wpa_state=ASSOCIATING\n"] {
        let mut script = Script(VecDeque::new());
        search(
            &mut script,
            &[(4, seen), (9, DISCONNECTED), (30, DISCONNECTED)],
        )
        .unwrap();
    }
}

#[test]
fn only_a_disabled_candidate_counts_as_rejected() {
    for (row, expected) in [
        (b"3\tlab\tany\t[TEMP-DISABLED]\n".as_slice(), true),
        (b"3\ta\\tb\tany\t[TEMP-DISABLED]\n", true),
        (b"3\t\xff\tany\t[TEMP-DISABLED]\n", true),
        (b"3\t[TEMP-DISABLED]\tany\t[CURRENT]\n", false),
        (b"30\tlab\tany\t[TEMP-DISABLED]\n", false),
        (b"0\tbefore\tany\t[TEMP-DISABLED]\n3\tlab\tany\t\n", false),
        (b"", false),
    ] {
        let mut script = Script(VecDeque::from([listed(row)]));
        assert_eq!(disabled(&mut &mut script, 3).unwrap(), expected, "{row:?}");
    }
}

#[test]
fn a_rejected_request_for_the_name_search_ends_the_trial() {
    for replies in [
        vec![("SET_NETWORK 3 scan_ssid 1", Some(b"FAIL\n".to_vec()))],
        vec![
            ("SET_NETWORK 3 scan_ssid 1", Some(OK.to_vec())),
            ("SELECT_NETWORK 3", Some(b"FAIL\n".to_vec())),
        ],
    ] {
        let mut script = Script(VecDeque::from(replies));
        let error = search(&mut script, &[(8, DISCONNECTED)]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(script.0.is_empty());
    }
}
