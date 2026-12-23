use opendot_ultrasound_presence::{
    ANSWER_LIMIT, Block, CAPTURE_LIMIT, Capture, Conditions, Config, MASKED_LIMIT, Mute,
    NO_ECHO_RETRY, RESTART_DELAY, Rate, Session, Speaker, Status, UPDATE_LIMIT, Variant, check,
    simulation::{Room, Scene},
};
use std::{collections::VecDeque, time::Duration};

const GOOD: Conditions = Conditions {
    opt_in: true,
    playback_enabled: true,
    playback_disabled: false,
    variant: Variant::Known,
    mute: Mute::Unmuted,
    capture: Capture::Healthy,
    speaker: Speaker::Idle,
    safe_mode: true,
};
const BLOCK: usize = 480;

struct Bench {
    session: Session<3>,
    room: Room<3>,
    conditions: Conditions,
    heard: Vec<[f32; 3]>,
    now: Duration,
}

impl Bench {
    fn new() -> Self {
        Self {
            session: Session::new(&Config::standard(Rate::Hz48000)),
            room: Room::new(Rate::Hz48000, 21),
            conditions: GOOD,
            heard: vec![[0.0; 3]; BLOCK],
            now: Duration::ZERO,
        }
    }

    fn step(&mut self) -> f32 {
        self.session.update(self.now, &self.conditions);
        let mut out = [0.0; BLOCK];
        self.session.render(self.now, &mut out);
        self.room.hear(&out, &mut self.heard);
        self.now += Duration::from_millis(10);
        self.session.capture(self.now, &self.heard);
        out.iter().fold(0.0, |peak, sample| peak.max(sample.abs()))
    }

    fn run(&mut self, seconds: f64) -> f32 {
        (0..(seconds * 100.0) as usize).fold(0.0, |peak, _| peak.max(self.step()))
    }

    fn ready() -> Self {
        let mut bench = Self::new();
        bench.run(8.0);
        assert_eq!(bench.session.status(), Status::Clear);
        bench
    }
}

fn changes() -> Vec<(Conditions, Block)> {
    let with = |change: fn(&mut Conditions)| {
        let mut conditions = GOOD;
        change(&mut conditions);
        conditions
    };
    vec![
        (with(|c| c.opt_in = false), Block::OptedOut),
        (
            with(|c| c.playback_enabled = false),
            Block::PlaybackNotEnabled,
        ),
        (
            with(|c| c.playback_disabled = true),
            Block::PlaybackDisabled,
        ),
        (with(|c| c.variant = Variant::Unknown), Block::UnknownBoard),
        (with(|c| c.mute = Mute::Muted), Block::Muted),
        (with(|c| c.mute = Mute::Unknown), Block::MuteUnknown),
        (with(|c| c.capture = Capture::Fault), Block::CaptureFault),
        (with(|c| c.capture = Capture::Absent), Block::CaptureAbsent),
        (with(|c| c.speaker = Speaker::Fault), Block::SpeakerFault),
        (with(|c| c.safe_mode = false), Block::SafeModeOff),
        (with(|c| c.speaker = Speaker::Busy), Block::SpeakerBusy),
    ]
}

#[test]
fn only_one_combination_of_conditions_allows_a_sound() {
    assert_eq!(
        check(&Conditions::default()),
        Some(Block::PlaybackNotEnabled)
    );
    let mut allowed = 0;
    for bits in 0..16 {
        for variant in [Variant::Known, Variant::Unknown] {
            for mute in [Mute::Unmuted, Mute::Muted, Mute::Unknown] {
                for capture in [Capture::Healthy, Capture::Fault, Capture::Absent] {
                    for speaker in [Speaker::Idle, Speaker::Busy, Speaker::Fault] {
                        let conditions = Conditions {
                            opt_in: bits & 1 != 0,
                            playback_enabled: bits & 2 != 0,
                            playback_disabled: bits & 4 != 0,
                            variant,
                            mute,
                            capture,
                            speaker,
                            safe_mode: bits & 8 != 0,
                        };
                        let block = check(&conditions);
                        assert_eq!(block.is_none(), conditions == GOOD);
                        allowed += usize::from(block.is_none());
                        let harmless = [Conditions {
                            speaker,
                            opt_in: conditions.opt_in,
                            ..GOOD
                        }];
                        if block.is_some_and(Block::gentle) {
                            assert_eq!(harmless, [conditions]);
                        }
                    }
                }
            }
        }
    }
    assert_eq!(allowed, 1);
}

