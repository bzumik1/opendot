mod common;

use common::*;
use opendot_speaker_dsp::{
    Engine, Filter, Layout, Limit, MAX_BYTES, Profile, Rate, Refusal, Shape, Source, Step, Tuning,
    store,
};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
    time::Instant,
};

fn refusal(bytes: &[u8]) -> Option<Refusal> {
    Tuning::load(Ok(bytes.to_vec()), Rate::Hz96000)
        .outcome()
        .err()
}

#[test]
fn a_whole_profile_is_read() {
    let lines = "amplifier max98396\nsource device-local\nlimit low -12.5\nlimit average -18\nstep 40\nstep 100\npeak 250 -3 1.4\nlow-shelf 200 -2.25 0.7071\nhigh-shelf 8000 -1 0.5\n";
    let profile = Profile::parse(&seal(lines)).unwrap();
    assert_eq!(profile.source, Source::DeviceLocal);
    assert_eq!(profile.limits.decibels(Limit::Low), -12.5);
    assert_eq!(profile.limits.decibels(Limit::Average), -18.0);
    assert_eq!(profile.limits.decibels(Limit::Full), -3.0);
    let up_to: Vec<u8> = profile.steps.iter().map(|step| step.up_to).collect();
    assert_eq!(up_to, [40, 100]);
    let shapes: Vec<Shape> = profile.steps[1].filters.iter().map(|f| f.shape).collect();
    assert_eq!(shapes, [Shape::Peak, Shape::LowShelf, Shape::HighShelf]);
    assert_eq!(refusal(&seal(lines)), None);
}

#[test]
fn every_wrong_line_refuses_the_whole_profile() {
    let start = "amplifier max98396\nsource measured\n";
    let many = format!("step 100\n{}", "peak 500 -1 1\n".repeat(33));
    let steps: String = (1..=11).map(|n| format!("step {}\n", n * 9 + 1)).collect();
    let deep = format!("step 100\n{}", "peak 1000 -24 1\n".repeat(2));
    for (lines, expected) in [
        ("", Refusal::Steps),
        ("step 50\n", Refusal::Steps),
        ("step 50\nstep 50\nstep 100\n", Refusal::Steps),
        ("step 60\nstep 50\nstep 100\n", Refusal::Steps),
        ("step 0\nstep 100\n", Refusal::Range),
        ("step 101\n", Refusal::Range),
        ("step 99.5\nstep 100\n", Refusal::Syntax),
        ("step 100\n\n", Refusal::Syntax),
        ("step 100\nstep\n", Refusal::Syntax),
        ("step 100 \n", Refusal::Syntax),
        ("peak 500 -3 1\nstep 100\n", Refusal::Syntax),
        ("limit low -10\nlimit low -10\nstep 100\n", Refusal::Syntax),
        ("step 100\nlimit low -10\n", Refusal::Syntax),
        ("limit low -8.9\nstep 100\n", Refusal::Range),
        ("limit full -2.9\nstep 100\n", Refusal::Range),
        ("limit average -14.9\nstep 100\n", Refusal::Range),
        ("limit high -40.1\nstep 100\n", Refusal::Range),
        ("limit bass -20\nstep 100\n", Refusal::Syntax),
        ("high-pass 50\nstep 100\n", Refusal::Syntax),
        ("ceiling -6\nstep 100\n", Refusal::Syntax),
        ("step 100\npeak 500 3 1\n", Refusal::Range),
        ("step 100\npeak 500 0.01 1\n", Refusal::Range),
        ("step 100\npeak 500 -24.1 1\n", Refusal::Range),
        ("step 100\npeak 19.9 -3 1\n", Refusal::Range),
        ("step 100\npeak 20000.1 -3 1\n", Refusal::Range),
        ("step 100\npeak 500 -3 0\n", Refusal::Range),
        ("step 100\npeak 500 -3 0.09\n", Refusal::Range),
        ("step 100\npeak 500 -3 10.1\n", Refusal::Range),
        ("step 100\nlow-shelf 500 -3 0.8\n", Refusal::Range),
        ("step 100\nhigh-shelf 500 -3 0.8\n", Refusal::Range),
        ("step 100\npeak nan -3 1\n", Refusal::Syntax),
        ("step 100\npeak 500 NaN 1\n", Refusal::Syntax),
        ("step 100\npeak 500 -inf 1\n", Refusal::Syntax),
        ("step 100\npeak 5e2 -3 1\n", Refusal::Syntax),
        ("step 100\npeak +500 -3 1\n", Refusal::Syntax),
        ("step 100\npeak .5 -3 1\n", Refusal::Syntax),
        ("step 100\npeak 500. -3 1\n", Refusal::Syntax),
        ("step 100\npeak 0000000000500 -3 1\n", Refusal::Syntax),
        ("step 100\npeak 500 -3\n", Refusal::Syntax),
        ("step 100\npeak 500 -3 1 1\n", Refusal::Syntax),
        ("step 100\npeak  500 -3 1\n", Refusal::Syntax),
        ("step 100\npeak 20 -24 0.1\n", Refusal::Unstable),
        (&many, Refusal::Filters),
        (&steps, Refusal::Steps),
        (&deep, Refusal::Span),
    ] {
        assert_eq!(
            refusal(&seal(&format!("{start}{lines}"))),
            Some(expected),
            "{lines}"
        );
    }
}

