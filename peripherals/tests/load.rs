mod common;

use common::Sysfs;
use opendot_peripherals::{
    load::{self, BRIGHT, History, MAX_GAP},
    room::{Calibration, Estimator, Input, Sensor, Snapshot},
};
use std::time::{Duration, Instant};

fn status(sysfs: &Sysfs, card: u32, device: &str, sub: u32, text: &str) {
    sysfs.put(&format!("asound/card{card}/{device}/sub{sub}/status"), text);
}

fn playing(sysfs: &Sysfs) -> Option<bool> {
    load::playback(&sysfs.tree())
}

fn running() -> &'static str {
    "state: RUNNING\nowner_pid   : 123\ntrigger_time: 1.0\ntstamp      : 2.0\ndelay       : 64\navail       : 960\navail_max   : 1024\n-----\nhw_ptr      : 4096\nappl_ptr    : 4160"
}

#[test]
fn only_closed_streams_are_quiet() {
    let sysfs = Sysfs::new();
    status(&sysfs, 0, "pcm0p", 0, "closed");
    assert_eq!(playing(&sysfs), Some(false));
    status(&sysfs, 0, "pcm1p", 0, "closed");
    status(&sysfs, 1, "pcm0p", 0, "closed");
    assert_eq!(playing(&sysfs), Some(false));
}

#[test]
fn running_and_draining_are_playing_also_with_an_unknown_stream() {
    for text in [running(), "state: DRAINING\nowner_pid   : 5"] {
        let sysfs = Sysfs::new();
        status(&sysfs, 0, "pcm0p", 0, text);
        assert_eq!(playing(&sysfs), Some(true), "{text}");
        status(&sysfs, 0, "pcm0p", 1, "garbage");
        assert_eq!(playing(&sysfs), Some(true), "{text}");
        sysfs.put("asound/card0/pcm1p/sub0/other", "x");
        assert_eq!(playing(&sysfs), Some(true), "{text}");
        status(&sysfs, 0, "pcm2p", 0, "closed");
        assert_eq!(playing(&sysfs), Some(true), "{text}");
    }
    let sysfs = Sysfs::new();
    status(&sysfs, 0, "pcm0p", 0, "closed");
    status(&sysfs, 1, "pcm0p", 0, running());
    sysfs.put("asound/card2/pcm0p/sub0/nostatus", "x");
    assert_eq!(playing(&sysfs), Some(true));
}

#[test]
fn setup_and_prepared_are_quiet() {
    for text in [
        "state: SETUP\nowner_pid   : 1",
        "state: PREPARED\nowner_pid   : 1",
    ] {
        let sysfs = Sysfs::new();
        status(&sysfs, 0, "pcm0p", 0, text);
        assert_eq!(playing(&sysfs), Some(false), "{text}");
        status(&sysfs, 0, "pcm0p", 1, "closed");
        assert_eq!(playing(&sysfs), Some(false), "{text}");
    }
}

#[test]
fn other_states_and_garbage_are_unknown() {
    for text in [
        "state: OPEN\nowner_pid   : 1",
        "state: XRUN\nowner_pid   : 1",
        "state: PAUSED\nowner_pid   : 1",
        "state: SUSPENDED\nowner_pid   : 1",
        "state: DISCONNECTED\nowner_pid   : 1",
        "state: running",
        "state:",
        "",
        "\n",
        "garbage",
        "closedx",
        "owner_pid: 1\nstate: RUNNING",
    ] {
        let sysfs = Sysfs::new();
        status(&sysfs, 0, "pcm0p", 0, text);
        assert_eq!(playing(&sysfs), None, "{text:?}");
    }
}

#[test]
fn an_unknown_stream_spoils_quiet_ones() {
    let sysfs = Sysfs::new();
    status(&sysfs, 0, "pcm0p", 0, "closed");
    status(&sysfs, 0, "pcm0p", 1, "state: OPEN");
    assert_eq!(playing(&sysfs), None);
    let sysfs = Sysfs::new();
    status(&sysfs, 0, "pcm0p", 0, "closed");
    sysfs.put("asound/card0/pcm0p/sub1/other", "x");
    assert_eq!(playing(&sysfs), None);
    let sysfs = Sysfs::new();
    status(&sysfs, 0, "pcm0p", 0, "state: PREPARED");
    status(&sysfs, 1, "pcm0p", 0, "closed");
    status(&sysfs, 1, "pcm1p", 0, "");
    assert_eq!(playing(&sysfs), None);
}