#[test]
fn nothing_sounds_before_every_condition_is_known() {
    let mut session = Session::<3>::new(&Config::standard(Rate::Hz48000));
    let mut out = [1.0; 9_600];
    session.render(Duration::ZERO, &mut out);
    assert!(out.iter().all(|sample| *sample == 0.0));
    assert_eq!(session.status(), Status::Blocked(Block::Stale));

    for (conditions, block) in changes() {
        let mut bench = Bench::new();
        bench.conditions = conditions;
        assert_eq!(bench.run(5.0), 0.0, "{block:?}");
        assert_eq!(bench.session.status(), Status::Blocked(block));
        assert_eq!(bench.session.status().occupancy(), None);
    }
}

#[test]
fn a_block_silences_the_carrier_and_forgets_the_occupancy() {
    for (conditions, block) in changes() {
        let mut bench = Bench::ready();
        bench.room.set(Scene::Walk);
        bench.run(3.0);
        assert_eq!(bench.session.status().occupancy(), Some(true));
        bench.room.set(Scene::Still);
        bench.conditions = conditions;
        bench.session.update(bench.now, &conditions);
        assert_eq!(bench.session.status(), Status::Blocked(block));
        assert_eq!(bench.session.status().occupancy(), None);
        assert_eq!(bench.session.silent(), !block.gentle(), "{block:?}");
        if block.gentle() {
            bench.run(0.21);
        }
        assert!(bench.session.silent());
        assert_eq!(bench.run(3.0), 0.0, "{block:?}");

        bench.conditions = GOOD;
        assert_eq!(bench.run(RESTART_DELAY.as_secs_f64() - 0.02), 0.0);
        assert!(bench.run(0.5) > 0.0);
        assert_eq!(bench.session.status(), Status::Learning);
        bench.run(6.0);
        assert_eq!(bench.session.status(), Status::Clear);
    }
}

#[test]
fn a_mute_during_a_gentle_stop_cuts_it() {
    let mut bench = Bench::ready();
    bench.conditions.speaker = Speaker::Busy;
    assert!(bench.step() > 0.0);
    assert!(!bench.session.silent());
    bench.conditions.mute = Mute::Muted;
    assert_eq!(bench.step(), 0.0);
}

#[test]
fn a_bad_or_frozen_or_missing_capture_cuts_the_carrier() {
    for bad in [f32::NAN, f32::INFINITY] {
        let mut bench = Bench::ready();
        bench.session.capture(bench.now, &[[0.0, 0.0, bad]]);
        assert_eq!(bench.session.status(), Status::Blocked(Block::CaptureFault));
        assert!(bench.session.silent());
    }

    let mut bench = Bench::ready();
    bench.session.capture(bench.now, &vec![[0.0; 3]; 4_802]);
    assert_eq!(bench.session.status(), Status::Blocked(Block::CaptureFault));
    assert!(bench.session.silent());

    let mut bench = Bench::ready();
    let mut out = [0.0; 1];
    let limit = Rate::Hz48000.frames(CAPTURE_LIMIT);
    let mut sounded = 0;
    for frame in 0..2 * limit {
        bench.session.update(bench.now, &GOOD);
        bench.session.render(bench.now, &mut out);
        if out[0] != 0.0 {
            sounded = frame;
        }
    }
    assert!(sounded <= limit, "{sounded}");
    assert_eq!(bench.session.status(), Status::Blocked(Block::CaptureFault));
}

#[test]
fn stopped_safety_checks_cut_the_carrier_inside_one_buffer() {
    let mut bench = Bench::ready();
    let mut out = vec![0.0; 48_000];
    bench.session.render(bench.now, &mut out);
    let limit = Rate::Hz48000.frames(UPDATE_LIMIT) as usize;
    let last = out.iter().rposition(|sample| *sample != 0.0).unwrap();
    assert!(last < limit && last > limit / 2, "{last}");
    assert_eq!(bench.session.status(), Status::Blocked(Block::Stale));
}