#[test]
fn wrong_heads_and_seals_are_told_apart() {
    let good = sealed("step 100\n");
    let text = String::from_utf8(good.clone()).unwrap();
    for (bytes, expected) in [
        (Vec::new(), Refusal::Size),
        (vec![b' '; MAX_BYTES + 1], Refusal::Size),
        (vec![0; 64], Refusal::Text),
        (vec![0xff; 64], Refusal::Text),
        (text.replace('\n', "\r\n").into(), Refusal::Text),
        (b"{\"filters\": [{\"q\": NaN}]}\n".to_vec(), Refusal::Title),
        (b"[profile]\ngain = -3\n".to_vec(), Refusal::Title),
        (text.replacen(" 1\n", " 2\n", 1).into(), Refusal::Version),
        (text.replacen("100", "99", 1).into(), Refusal::Checksum),
        (text.trim_end().into(), Refusal::Checksum),
        (format!("{text}\n").into(), Refusal::Checksum),
        (format!("{text}{text}").into(), Refusal::Checksum),
        (text.to_uppercase().into(), Refusal::Title),
        (seal("source measured\nstep 100\n"), Refusal::Syntax),
        (
            seal("amplifier other\nsource measured\nstep 100\n"),
            Refusal::Amplifier,
        ),
        (
            seal("amplifier max98396\nsource vendor\nstep 100\n"),
            Refusal::Syntax,
        ),
    ] {
        assert_eq!(refusal(&bytes), Some(expected), "{bytes:?}");
    }
}

#[test]
fn every_truncation_and_every_flipped_bit_is_refused() {
    let good = sealed("limit low -12\nstep 100\npeak 250 -3 1.4\n");
    assert_eq!(refusal(&good), None);
    for length in 0..good.len() {
        assert!(Profile::parse(&good[..length]).is_err());
    }
    for at in 0..good.len() {
        for bit in 0..8 {
            let mut bad = good.clone();
            bad[at] ^= 1 << bit;
            assert!(Profile::parse(&bad).is_err(), "{at} {bit}");
        }
    }
}

