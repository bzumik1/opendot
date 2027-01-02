use crate::{
    alsa_device::{self, Target},
    alsa_identity, announce, dl2, encrypted_loop, guest_guard as guard,
    mixer::Mixer,
    pcm::{Format, Sink},
    speaker::{self, Board, Card, Ceiling, Controls, Opening, Speaker},
    speaker_board::Hardware,
};
use std::{
    ffi::{c_char, c_int, c_long, c_uint, c_void},
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const PLAYBACK: Target = Target {
    address: "hw:0,1",
    card: 0,
    device: 1,
    pcm_id: "Loopback PCM",
};
const LOOPBACK_CARD: Card = Card {
    index: 0,
    id: "Loopback",
    name: "Loopback",
    driver: "Loopback",
};
const IFACE_MIXER: c_int = 2;
const FRAME: usize = 4;
const SECOND: usize = 96_000 * FRAME;
const SWITCHES: [&str; 5] = [
    "Safe Mode Switch",
    "Ramp Up Switch",
    "Ramp Down Switch",
    "O04 I40 Switch",
    "O05 I41 Switch",
];

#[link(name = "asound")]
unsafe extern "C" {
    fn snd_ctl_open(out: *mut *mut c_void, name: *const c_char, mode: c_int) -> c_int;
    fn snd_ctl_close(ctl: *mut c_void) -> c_int;
    fn snd_ctl_elem_info_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_info_free(info: *mut c_void);
    fn snd_ctl_elem_info_set_interface(info: *mut c_void, interface: c_int);
    fn snd_ctl_elem_info_set_name(info: *mut c_void, name: *const c_char);
    fn snd_ctl_add_integer_elem_set(
        ctl: *mut c_void,
        info: *mut c_void,
        elements: c_uint,
        members: c_uint,
        min: c_long,
        max: c_long,
        step: c_long,
    ) -> c_int;
    fn snd_ctl_add_boolean_elem_set(
        ctl: *mut c_void,
        info: *mut c_void,
        elements: c_uint,
        members: c_uint,
    ) -> c_int;
    fn snd_ctl_elem_id_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_id_free(id: *mut c_void);
    fn snd_ctl_elem_id_set_interface(id: *mut c_void, interface: c_int);
    fn snd_ctl_elem_id_set_name(id: *mut c_void, name: *const c_char);
    fn snd_ctl_elem_remove(ctl: *mut c_void, id: *mut c_void) -> c_int;
    fn snd_ctl_elem_unlock(ctl: *mut c_void, id: *mut c_void) -> c_int;
}

struct Created {
    ctl: *mut c_void,
    names: Vec<String>,
}

impl Created {
    fn new(digital_max: c_long) -> Self {
        let mut ctl = std::ptr::null_mut();
        assert!(unsafe { snd_ctl_open(&raw mut ctl, c"hw:0".as_ptr(), 0) } >= 0);
        let mut created = Self {
            ctl,
            names: Vec::new(),
        };
        for name in ["Digital Volume", "Speaker Volume"]
            .into_iter()
            .chain(SWITCHES)
        {
            created.remove(name);
        }
        created.add("Digital Volume", |ctl, info| unsafe {
            snd_ctl_add_integer_elem_set(ctl, info, 1, 1, 0, digital_max, 1)
        });
        created.add("Speaker Volume", |ctl, info| unsafe {
            snd_ctl_add_integer_elem_set(ctl, info, 1, 1, 0, 1, 1)
        });
        for name in SWITCHES {
            created.add(name, |ctl, info| unsafe {
                snd_ctl_add_boolean_elem_set(ctl, info, 1, 1)
            });
        }
        let mut mixer = Mixer::open(&LOOPBACK_CARD).unwrap();
        for name in &SWITCHES[..3] {
            mixer.write(name, 1).unwrap();
        }
        created
    }

    fn add(&mut self, name: &str, create: impl FnOnce(*mut c_void, *mut c_void) -> c_int) {
        let text = std::ffi::CString::new(name).unwrap();
        let mut info = std::ptr::null_mut();
        assert!(unsafe { snd_ctl_elem_info_malloc(&raw mut info) } >= 0);
        unsafe {
            snd_ctl_elem_info_set_interface(info, IFACE_MIXER);
            snd_ctl_elem_info_set_name(info, text.as_ptr());
        }
        let code = create(self.ctl, info);
        unsafe { snd_ctl_elem_info_free(info) };
        assert!(code >= 0, "cannot create {name}: {code}");
        self.names.push(name.to_owned());
        self.with_id(name, |ctl, id| {
            let code = unsafe { snd_ctl_elem_unlock(ctl, id) };
            assert!(code >= 0, "cannot unlock {name}: {code}");
        });
    }

    fn remove(&self, name: &str) {
        self.with_id(name, |ctl, id| {
            unsafe { snd_ctl_elem_remove(ctl, id) };
        });
    }

    fn with_id(&self, name: &str, act: impl FnOnce(*mut c_void, *mut c_void)) {
        let text = std::ffi::CString::new(name).unwrap();
        let mut id = std::ptr::null_mut();
        assert!(unsafe { snd_ctl_elem_id_malloc(&raw mut id) } >= 0);
        unsafe {
            snd_ctl_elem_id_set_interface(id, IFACE_MIXER);
            snd_ctl_elem_id_set_name(id, text.as_ptr());
        }
        act(self.ctl, id);
        unsafe { snd_ctl_elem_id_free(id) };
    }
}

impl Drop for Created {
    fn drop(&mut self) {
        for name in std::mem::take(&mut self.names) {
            self.remove(&name);
        }
        unsafe { snd_ctl_close(self.ctl) };
    }
}

struct Guest {
    inner: Hardware,
    closed: bool,
    stuck: bool,
}

impl Board for Guest {
    type Pcm = <Hardware as Board>::Pcm;

    fn verify(&mut self) -> Result<(), String> {
        self.inner.verify()
    }

    fn disarm(&mut self) -> Result<(), String> {
        self.inner.disarm()
    }

    fn arm(&mut self) -> Result<(), String> {
        self.inner.arm()
    }

    fn open(&mut self) -> Result<Self::Pcm, Opening> {
        self.closed = false;
        self.inner.open()
    }

    fn close(&mut self, pcm: Self::Pcm) -> Result<(), String> {
        let result = self.inner.close(pcm);
        self.closed = result.is_ok();
        result
    }

    fn fault(&mut self) -> bool {
        self.inner.fault()
    }

    fn off(&mut self) -> bool {
        self.closed && !self.stuck
    }

    fn silence(&mut self) -> Result<(), String> {
        self.inner.silence()
    }
}

struct Fixture {
    root: PathBuf,
    _created: Created,
}

impl Fixture {
    fn new(name: &str, digital_max: c_long) -> Self {
        guard::require_marker().unwrap();
        guard::require_virtual(Path::new("/")).unwrap();
        alsa_device::refuse_alsa_environment().unwrap();
        alsa_identity::verify(Path::new("/")).unwrap();
        let root = PathBuf::from(format!("/tmp/speaker-{name}"));
        let _ = fs::remove_dir_all(&root);
        let amplifier = root.join("sys/bus/i2c/drivers/max98396/1-0038");
        fs::create_dir_all(&amplifier).unwrap();
        fs::write(amplifier.join("speaker_fault"), "0\n").unwrap();
        fs::write(amplifier.join("speaker_silence"), "").unwrap();
        let property = root.join("proc/device-tree/sound");
        fs::create_dir_all(&property).unwrap();
        fs::write(property.join("opendot,playback-enabled"), "").unwrap();
        Self {
            root,
            _created: Created::new(digital_max),
        }
    }

    fn board(&self) -> Guest {
        Guest {
            inner: Hardware::with(&self.root, PLAYBACK, LOOPBACK_CARD).unwrap(),
            closed: true,
            stuck: false,
        }
    }

    fn speaker(&self, dbfs: i32) -> Speaker<Guest, Ceiling> {
        Speaker::new(self.board(), Ceiling::new(dbfs).unwrap()).unwrap()
    }

    fn set_fault(&self) {
        let file = self
            .root
            .join("sys/bus/i2c/drivers/max98396/1-0038/speaker_fault");
        fs::write(file, "1\n").unwrap();
    }

    fn silenced(&self) -> bool {
        let file = self
            .root
            .join("sys/bus/i2c/drivers/max98396/1-0038/speaker_silence");
        fs::read_to_string(file).unwrap() == "1"
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn probe() -> Mixer {
    Mixer::open(&LOOPBACK_CARD).unwrap()
}

fn routes_and_volume(expected_volume: i64, expected_route: i64) {
    let mut mixer = probe();
    assert_eq!(mixer.read("Digital Volume").unwrap(), expected_volume);
    for route in speaker::ROUTES {
        assert_eq!(mixer.read(route).unwrap(), expected_route, "{route}");
    }
}

fn status(path: &str) -> String {
    fs::read_to_string(format!("/proc/asound/card0/{path}/sub0/status"))
        .unwrap()
        .trim()
        .to_owned()
}

fn assert_closed() {
    assert_eq!(status("pcm1p"), "closed");
    assert_eq!(status("pcm0c"), "closed");
}

fn record(seconds: &str) -> thread::JoinHandle<Output> {
    let recorder = Command::new("/usr/bin/arecord")
        .args([
            "-q",
            "--fatal-errors",
            "-D",
            "hw:0,0",
            "-t",
            "raw",
            "-f",
            "S16_LE",
            "-c",
            "2",
            "-r",
            "96000",
            "--period-size=960",
            "--buffer-size=30720",
            "-d",
            seconds,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let capture = thread::spawn(move || recorder.wait_with_output().unwrap());
    let deadline = Instant::now() + Duration::from_secs(2);
    while !status("pcm0c").contains("RUNNING") {
        assert!(
            Instant::now() < deadline && !capture.is_finished(),
            "capture did not start"
        );
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(80));
    capture
}

fn square(frames: usize, value: i16) -> Vec<u8> {
    value
        .to_le_bytes()
        .iter()
        .copied()
        .cycle()
        .take(frames * FRAME)
        .collect()
}

fn first_sound(data: &[u8]) -> usize {
    data.as_chunks::<FRAME>()
        .0
        .iter()
        .position(|frame| *frame != [0; FRAME])
        .map_or(data.len(), |index| index * FRAME)
}

fn pace(
    speaker: &mut Speaker<Guest, Ceiling>,
    cancel: &AtomicBool,
    chunks: usize,
    each: impl Fn(usize),
) -> bool {
    speaker.begin(dl2::FORMAT);
    for index in 0..chunks {
        each(index);
        if !speaker.write(&square(4_800, 20_000), cancel) {
            return false;
        }
    }
    true
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn speaker_plays_exact_scaled_samples_through_the_loopback() {
    let fixture = Fixture::new("stream", 67);
    let mut speaker = fixture.speaker(-12);
    assert_closed();
    routes_and_volume(0, 0);
    let capture = record("2");
    let cancel = AtomicBool::new(false);
    speaker.begin(dl2::FORMAT);
    for index in 0..10 {
        assert!(speaker.write(&square(4_800, 20_000), &cancel));
        if index == 2 {
            routes_and_volume(speaker::DIGITAL_VOLUME_MAX, 1);
        }
    }
    assert!(speaker.drain(&cancel));
    assert!(speaker.healthy());
    let result = capture.join().unwrap();
    assert!(result.status.success());
    assert_closed();
    routes_and_volume(0, 0);
    assert!(!fixture.silenced());
    assert_eq!(result.stdout.len(), 2 * SECOND);
    let offset = first_sound(&result.stdout);
    assert!(offset >= 3_840 && offset + 48_000 * FRAME + 3_840 <= result.stdout.len());
    let scaled = Ceiling::new(-12).unwrap().scale(20_000);
    assert!(scaled != 20_000);
    let expected = square(48_000, scaled);
    assert!(result.stdout[offset..offset + expected.len()] == expected[..]);
    assert!(
        result.stdout[offset + expected.len()..]
            .iter()
            .all(|byte| *byte == 0)
    );
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn speaker_cancel_stops_the_stream_and_disarms() {
    let fixture = Fixture::new("cancel", 67);
    let mut speaker = fixture.speaker(-30);
    let capture = record("2");
    let cancel = AtomicBool::new(false);
    let finished = pace(&mut speaker, &cancel, 20, |index| {
        if index == 3 {
            routes_and_volume(speaker::DIGITAL_VOLUME_MAX, 1);
            cancel.store(true, Ordering::SeqCst);
        }
    });
    assert!(!finished);
    speaker.discard();
    assert!(speaker.healthy());
    assert_closed_after(capture);
    routes_and_volume(0, 0);
    assert!(!fixture.silenced());
}

fn assert_closed_after(capture: thread::JoinHandle<Output>) {
    let result = capture.join().unwrap();
    assert!(result.status.success());
    assert_closed();
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn speaker_plays_on_after_an_underrun() {
    let fixture = Fixture::new("underrun", 67);
    let mut speaker = fixture.speaker(-12);
    let capture = record("2");
    let cancel = AtomicBool::new(false);
    speaker.begin(dl2::FORMAT);
    for index in 0..10 {
        if index == 5 {
            thread::sleep(Duration::from_millis(300));
        }
        assert!(speaker.write(&square(4_800, 20_000), &cancel), "{index}");
    }
    assert!(speaker.restarts() >= 1);
    assert!(speaker.drain(&cancel));
    assert!(speaker.healthy());
    let result = capture.join().unwrap();
    assert!(result.status.success());
    assert_closed();
    routes_and_volume(0, 0);
    assert!(!fixture.silenced());
    let scaled = Ceiling::new(-12).unwrap().scale(20_000);
    let sounding = result
        .stdout
        .as_chunks::<FRAME>()
        .0
        .iter()
        .filter(|frame| **frame == square(1, scaled)[..])
        .count();
    assert!(sounding >= 48_000, "{sounding}");
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn speaker_fills_a_silent_source_without_an_underrun() {
    let fixture = Fixture::new("silence", 67);
    let mut speaker = fixture.speaker(-12);
    let capture = record("2");
    let cancel = AtomicBool::new(false);
    speaker.begin(dl2::FORMAT);
    for index in 0..10 {
        if index == 5 {
            let silent = Instant::now();
            while silent.elapsed() < Duration::from_millis(300) {
                thread::sleep(Duration::from_millis(10));
                assert!(speaker.keep(&cancel));
            }
        }
        assert!(speaker.write(&square(4_800, 20_000), &cancel), "{index}");
    }
    assert_eq!(speaker.restarts(), 0);
    assert!(speaker.drain(&cancel));
    assert!(speaker.healthy() && speaker.underruns().is_empty());
    let result = capture.join().unwrap();
    assert!(result.status.success());
    assert_closed();
    routes_and_volume(0, 0);
    let scaled = Ceiling::new(-12).unwrap().scale(20_000);
    let frames = result.stdout.as_chunks::<FRAME>().0;
    let sounding = frames
        .iter()
        .filter(|frame| **frame == square(1, scaled)[..])
        .count();
    assert!(
        (47_520..=47_521).contains(&sounding),
        "{sounding} full frames"
    );
    let first = frames
        .iter()
        .position(|frame| **frame != [0; FRAME])
        .unwrap();
    let last = frames
        .iter()
        .rposition(|frame| **frame != [0; FRAME])
        .unwrap();
    let silent = frames[first..last]
        .iter()
        .filter(|frame| **frame == [0; FRAME])
        .count();
    assert!(
        (20_000..=32_000).contains(&silent),
        "{silent} silent frames"
    );
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn speaker_fault_during_the_stream_stops_it_for_good() {
    let fixture = Fixture::new("fault", 67);
    let mut speaker = fixture.speaker(-30);
    let capture = record("2");
    let cancel = AtomicBool::new(false);
    let finished = pace(&mut speaker, &cancel, 20, |index| {
        if index == 3 {
            routes_and_volume(speaker::DIGITAL_VOLUME_MAX, 1);
            fixture.set_fault();
        }
    });
    assert!(!finished);
    assert!(!speaker.healthy());
    assert!(!speaker.drain(&cancel));
    assert_closed_after(capture);
    routes_and_volume(0, 0);
    assert!(!fixture.silenced());
    assert!(!speaker.write(&square(480, 20_000), &cancel));
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn speaker_silences_an_amplifier_that_stays_on() {
    let fixture = Fixture::new("stuck", 67);
    let mut board = fixture.board();
    board.stuck = true;
    let mut speaker = Speaker::new(board, Ceiling::new(-30).unwrap()).unwrap();
    let capture = record("2");
    let cancel = AtomicBool::new(false);
    speaker.begin(dl2::FORMAT);
    assert!(speaker.write(&square(4_800, 20_000), &cancel));
    assert!(!speaker.drain(&cancel));
    assert!(!speaker.healthy());
    assert_closed_after(capture);
    routes_and_volume(0, 0);
    assert!(fixture.silenced());
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn speaker_refuses_a_digital_volume_with_the_wrong_maximum() {
    let fixture = Fixture::new("range", 66);
    let error = Speaker::new(fixture.board(), Ceiling::new(-30).unwrap())
        .err()
        .expect("the board must be refused");
    assert!(error.contains("wrong range"), "{error}");
    assert_closed();
    routes_and_volume(0, 0);
}

struct Recording {
    inner: Speaker<Guest, Ceiling>,
    seen: Arc<Mutex<Vec<u8>>>,
}

impl Sink for Recording {
    fn begin(&mut self, format: Format) {
        self.inner.begin(format);
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        self.seen.lock().unwrap().extend_from_slice(pcm);
        self.inner.write(pcm, cancel)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        self.inner.drain(cancel)
    }

    fn discard(&mut self) {
        self.inner.discard();
    }

    fn healthy(&self) -> bool {
        self.inner.healthy()
    }
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn encrypted_announcement_reaches_the_speaker_with_the_ceiling() {
    let fixture = Fixture::new("chain", 67);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink: announce::Device = Box::new(Recording {
        inner: fixture.speaker(-30),
        seen: Arc::clone(&seen),
    });
    let capture = record("3");
    crate::output::tests::encrypted_playback(sink, &encrypted_loop::tone(), |_| {});
    let result = capture.join().unwrap();
    assert!(result.status.success());
    assert_closed();
    routes_and_volume(0, 0);
    assert!(!fixture.silenced());
    let seen = seen.lock().unwrap().clone();
    let start = first_sound(&seen);
    assert_eq!(
        encrypted_loop::digest(&seen[start..start + 384_000]),
        "a17e10fcf835e98caadd8ce85e930281c6994c779d6c09669ef6cb91bf5e5a01"
    );
    let expected = Ceiling::new(-30).unwrap().apply(&seen);
    let expected = &expected[first_sound(&expected)..];
    assert_eq!(result.stdout.len(), 3 * SECOND);
    let offset = first_sound(&result.stdout);
    assert!(offset + expected.len() + 3_840 <= result.stdout.len());
    assert!(result.stdout[offset..offset + expected.len()] == *expected);
    assert!(
        result.stdout[offset + expected.len()..]
            .iter()
            .all(|byte| *byte == 0)
    );
}