#[test]
fn time_that_passes_without_a_render_counts_too() {
    let mut out = [0.0; BLOCK];
    let mut bench = Bench::ready();
    bench.session.render(bench.now + UPDATE_LIMIT, &mut out);
    assert_eq!(out, [0.0; BLOCK]);
    assert_eq!(bench.session.status(), Status::Blocked(Block::Stale));

    let mut bench = Bench::ready();
    let late = bench.now + CAPTURE_LIMIT;
    bench.session.update(late, &GOOD);
    bench.session.render(late, &mut out);
    assert_eq!(out, [0.0; BLOCK]);
    assert_eq!(bench.session.status(), Status::Blocked(Block::CaptureFault));

    let mut bench = Bench::ready();
    bench.session.update(bench.now, &GOOD);
    let soon = bench.now + UPDATE_LIMIT - Duration::from_millis(1);
    bench.session.render(soon, &mut out);
    let last = out.iter().rposition(|sample| *sample != 0.0).unwrap();
    assert!((40..=48).contains(&last), "{last}");
    bench.session.render(Duration::ZERO, &mut out);
    assert_eq!(out, [0.0; BLOCK]);
    assert_eq!(bench.session.status(), Status::Blocked(Block::Stale));
}

#[test]
fn noise_over_the_tone_is_unknown_and_the_tone_goes_on_for_a_while() {
    let mut bench = Bench::ready();
    bench.room.set(Scene::Shout);
    bench.run(15.0);
    assert_eq!(bench.session.status(), Status::Masked);
    assert_eq!(bench.session.status().occupancy(), None);
    assert!(!bench.session.silent());
    bench.room.set(Scene::Still);
    bench.run(12.0);
    assert_eq!(bench.session.status(), Status::Clear);
}

#[test]
fn a_tone_that_measures_nothing_rests_and_tries_again() {
    for (first, then) in [
        (Scene::Still, Scene::Shout),
        (Scene::Still, Scene::Faint),
        (Scene::Faint, Scene::Faint),
    ] {
        let mut bench = Bench::new();
        bench.room.set(first);
        bench.run(8.0);
        bench.room.set(then);
        bench.run(9.0 + MASKED_LIMIT.as_secs_f64());
        assert_eq!(bench.session.status(), Status::Masked, "{then:?}");
        assert!(bench.session.silent());
        assert_eq!(bench.run(NO_ECHO_RETRY.as_secs_f64() - 10.0), 0.0);
        assert_eq!(bench.session.status(), Status::Masked);
        assert!(bench.run(12.0) > 0.0);
        bench.room.set(Scene::Still);
        bench.run(12.0);
        assert_eq!(bench.session.status(), Status::Clear);
    }
}

#[test]
fn noise_that_comes_and_goes_cannot_keep_a_useless_tone_on() {
    let mut bench = Bench::ready();
    let mut sounding = 0;
    for step in 0..30_000 {
        let quiet = step % 800 >= 600;
        bench
            .room
            .set(if quiet { Scene::Still } else { Scene::Shout });
        sounding += usize::from(bench.step() > 0.0);
        if step > 1_000 {
            assert_eq!(bench.session.status().occupancy(), None);
        }
    }
    println!("sounding {sounding} of 30000");
    assert!(sounding < 18_000, "{sounding}");
}

#[test]
fn a_capture_that_only_trickles_is_a_fault() {
    for (scene, share) in [(Scene::Still, 24), (Scene::Walk, 24), (Scene::Still, 480)] {
        let mut bench = Bench::ready();
        bench.room.set(scene);
        let mut out = [0.0; BLOCK];
        let mut last = 0;
        for step in 0..3_000 {
            bench.session.update(bench.now, &GOOD);
            bench.session.render(bench.now, &mut out);
            bench.room.hear(&out, &mut bench.heard);
            bench.now += Duration::from_millis(10);
            if step % 24 == 0 {
                bench
                    .session
                    .capture(bench.now, &bench.heard[..BLOCK * 24 / share]);
            }
            if out.iter().any(|sample| *sample != 0.0) {
                last = step;
            }
            if step >= 200 {
                let status = bench.session.status();
                assert_eq!(status, Status::Blocked(Block::CaptureFault));
            }
        }
        assert!(last < 200, "{last}");
        bench.room.set(Scene::Still);
        bench.run(10.0);
        assert_eq!(bench.session.status(), Status::Clear);
    }
}