#[test]
fn nothing_to_look_at_is_unknown() {
    let sysfs = Sysfs::new();
    assert_eq!(playing(&sysfs), None);
    sysfs.put("asound/version", "Advanced Linux Sound Architecture");
    assert_eq!(playing(&sysfs), None);
    sysfs.put("asound/cards", " 0 [x]: y");
    assert_eq!(playing(&sysfs), None);
    std::fs::create_dir_all(sysfs.0.join("asound/card0")).unwrap();
    assert_eq!(playing(&sysfs), None);
    std::fs::create_dir_all(sysfs.0.join("asound/card0/pcm0p")).unwrap();
    assert_eq!(playing(&sysfs), None);
    status(&sysfs, 0, "pcm0c", 0, "closed");
    assert_eq!(playing(&sysfs), None);
}

#[test]
fn capture_streams_are_ignored() {
    let sysfs = Sysfs::new();
    status(&sysfs, 0, "pcm0p", 0, "closed");
    status(&sysfs, 0, "pcm0c", 0, running());
    status(&sysfs, 0, "pcm1c", 0, "garbage");
    assert_eq!(playing(&sysfs), Some(false));
    let sysfs = Sysfs::new();
    status(&sysfs, 0, "pcm0c", 0, running());
    assert_eq!(playing(&sysfs), None);
}

#[test]
fn entries_that_are_not_numbered_are_ignored() {
    let sysfs = Sysfs::new();
    status(&sysfs, 0, "pcm0p", 0, "closed");
    sysfs.put("asound/cards", " 0 [x]: y");
    sysfs.put("asound/cardX/pcm0p/sub0/status", running());
    sysfs.put("asound/card/pcm0p/sub0/status", running());
    sysfs.put("asound/card0/pcmXp/sub0/status", running());
    sysfs.put("asound/card0/pcmp/sub0/status", running());
    sysfs.put("asound/card0/pcm0p/subX/status", running());
    sysfs.put("asound/card0/pcm0p/sub/status", running());
    sysfs.put("asound/card0/pcm0p/info", "x");
    sysfs.put("asound/card0/pcm0pp/sub0/status", running());
    sysfs.put("asound/card0/id", "x");
    assert_eq!(playing(&sysfs), Some(false));
}

fn module(sysfs: &Sysfs, prefix: &str, index: u32, brightness: u32, intensity: &str) {
    let base = format!("class/leds/{prefix}:ledmod_{index}");
    sysfs.put(&format!("{base}/brightness"), &brightness.to_string());
    sysfs.put(&format!("{base}/multi_intensity"), intensity);
}

fn fill(sysfs: &Sysfs, prefix: &str, brightness: u32, intensity: &str) {
    for i in 0..12 {
        module(sysfs, prefix, i, brightness, intensity);
    }
}

fn expected(brightness: u32, intensity: [u32; 3]) -> f64 {
    f64::from(brightness) * f64::from(intensity.iter().sum::<u32>()) / (255.0 * 255.0 * 3.0)
}

fn output(sysfs: &Sysfs) -> Option<f64> {
    load::ring_output(&sysfs.tree())
}

#[test]
fn a_dark_ring_has_no_output() {
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    assert_eq!(output(&sysfs), Some(0.0));
    fill(&sysfs, "lp5036", 255, "0 0 0");
    assert_eq!(output(&sysfs), Some(0.0));
    fill(&sysfs, "lp5036", 0, "255 255 255");
    assert_eq!(output(&sysfs), Some(0.0));
    let sysfs = Sysfs::new();
    sysfs.is31fl3246();
    assert_eq!(output(&sysfs), Some(0.0));
}

#[test]
fn a_full_white_ring_is_one_on_both_chips() {
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    fill(&sysfs, "lp5036", 255, "255 255 255");
    assert!((output(&sysfs).unwrap() - 1.0).abs() < 1e-9);
    let sysfs = Sysfs::new();
    sysfs.is31fl3246();
    fill(&sysfs, "is31fl3246", 255, "255 255 255");
    assert!((output(&sysfs).unwrap() - 1.0).abs() < 1e-9);
}

