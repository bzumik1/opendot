use player_loop::{
    FILE, INPUT, MAX_BYTES, MIN_BYTES, Mode, SOURCE_PATH,
    alsa::{Pcm, State},
    check_input,
    http_source::Origin,
    marked, session, wav,
    wav::Decoder,
};
use std::{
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

fn run_fake(mode: Mode, seconds: usize, fail_after: Option<u64>) -> Result<String, String> {
    session(mode, &tone(seconds), |frames, errno| {
        Ok(Fake {
            frames,
            errno,
            state: State::Setup,
            base: Instant::now(),
            fail_after,
        })
    })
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
    for mode in [Mode::Play, Mode::Truncated] {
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