#[test]
fn no_tone_is_longer_than_the_limit_without_an_answer() {
    let mut bench = Bench::new();
    let (mut now, mut longest) = (0, 0);
    for step in 0..40_000 {
        bench.room.set(if step % 5_650 < 5_000 {
            Scene::Walk
        } else {
            Scene::Shout
        });
        now = if bench.step() > 0.0 { now + 1 } else { 0 };
        longest = longest.max(now);
        assert_eq!(bench.session.status().occupancy(), None);
    }
    println!("longest tone {longest}");
    let limit = ANSWER_LIMIT.as_secs() as usize * 100;
    assert!((limit..=limit + 25).contains(&longest));
}

#[test]
fn without_an_echo_the_carrier_rests_before_the_next_try() {
    let mut bench = Bench::new();
    bench.room.set(Scene::Deaf);
    bench.run(6.0);
    assert_eq!(bench.session.status(), Status::NoEcho);
    assert_eq!(bench.session.status().occupancy(), None);
    assert_eq!(bench.run(NO_ECHO_RETRY.as_secs_f64() - 10.0), 0.0);
    bench.room.set(Scene::Still);
    bench.run(20.0);
    assert_eq!(bench.session.status(), Status::Clear);
}

#[test]
fn a_short_block_does_not_end_the_rest_of_a_useless_tone() {
    for (scene, every, most) in [
        (Scene::Deaf, 600, 4_800),
        (Scene::Faint, 2_000, 24_000),
        (Scene::Shout, 2_000, 24_000),
    ] {
        let mut bench = Bench::new();
        bench.room.set(scene);
        let mut sounding = 0;
        for step in 0..60_000 {
            bench.conditions.speaker = if step % every == every - 1 {
                Speaker::Busy
            } else {
                Speaker::Idle
            };
            sounding += usize::from(bench.step() > 0.0);
            assert_eq!(bench.session.status().occupancy(), None);
        }
        println!("{scene:?} {sounding} of 60000");
        assert!(sounding < most, "{scene:?} {sounding}");
    }
}

#[test]
fn a_short_block_during_the_rest_leaves_the_tone_off() {
    for scene in [Scene::Deaf, Scene::Shout] {
        let mut bench = Bench::new();
        bench.room.set(scene);
        bench.run(35.0);
        assert!(bench.session.silent());
        bench.conditions.speaker = Speaker::Busy;
        bench.step();
        bench.conditions.speaker = Speaker::Idle;
        assert_eq!(bench.run(10.0), 0.0, "{scene:?}");
    }
}

#[test]
fn a_random_history_never_sounds_while_blocked() {
    let mut seed = 0x5eed_u64;
    let mut next = |limit: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) % limit
    };
    let mut bench = Bench::ready();
    let all = changes();
    let mut sounded = false;
    for _ in 0..400 {
        let pick = next(24) as usize;
        let conditions = all.get(pick).map_or(GOOD, |(conditions, _)| *conditions);
        bench.conditions = conditions;
        let block = check(&conditions);
        let gentle = block.is_some_and(Block::gentle);
        for step in 0..next(60) {
            let peak = bench.step();
            assert!(peak <= 0.0159, "{peak}");
            if block.is_some() && (!gentle || step > 20) {
                assert_eq!(peak, 0.0);
            }
            if block.is_some() {
                assert_eq!(bench.session.status().occupancy(), None);
            }
            sounded |= peak > 0.0 && block.is_none();
        }
    }
    assert!(sounded);
}