#[test]
fn partial_output_is_the_share_of_full_scale() {
    for (prefix, setup) in [
        ("lp5036", Sysfs::lp5036 as fn(&Sysfs)),
        ("is31fl3246", Sysfs::is31fl3246),
    ] {
        let sysfs = Sysfs::new();
        setup(&sysfs);
        fill(&sysfs, prefix, 255, "0 0 0");
        fill(&sysfs, prefix, 128, "255 255 255");
        let got = output(&sysfs).unwrap();
        assert!((got - 128.0 / 255.0).abs() < 1e-9, "{got}");
        fill(&sysfs, prefix, 255, "255 255 255");
        fill(&sysfs, prefix, 0, "0 0 0");
        module(&sysfs, prefix, 4, 255, "255 255 255");
        let got = output(&sysfs).unwrap();
        assert!((got - 1.0 / 12.0).abs() < 1e-9, "{got}");
        module(&sysfs, prefix, 4, 200, "100 50 25");
        module(&sysfs, prefix, 11, 17, "0 255 3");
        let want = (expected(200, [100, 50, 25]) + expected(17, [0, 255, 3])) / 12.0;
        let got = output(&sysfs).unwrap();
        assert!((got - want).abs() < 1e-9, "{got} {want}");
    }
}

#[test]
fn an_unreadable_ring_has_no_output() {
    let sysfs = Sysfs::new();
    assert_eq!(output(&sysfs), None);
    sysfs.lp5036();
    sysfs.remove("class/leds/lp5036:ledmod_7");
    assert_eq!(output(&sysfs), None);
    let sysfs = Sysfs::new();
    sysfs.is31fl3246();
    sysfs.remove("class/leds/is31fl3246:ledmod_0");
    assert_eq!(output(&sysfs), None);
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    sysfs.put("class/leds/lp5036:ledmod_3/multi_intensity", "300 0 0");
    assert_eq!(output(&sysfs), None);
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    sysfs.put("class/leds/lp5036:ledmod_3/brightness", "256");
    assert_eq!(output(&sysfs), None);
}

struct Clock(Instant);

impl Clock {
    fn at(&self, seconds: f64) -> Instant {
        self.0 + Duration::from_secs_f64(seconds)
    }
}

fn clock() -> Clock {
    Clock(Instant::now())
}

fn primed(clock: &Clock) -> History {
    let mut history = History::default();
    history.look(clock.at(0.0), Some(false), Some(0.0));
    assert_eq!(history.take(), None);
    history
}