#[test]
fn random_text_with_a_good_seal_never_panics_or_escapes_the_limits() {
    let words = [
        "step",
        "peak",
        "low-shelf",
        "high-shelf",
        "limit",
        "low",
        "low-mid",
        "high-mid",
        "high",
        "full",
        "average",
        "source",
        "amplifier",
        "100",
        "50",
        "1",
        "0",
        "-0",
        "-3",
        "-24",
        "-40",
        "20",
        "20000",
        "0.1",
        "10",
        "0.7071",
        "nan",
        "inf",
        "-inf",
        "1e309",
        "99999999999",
        "999999999999999",
        "-",
        ".",
        "",
        "{",
        "}",
        "=",
        "\"",
    ];
    let mut dice = Dice(0xfeed_5eed_0dd5_0001);
    let mut accepted = 0;
    for round in 0..60_000 {
        let mut lines = String::new();
        for _ in 0..dice.below(6) {
            let count = 1 + dice.below(5);
            let line: Vec<&str> = (0..count).map(|_| words[dice.below(words.len())]).collect();
            lines.push_str(&line.join(" "));
            lines.push('\n');
        }
        if round % 3 == 0 {
            lines.push_str("step 100\n");
        }
        if let Ok(profile) = Profile::parse(&sealed(&lines)) {
            accepted += 1;
            for limit in Limit::ALL {
                assert!((-40.0..=limit.highest()).contains(&profile.limits.decibels(limit)));
            }
            for filter in profile.steps.iter().flat_map(|step| &step.filters) {
                assert!((20.0..=20_000.0).contains(&filter.hz));
                assert!((-24.0..=0.0).contains(&filter.db));
                assert!((0.1..=10.0).contains(&filter.q));
            }
        }
    }
    assert!(accepted > 1_000, "{accepted}");
    for _ in 0..60_000 {
        let bytes: Vec<u8> = (0..dice.below(300)).map(|_| dice.next() as u8).collect();
        assert!(Profile::parse(&bytes).is_err());
    }
}

#[test]
fn accepted_profiles_never_boost_and_hold_under_noise() {
    let mut dice = Dice(0x600d_f00d_1234_5678);
    let mut accepted = 0;
    for _ in 0..200 {
        let bytes = random_profile(&mut dice, 6);
        for rate in Rate::ALL {
            let tuning = Tuning::load(Ok(bytes.clone()), rate);
            if tuning.outcome().is_err() {
                continue;
            }
            accepted += 1;
            for percent in [1, 30, 60, 100] {
                for _ in 0..200 {
                    let hz = dice.log_between(10.0, rate.hz() / 2.0);
                    assert!(tuning.decibels(percent, hz) <= 1e-6);
                }
            }
            let now = Instant::now();
            let mut engine = Engine::new(tuning, ceiling(-12));
            engine.set_temperature(Some(20.0), now);
            engine.begin(LOUD, now);
            let mut pcm: Vec<i16> = (0..9_600)
                .map(|_| {
                    if dice.below(2) == 0 {
                        i16::MIN
                    } else {
                        i16::MAX
                    }
                })
                .collect();
            engine.process(&mut pcm, Layout::Mono, now).unwrap();
            assert!(engine.ceiling().holds(&pcm));
        }
    }
    assert!(accepted > 150, "{accepted}");
}

#[test]
fn a_profile_that_only_cuts_is_not_turned_up() {
    let tuning = Tuning::load(
        Ok(sealed("step 100\nlow-shelf 20000 -12 0.1\n")),
        Rate::Hz48000,
    );
    assert!(tuning.outcome().is_ok());
    assert!(tuning.decibels(100, 1_000.0) < -8.0);
}