#[test]
fn any_order_of_calls_keeps_the_rules() {
    let mut seed = 0xb10c_u64;
    let mut next = |limit: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) % limit
    };
    let all = changes();
    let frame = Duration::from_secs(1) / 48_000;
    let (mut sounded, mut stale, mut cut) = (0, 0, 0);
    let (mut restarts, mut occupied, mut unknown) = (0, 0, 0);
    let ramp = Rate::Hz48000.frames(Duration::from_millis(200)) as usize;
    let delay = Rate::Hz48000.frames(RESTART_DELAY) as usize;
    let mut out = vec![0.0f32; 30_000];
    for round in 0..36 {
        let calm = round % 3 == 0;
        let mut bench = Bench::ready();
        bench.room.set(Scene::Walk);
        let mut played = VecDeque::new();
        let mut allowed = Some(bench.now);
        let mut heard = bench.now;
        let mut healthy = true;
        let (mut fading, mut faded) = (false, 0);
        let (mut quiet, mut since_block) = (0, delay);
        for _ in 0..if calm { 3_000 } else { 150 } {
            match next(100) {
                0..45 => {
                    let conditions = match next(if calm { 9_000 } else { 300 }) {
                        pick if (pick as usize) < all.len() => all[pick as usize].0,
                        _ => GOOD,
                    };
                    let block = check(&conditions);
                    bench.session.update(bench.now, &conditions);
                    match block {
                        None => (allowed, faded) = (Some(bench.now), 0),
                        Some(block) if block.gentle() => {
                            allowed = allowed.map(|_| bench.now);
                            fading = true;
                        }
                        Some(_) => allowed = None,
                    }
                    fading &= block.is_some();
                }
                45..80 => {
                    let count = 1 + next(4_000) as usize;
                    let count = count.min(played.len().max(1));
                    let echo: Vec<f32> = (0..count)
                        .map(|_| played.pop_front().unwrap_or(0.0))
                        .collect();
                    let mut frames = vec![[0.0; 3]; count];
                    bench.room.hear(&echo, &mut frames);
                    healthy = next(if calm { 2_000 } else { 80 }) != 0;
                    if !healthy {
                        frames[next(count as u64) as usize][next(3) as usize] = f32::NAN;
                    }
                    bench.session.capture(bench.now, &frames);
                    heard = bench.now;
                }
                80..82 if !calm => bench.now += Duration::from_millis(next(400)),
                _ => {
                    let count = match next(10) {
                        0 if !calm => 20_000 + next(10_000),
                        _ => 1 + next(3_000),
                    } as usize;
                    let out = &mut out[..count];
                    bench.session.render(bench.now, out);
                    played.extend(out.iter());
                    assert!(out.iter().all(|sample| sample.abs() <= 0.0159));
                    for (index, sample) in out.iter().enumerate() {
                        if *sample == 0.0 {
                            quiet += 1;
                            continue;
                        }
                        if quiet > 480 {
                            assert!(since_block + index >= delay, "{since_block} {index}");
                            restarts += 1;
                        }
                        quiet = 0;
                    }
                    since_block += count;
                    let last = out.iter().rposition(|sample| *sample != 0.0);
                    if let Some(last) = last {
                        assert!(healthy);
                        let end = bench.now + frame * last as u32;
                        assert!(end < allowed.unwrap() + UPDATE_LIMIT);
                        assert!(end < heard + CAPTURE_LIMIT);
                        faded += if fading { last + 1 } else { 0 };
                        assert!(faded <= ramp, "{faded}");
                        sounded += 1;
                        cut += usize::from(last + 1 < count);
                    }
                    bench.now += frame * count as u32;
                    if allowed.is_none_or(|at| bench.now >= at + UPDATE_LIMIT + frame)
                        || bench.now >= heard + CAPTURE_LIMIT + frame
                    {
                        assert_eq!(bench.session.status().occupancy(), None);
                        unknown += 1;
                    }
                    stale += usize::from(bench.session.status() == Status::Blocked(Block::Stale));
                }
            }
            let status = bench.session.status();
            if allowed.is_none() || fading || !healthy {
                assert_eq!(status.occupancy(), None);
            }
            if matches!(status, Status::Blocked(_)) {
                since_block = 0;
            }
            occupied += usize::from(status == Status::Occupied);
        }
    }
    println!(
        "sounded {sounded} stale {stale} cut {cut} restarts {restarts} \
         occupied {occupied} unknown {unknown}"
    );
    assert!(sounded > 50 && stale > 50 && cut > 5);
    assert!(restarts > 5 && occupied > 500 && unknown > 50);
}

#[test]
fn every_state_has_its_own_text() {
    let mut texts: Vec<_> = Block::ALL.iter().map(|block| block.text()).collect();
    for status in [
        Status::Waiting,
        Status::Learning,
        Status::NoEcho,
        Status::Masked,
        Status::Clear,
    ] {
        texts.push(status.text());
    }
    let count = texts.len();
    texts.sort_unstable();
    texts.dedup();
    assert_eq!(texts.len(), count);
    assert!(UPDATE_LIMIT <= Duration::from_millis(250));
}
