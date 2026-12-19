use player_loop::{
    FILE, INPUT, MAX_BYTES, MIN_BYTES, Mode, SOURCE_PATH,
    alsa::{Pcm, State},
    check_input,
    http_source::Origin,
    loopback::Device,
    marked, only_loopback_net, require_virtual, session, virtual_machine, wav,
    wav::Decoder,
};
use std::{
    ffi::OsString,
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Fake {
    frames: Arc<AtomicU64>,
    errno: Arc<Mutex<Option<i32>>>,
    state: State,
    base: Instant,
    fail_after: Option<u64>,
    halt_error: Option<i32>,
    halts: Arc<AtomicU64>,
}

impl Pcm for Fake {
    fn prepare(&mut self) -> Result<(), i32> {
        self.state = State::Prepared;
        Ok(())
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
        if self
            .fail_after
            .is_some_and(|limit| self.frames.load(Ordering::SeqCst) >= limit)
        {
            *self.errno.lock().unwrap() = Some(5);
            return Err(5);
        }
        let frames = (pcm.len() / 4).min(960);
        thread::sleep(Duration::from_millis(1));
        self.frames.fetch_add(frames as u64, Ordering::SeqCst);
        self.state = State::Running;
        Ok(frames)
    }

    fn wait(&mut self, _: Duration) -> Result<bool, i32> {
        Ok(true)
    }

    fn queued(&mut self) -> Result<u64, i32> {
        Ok(0)
    }

    fn state(&mut self) -> State {
        self.state
    }

    fn drain(&mut self) -> Result<(), i32> {
        self.state = State::Setup;
        Ok(())
    }

    fn halt(&mut self) -> Result<(), i32> {
        self.halts.fetch_add(1, Ordering::SeqCst);
        if let Some(code) = self.halt_error {
            return Err(code);
        }
        self.state = State::Setup;
        Ok(())
    }

    fn now(&mut self) -> Duration {
        self.base.elapsed()
    }

    fn sleep(&mut self, span: Duration) {
        thread::sleep(span);
    }
}

fn tone(seconds: usize) -> Vec<u8> {
    (0..48_000 * seconds)
        .flat_map(|index| (((index % 100) as i16 - 50) * 100).to_le_bytes())
        .collect()
}

fn run_halting(
    mode: Mode,
    seconds: usize,
    fail_after: Option<u64>,
    halt_error: Option<i32>,
    halts: &Arc<AtomicU64>,
) -> Result<String, String> {
    let halts = Arc::clone(halts);
    session(mode, &tone(seconds), |frames, errno| {
        Ok(Fake {
            frames,
            errno,
            state: State::Setup,
            base: Instant::now(),
            fail_after,
            halt_error,
            halts,
        })
    })
}

fn run_fake(mode: Mode, seconds: usize, fail_after: Option<u64>) -> Result<String, String> {
    run_halting(mode, seconds, fail_after, None, &Arc::default())
}

#[test]
fn play_outputs_every_frame_twice() {
    let counts = run_fake(Mode::Play, 1, None).unwrap();
    assert!(counts.contains("frames_in=48000 frames_out=96000 begins=1 drains=1"));
    assert!(counts.contains("discards=0"));
}

#[test]
fn stop_discards_before_the_end() {
    let counts = run_fake(Mode::Stop, 2, None).unwrap();
    assert!(counts.contains("stopped_at=Some("));
    assert!(!counts.contains("discards=0"));
}

#[test]
fn a_malformed_response_plays_nothing() {
    let counts = run_fake(Mode::Malformed, 1, None).unwrap();
    assert!(counts.contains("frames_in=0 frames_out=0 begins=0"));
}

#[test]
fn a_truncated_response_plays_only_what_arrived() {
    let counts = run_fake(Mode::Truncated, 1, None).unwrap();
    assert!(counts.contains("begins=1 drains=1"));
    assert!(!counts.contains("frames_in=48000"));
}

#[test]
fn a_device_error_is_never_a_success() {
    for mode in [Mode::Play, Mode::Truncated, Mode::CueDelay, Mode::PairDelay] {
        let error = run_fake(mode, 1, Some(20_000)).unwrap_err();
        assert!(error.contains("errno=Some(5)"), "{error}");
    }
}

#[test]
fn a_failed_open_is_reported_and_stops_the_server() {
    let error = session::<Fake>(Mode::Play, &tone(1), |_, _| Err("no device".into()));
    assert_eq!(error.unwrap_err(), "no device");
}

#[test]
fn the_marker_must_be_exact_and_single() {
    assert!(marked("console=ttyAMA0 opendot.player_loop=1 quiet\n"));
    for text in [
        "",
        "console=ttyAMA0",
        "opendot.player_loop=0",
        "opendot.player_loop=10",
        "opendot.player_loop",
        "opendot.player_loop=1 opendot.player_loop=1",
        "opendot.player_loop=1 opendot.player_loop=0",
        "xopendot.player_loop=1",
    ] {
        assert!(!marked(text), "{text}");
    }
}

#[test]
fn the_input_is_bounded() {
    for good in [MIN_BYTES, 96_000, MAX_BYTES] {
        assert!(check_input(good).is_ok());
    }
    for bad in [0, 1, MIN_BYTES - 2, 96_001, MAX_BYTES + 2] {
        assert!(check_input(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_wav_header_decodes_to_the_input_format() {
    let pcm = tone(1);
    let bytes = wav(&pcm);
    let mut decoder = Decoder::open(&bytes[..]).ok().unwrap();
    assert_eq!(decoder.format(), INPUT);
    let mut total = 0;
    while let Some(block) = decoder.next_block().unwrap() {
        total += block.len();
    }
    assert_eq!(total, pcm.len());
}

#[test]
fn the_lab_source_is_an_approved_loopback_origin() {
    let origin = Origin::parse(&format!("http://127.0.0.1:4000{SOURCE_PATH}")).unwrap();
    assert!(
        origin
            .admit(&format!("http://127.0.0.1:4000{SOURCE_PATH}{FILE}"))
            .is_ok()
    );
}

#[test]
fn the_cue_is_drained_before_a_delayed_source() {
    let counts = run_fake(Mode::CueDelay, 1, None).unwrap();
    assert!(counts.contains("frames_in=55680 frames_out=111360 begins=2 drains=2"));
    assert!(counts.contains("segments=[7680, 48000]"));
    assert!(counts.contains("requests=1"));
}

#[test]
fn each_speech_target_is_drained_before_the_next_source() {
    let counts = run_fake(Mode::PairDelay, 1, None).unwrap();
    assert!(counts.contains("frames_in=96000 frames_out=192000 begins=2 drains=2"));
    assert!(counts.contains("segments=[48000, 48000]"));
    assert!(counts.contains("requests=2"));
    assert!(counts.contains("ticket=Some(true)"));
}

#[test]
fn the_new_modes_have_fixed_names() {
    for mode in [Mode::CueDelay, Mode::PairDelay] {
        assert_eq!(Mode::parse(mode.name()), Some(mode));
    }
    assert_eq!(Mode::CueDelay.name(), "cue-delay");
    assert_eq!(Mode::PairDelay.name(), "pair-delay");
    for name in ["cue_delay", "pair", "cue-delay ", ""] {
        assert_eq!(Mode::parse(name), None, "{name}");
    }
}

#[test]
fn only_a_dummy_virt_machine_is_accepted() {
    assert!(virtual_machine(b"linux,dummy-virt\0"));
    assert!(virtual_machine(b"vendor,board\0linux,dummy-virt\0"));
    for bytes in [
        &b""[..],
        b"mediatek,mt8519\0",
        b"linux,dummy-virt2\0",
        b"xlinux,dummy-virt\0",
        b"linux,dummy",
    ] {
        assert!(!virtual_machine(bytes), "{bytes:?}");
    }
}

#[test]
fn only_the_loopback_interface_is_accepted() {
    let names = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
    assert!(only_loopback_net(&names(&["lo"])));
    for list in [&[][..], &["eth0"], &["lo", "eth0"], &["lo", "lo"], &["lo0"]] {
        assert!(!only_loopback_net(&names(list)), "{list:?}");
    }
}

struct Root(PathBuf);

impl Root {
    fn new(name: &str, compatible: Option<&[u8]>, nets: &[&str]) -> Self {
        let root = std::env::temp_dir().join(format!("player-loop-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("proc/device-tree")).unwrap();
        if let Some(bytes) = compatible {
            fs::write(root.join("proc/device-tree/compatible"), bytes).unwrap();
        }
        fs::create_dir_all(root.join("sys/class/net")).unwrap();
        for net in nets {
            fs::create_dir(root.join("sys/class/net").join(net)).unwrap();
        }
        Self(root)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_machine_check_reads_the_device_tree_and_the_interfaces() {
    let good = Root::new("good", Some(b"linux,dummy-virt\0"), &["lo"]);
    assert!(require_virtual(&good.0).is_ok());
    for (name, compatible, nets) in [
        ("real", Some(&b"mediatek,mt8519\0"[..]), &["lo"][..]),
        ("nic", Some(&b"linux,dummy-virt\0"[..]), &["lo", "wlan0"]),
        ("bare", Some(&b"linux,dummy-virt\0"[..]), &[]),
        ("nolo", Some(&b"linux,dummy-virt\0"[..]), &["eth0"]),
        ("none", None, &["lo"]),
    ] {
        let root = Root::new(name, compatible, nets);
        assert!(require_virtual(&root.0).is_err(), "{name}");
    }
    let long = Root::new("long", Some(&[b'a'; 5_000]), &["lo"]);
    assert!(require_virtual(&long.0).is_err());
}

const WORKER: &str = "PLAYER_LOOP_GUARD_WORKER";

#[test]
fn opening_the_device_checks_the_loopback_identity_first() {
    if std::env::var_os(WORKER).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "opening_the_device_checks_the_loopback_identity_first",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(WORKER, "1")
            .env("ALSA_CONFIG_PATH", "/nonexistent/player-loop-alsa.conf")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            stdout.contains("guard refused: ALSA_CONFIG_PATH is set"),
            "{stdout}"
        );
        return;
    }
    let errno = Arc::new(Mutex::new(None));
    let error = Device::open(Arc::new(AtomicU64::new(0)), Arc::clone(&errno))
        .err()
        .unwrap();
    assert_eq!(error, "ALSA_CONFIG_PATH is set");
    assert_eq!(*errno.lock().unwrap(), None);
    println!("guard refused: {error}");
}

#[test]
fn a_halt_fault_is_the_only_halt_failure_that_succeeds() {
    let halts = Arc::new(AtomicU64::new(0));
    let counts = run_halting(Mode::HaltFault, 2, None, None, &halts).unwrap();
    assert!(counts.contains("mode=halt-fault"), "{counts}");
    assert!(counts.contains("halt=Some(5)"), "{counts}");
    assert!(counts.contains("errno=None"), "{counts}");
    assert!(counts.contains("requests=1"), "{counts}");
    assert!(counts.contains("begins=1"), "{counts}");
    assert!(counts.contains("injected=1"), "{counts}");
    assert!(counts.contains("healthy_at_quiet=Some(false)"), "{counts}");
    assert!(
        counts.contains("refused=Some(\"the output failed\")"),
        "{counts}"
    );
    assert!(counts.contains("healthy_after=Some(false)"), "{counts}");
    assert_eq!(halts.load(Ordering::SeqCst), 1);
}

#[test]
fn a_halt_that_really_fails_is_not_the_expected_halt_fault() {
    let halts = Arc::new(AtomicU64::new(0));
    let error = run_halting(Mode::HaltFault, 2, None, Some(5), &halts).unwrap_err();
    assert!(
        error.contains("the halt fault was not injected once"),
        "{error}"
    );
}

#[test]
fn a_device_error_is_never_the_expected_halt_fault() {
    let error = run_fake(Mode::HaltFault, 1, Some(2_000)).unwrap_err();
    assert!(error.contains("errno=Some(5)"), "{error}");
}

#[test]
fn the_other_modes_still_fail_on_a_halt_error() {
    for mode in [Mode::Stop, Mode::Play] {
        let halts = Arc::new(AtomicU64::new(0));
        let result = run_halting(mode, 2, Some(20_000), Some(5), &halts);
        let error = result.unwrap_err();
        assert!(error.contains("the halt failed"), "{error}");
    }
}

#[test]
fn the_other_modes_never_inject_a_halt_fault() {
    for mode in [Mode::Play, Mode::Stop, Mode::Truncated, Mode::Malformed] {
        let halts = Arc::new(AtomicU64::new(0));
        let counts = run_halting(mode, 2, None, None, &halts).unwrap();
        assert!(counts.contains("halt=None"), "{counts}");
        assert!(!counts.contains("injected="), "{counts}");
    }
}

#[test]
fn the_halt_fault_mode_has_a_fixed_name() {
    assert_eq!(Mode::HaltFault.name(), "halt-fault");
    assert_eq!(Mode::parse("halt-fault"), Some(Mode::HaltFault));
    for name in ["halt_fault", "halt", "halt-fault ", "Halt-Fault"] {
        assert_eq!(Mode::parse(name), None, "{name}");
    }
}