#[test]
fn a_profile_built_by_hand_meets_the_same_ranges() {
    let filter = |hz, db, q| Filter {
        shape: Shape::Peak,
        hz,
        db,
        q,
    };
    let compile = |steps: Vec<Step>| {
        let whole = Profile::parse(&sealed("step 100\n")).unwrap();
        let profile = Profile { steps, ..whole };
        Tuning::compile(&profile, Rate::Hz48000).err()
    };
    let step = |up_to, filters| Step { up_to, filters };
    assert_eq!(
        compile(vec![step(100, vec![filter(500.0, -3.0, 1.0)])]),
        None
    );
    for bad in [
        filter(500.0, 0.1, 1.0),
        filter(500.0, f64::NAN, 1.0),
        filter(f64::INFINITY, -3.0, 1.0),
        filter(500.0, -3.0, 0.0),
    ] {
        assert_eq!(compile(vec![step(100, vec![bad])]), Some(Refusal::Range));
    }
    let many = vec![filter(500.0, -0.1, 1.0); 33];
    assert_eq!(compile(vec![step(100, many)]), Some(Refusal::Filters));
    assert_eq!(compile(Vec::new()), Some(Refusal::Steps));
    let falling = vec![
        step(60, Vec::new()),
        step(50, Vec::new()),
        step(100, Vec::new()),
    ];
    assert_eq!(compile(falling), Some(Refusal::Steps));
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("speaker-{}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn owner(&self) -> u32 {
        fs::metadata(&self.0).unwrap().uid()
    }

    fn file(&self, name: &str, bytes: &[u8], mode: u32) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn only_a_private_regular_file_of_its_owner_is_read() {
    let folder = Folder::new("files");
    let owner = folder.owner();
    let good = folder.file("good", &sealed("step 100\n"), 0o600);
    assert_eq!(store::read(&good, owner), Ok(sealed("step 100\n")));
    assert_eq!(store::read(&good, owner + 1), Err(Refusal::Unprotected));
    for mode in [0o644, 0o660, 0o602, 0o700, 0o400, 0o4600] {
        let open = folder.file("open", b"x", mode);
        assert_eq!(
            store::read(&open, owner),
            Err(Refusal::Unprotected),
            "{mode:o}"
        );
        fs::remove_file(open).unwrap();
    }
    let link = folder.0.join("link");
    symlink(&good, &link).unwrap();
    assert_eq!(store::read(&link, owner), Err(Refusal::Unprotected));
    assert_eq!(store::read(&folder.0, owner), Err(Refusal::Unprotected));
    assert_eq!(
        store::read(&folder.0.join("none"), owner),
        Err(Refusal::Missing)
    );
    let empty = folder.file("empty", b"", 0o600);
    assert_eq!(store::read(&empty, owner), Err(Refusal::Size));
    let large = folder.file("large", &vec![b'x'; MAX_BYTES + 1], 0o600);
    assert_eq!(store::read(&large, owner), Err(Refusal::Size));
    let pipe = folder.0.join("pipe");
    let made = std::process::Command::new("mkfifo")
        .args(["-m", "600"])
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    assert_eq!(store::read(&pipe, owner), Err(Refusal::Unprotected));
}

#[test]
fn a_run_that_did_not_stop_cleanly_is_followed_by_a_flat_one() {
    let folder = Folder::new("marker");
    let owner = folder.owner();
    let profile = folder.file("profile", &sealed("step 100\n"), 0o600);
    let marker = folder.0.join("marker");
    let (first, held) = store::open(&profile, &marker, owner);
    assert!(first.is_ok() && marker.exists());
    drop(held);
    assert!(marker.exists());
    let (second, held) = store::open(&profile, &marker, owner);
    assert_eq!(second, Err(Refusal::Crashed));
    held.unwrap().stopped_cleanly().unwrap();
    let (third, held) = store::open(&profile, &marker, owner);
    assert!(third.is_ok());
    held.unwrap().stopped_cleanly().unwrap();
    assert!(!marker.exists());
    let (fourth, held) = store::open(&profile, &folder.0.join("no/marker"), owner);
    assert_eq!(fourth, Err(Refusal::Unreadable));
    assert!(held.is_none());
}

#[test]
fn both_rates_give_the_same_verdict() {
    let mut dice = Dice(0x1234_5678_9abc_def1);
    let mut refused = 0;
    for _ in 0..400 {
        let mut lines = String::from("step 100\n");
        for _ in 0..3 {
            let hz = dice.log_between(5_000.0, 20_000.0).min(20_000.0);
            let db = dice.between(-24.0, -4.0);
            let q = dice.log_between(0.3, 5.0);
            lines.push_str(&format!("peak {hz:.1} {db:.1} {q:.3}\n"));
        }
        let verdict = |rate| Tuning::load(Ok(sealed(&lines)), rate).outcome();
        assert_eq!(verdict(Rate::Hz48000), verdict(Rate::Hz96000), "{lines}");
        refused += u32::from(verdict(Rate::Hz48000).is_err());
    }
    assert!((20..380).contains(&refused), "{refused}");
}