#[test]
fn the_first_take_is_unknown_even_when_quiet() {
    let clock = clock();
    let mut history = History::default();
    history.look(clock.at(0.0), Some(false), Some(0.0));
    history.look(clock.at(10.0), Some(false), Some(0.0));
    history.look(clock.at(20.0), Some(false), Some(0.0));
    assert_eq!(history.take(), None);
    history.look(clock.at(30.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
}

#[test]
fn quiet_looks_ten_seconds_apart_are_quiet() {
    let clock = clock();
    let mut history = primed(&clock);
    for window in 0..5 {
        for k in 1..=6 {
            let t = f64::from(window * 6 + k) * 10.0;
            history.look(clock.at(t), Some(false), Some(0.0));
        }
        assert_eq!(history.take(), Some(false), "{window}");
    }
}

#[test]
fn one_running_look_in_a_window_is_load_also_with_unknown_others() {
    let clock = clock();
    let mut history = primed(&clock);
    history.look(clock.at(10.0), Some(false), Some(0.0));
    history.look(clock.at(20.0), None, Some(0.0));
    history.look(clock.at(30.0), Some(true), Some(0.0));
    history.look(clock.at(40.0), None, None);
    history.look(clock.at(50.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(true));
    history.look(clock.at(60.0), Some(true), None);
    assert_eq!(history.take(), Some(true));
    history.look(clock.at(70.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
}

#[test]
fn unknown_wins_over_quiet() {
    let clock = clock();
    let mut history = primed(&clock);
    history.look(clock.at(10.0), Some(false), Some(0.0));
    history.look(clock.at(20.0), None, Some(0.0));
    history.look(clock.at(30.0), Some(false), Some(0.0));
    assert_eq!(history.take(), None);
    history.look(clock.at(40.0), Some(false), None);
    assert_eq!(history.take(), None);
    history.look(clock.at(50.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
}

#[test]
fn one_bright_look_alone_is_not_load_two_consecutive_are() {
    let clock = clock();
    let mut history = primed(&clock);
    history.look(clock.at(10.0), Some(false), Some(0.0));
    history.look(clock.at(20.0), Some(false), Some(0.5));
    history.look(clock.at(30.0), Some(false), Some(0.0));
    history.look(clock.at(40.0), Some(false), Some(1.0));
    history.look(clock.at(50.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
    history.look(clock.at(60.0), Some(false), Some(0.3));
    history.look(clock.at(70.0), Some(false), Some(0.3));
    history.look(clock.at(80.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(true));
}

#[test]
fn two_bright_looks_are_load_across_a_take() {
    let clock = clock();
    let mut history = primed(&clock);
    history.look(clock.at(10.0), Some(false), Some(0.8));
    assert_eq!(history.take(), Some(false));
    history.look(clock.at(20.0), Some(false), Some(0.8));
    assert_eq!(history.take(), Some(true));
    history.look(clock.at(30.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
}

#[test]
fn the_brightness_threshold_is_inclusive() {
    let clock = clock();
    assert_eq!(BRIGHT, 0.1);
    let mut history = primed(&clock);
    for k in 1..=10 {
        history.look(
            clock.at(f64::from(k) * 10.0),
            Some(false),
            Some(BRIGHT - 1e-9),
        );
    }
    assert_eq!(history.take(), Some(false));
    history.look(clock.at(110.0), Some(false), Some(BRIGHT));
    history.look(clock.at(120.0), Some(false), Some(BRIGHT));
    assert_eq!(history.take(), Some(true));
    let mut history = primed(&clock);
    history.look(clock.at(10.0), Some(false), Some(0.0999));
    history.look(clock.at(20.0), Some(false), Some(0.1));
    history.look(clock.at(30.0), Some(false), Some(0.0999));
    assert_eq!(history.take(), Some(false));
}

#[test]
fn a_bright_look_that_is_unknown_does_not_count_as_bright() {
    let clock = clock();
    let mut history = primed(&clock);
    history.look(clock.at(10.0), Some(false), Some(0.5));
    history.look(clock.at(20.0), Some(false), None);
    history.look(clock.at(30.0), Some(false), Some(0.5));
    assert_eq!(history.take(), None);
    history.look(clock.at(40.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
}

#[test]
fn a_gap_over_the_limit_is_unknown_once() {
    let clock = clock();
    assert_eq!(MAX_GAP, Duration::from_secs(30));
    let mut history = primed(&clock);
    history.look(clock.at(10.0), Some(false), Some(0.0));
    history.look(clock.at(40.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
    history.look(clock.at(40.1 + 30.0), Some(false), Some(0.0));
    assert_eq!(history.take(), None);
    history.look(clock.at(80.1), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
}

#[test]
fn a_gap_still_shows_playback_and_breaks_a_bright_pair() {
    let clock = clock();
    let mut history = primed(&clock);
    history.look(clock.at(10.0), Some(false), Some(0.9));
    history.look(clock.at(100.0), Some(false), Some(0.9));
    assert_eq!(history.take(), None);
    history.look(clock.at(110.0), Some(false), Some(0.9));
    assert_eq!(history.take(), Some(true));
    history.look(clock.at(200.0), Some(true), Some(0.0));
    assert_eq!(history.take(), Some(true));
}

#[test]
fn a_take_without_a_look_is_unknown() {
    let clock = clock();
    let mut history = History::default();
    assert_eq!(history.take(), None);
    assert_eq!(history.take(), None);
    history.look(clock.at(0.0), Some(false), Some(0.0));
    assert_eq!(history.take(), None);
    history.look(clock.at(10.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
    assert_eq!(history.take(), None);
    history.look(clock.at(20.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
}

#[test]
fn a_clock_that_goes_back_is_not_a_gap() {
    let clock = clock();
    let mut history = primed(&clock);
    history.look(clock.at(100.0), Some(false), Some(0.0));
    assert_eq!(history.take(), None);
    history.look(clock.at(90.0), Some(false), Some(0.0));
    assert_eq!(history.take(), Some(false));
}

struct Run {
    clock: Clock,
    history: History,
    estimator: Estimator,
    snapshot: Snapshot,
    looks: u32,
    sound: Option<bool>,
}

impl Run {
    fn new() -> Run {
        let calibration = Calibration::parse("offset = 5\nwarm_up = 0\nload_settle = 600").unwrap();
        Run {
            clock: clock(),
            history: History::default(),
            estimator: Estimator::new(calibration),
            snapshot: [(
                Sensor::Ntc0,
                Ok(opendot_peripherals::room::sensors::Reading {
                    device: "synthetic".into(),
                    millidegrees: 22_000,
                }),
            )]
            .into_iter()
            .collect(),
            looks: 0,
            sound: Some(false),
        }
    }

    fn estimate(&mut self) -> (Option<bool>, bool, &'static str) {
        for _ in 0..6 {
            let at = f64::from(self.looks) * 10.0;
            self.history.look(self.clock.at(at), self.sound, Some(0.0));
            self.looks += 1;
        }
        let loaded = self.history.take();
        let e = self
            .estimator
            .update(&Input {
                snapshot: &self.snapshot,
                elapsed: Duration::from_secs(60),
                uptime: Duration::from_secs(u64::from(self.looks) * 10),
                loaded,
            })
            .unwrap();
        (loaded, e.trustworthy(), e.state.name())
    }
}

#[test]
fn history_and_estimator_hold_off_for_the_settle_time() {
    let mut run = Run::new();
    let (loaded, trusted, state) = run.estimate();
    assert_eq!((loaded, trusted, state), (None, false, "load_unknown"));
    for n in 1..=9 {
        let (loaded, trusted, state) = run.estimate();
        assert_eq!(loaded, Some(false), "{n}");
        assert!(!trusted, "{n}");
        assert_eq!(state, "load_settling", "{n}");
    }
    let (loaded, trusted, state) = run.estimate();
    assert_eq!(loaded, Some(false));
    assert!(trusted);
    assert_eq!(state, "settled");
    for _ in 0..20 {
        assert!(run.estimate().1);
    }
    run.sound = Some(true);
    let (loaded, trusted, state) = run.estimate();
    assert_eq!(
        (loaded, trusted, state),
        (Some(true), false, "load_settling")
    );
    run.sound = Some(false);
    for n in 1..=9 {
        let (loaded, trusted, state) = run.estimate();
        assert_eq!(loaded, Some(false), "{n}");
        assert!(!trusted, "{n}");
        assert_eq!(state, "load_settling", "{n}");
    }
    let (_, trusted, state) = run.estimate();
    assert!(trusted);
    assert_eq!(state, "settled");
}

#[test]
fn a_single_look_with_playback_in_a_window_costs_the_settle_time() {
    let mut run = Run::new();
    for _ in 0..12 {
        run.estimate();
    }
    assert!(run.estimate().1);
    for k in 0..6 {
        let at = f64::from(run.looks) * 10.0;
        let sound = if k == 3 { Some(true) } else { Some(false) };
        run.history.look(run.clock.at(at), sound, Some(0.0));
        run.looks += 1;
    }
    let loaded = run.history.take();
    assert_eq!(loaded, Some(true));
    let e = run
        .estimator
        .update(&Input {
            snapshot: &run.snapshot,
            elapsed: Duration::from_secs(60),
            uptime: Duration::from_secs(u64::from(run.looks) * 10),
            loaded,
        })
        .unwrap();
    assert!(!e.trustworthy());
    let after: Vec<bool> = (0..10).map(|_| run.estimate().1).collect();
    assert_eq!(after[..9], [false; 9]);
    assert!(after[9]);
}

#[test]
fn an_unknown_look_in_a_window_blocks_trust() {
    let mut run = Run::new();
    for _ in 0..12 {
        run.estimate();
    }
    assert!(run.estimate().1);
    run.sound = None;
    let (loaded, trusted, state) = run.estimate();
    assert_eq!((loaded, trusted, state), (None, false, "load_unknown"));
    run.sound = Some(false);
    for _ in 0..9 {
        assert!(!run.estimate().1);
    }
    assert!(run.estimate().1);
}
