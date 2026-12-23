use opendot_ultrasound_presence::{
    Carrier, Config, Detector, Fault, Levels, Rate, Reading, Timing,
    simulation::{Room, Scene},
};
use std::time::Duration;

struct Trial<const C: usize> {
    rate: Rate,
    carrier: Carrier,
    detector: Detector<C>,
    room: Room<C>,
}

impl<const C: usize> Trial<C> {
    fn new(config: Config, seed: u64) -> Self {
        let mut carrier = Carrier::new(&config);
        carrier.start();
        Self {
            rate: config.rate(),
            carrier,
            detector: Detector::new(&config),
            room: Room::new(config.rate(), seed),
        }
    }

    fn play(&mut self, scene: Scene, seconds: f64) -> Vec<(Reading, [Levels; C])> {
        self.room.set(scene);
        let mut seen = Vec::new();
        let block = self.rate.hz() as usize / 100;
        let mut emitted = vec![0.0; block];
        let mut heard = vec![[0.0; C]; block];
        for _ in 0..(seconds * 100.0) as usize {
            self.carrier.render(&mut emitted);
            self.room.hear(&emitted, &mut heard);
            for frame in &heard {
                self.detector.push(frame).unwrap();
            }
            seen.push((self.detector.reading(), *self.detector.levels()));
        }
        seen
    }
}

fn config(rate: Rate, hz: u32, hold: u64, cooldown: u64) -> Config {
    let timing = Timing {
        hold: Duration::from_secs(hold),
        cooldown: Duration::from_secs(cooldown),
        ..Timing::default()
    };
    Config::new(rate, hz, -36.0, timing).unwrap()
}

fn summary<const C: usize>(name: &str, seen: &[(Reading, [Levels; C])]) -> bool {
    let top = seen.iter().map(|(_, l)| l[0].score).fold(0.0, f32::max);
    let low = seen
        .iter()
        .map(|(_, l)| l[0].score)
        .fold(f32::MAX, f32::min);
    let symmetry = seen.iter().map(|(_, l)| l[0].symmetry).fold(0.0, f32::max);
    let occupied = seen.iter().any(|(r, _)| *r == Reading::Occupied);
    println!("{name}: score {low:.2}..{top:.2} symmetry {symmetry:.2} occupied {occupied}");
    occupied
}

fn measured<const C: usize>(seen: &[(Reading, [Levels; C])]) -> f64 {
    let scored = seen
        .iter()
        .filter(|(_, levels)| levels.iter().filter(|level| level.score > 0.0).count() >= C.min(2));
    scored.count() as f64 / seen.len() as f64
}

fn moving<const C: usize>(seen: &[(Reading, [Levels; C])]) -> f32 {
    seen.iter()
        .flat_map(|(_, levels)| levels)
        .filter(|level| level.symmetry < 0.7)
        .fold(0.0, |top, level| top.max(level.score))
}

fn all(rate: Rate) -> Vec<u32> {
    let mut carriers = vec![18_000, 19_000, 20_000, 21_000, 22_000];
    if rate == Rate::Hz96000 {
        carriers.extend([25_000, 32_000, 40_000]);
    }
    carriers
}

#[test]
fn a_walking_person_is_found_at_every_carrier() {
    for rate in Rate::ALL {
        for hz in all(rate) {
            let mut trial = Trial::<3>::new(config(rate, hz, 5, 2), 11);
            let still = trial.play(Scene::Still, 9.0);
            assert_eq!(still.last().unwrap().0, Reading::Clear);
            assert!(!summary(&format!("{rate:?} {hz} still"), &still));
            let walk = trial.play(Scene::Walk, 3.0);
            assert!(summary(&format!("{rate:?} {hz} walk"), &walk));
        }
    }
}

#[test]
fn slow_and_fast_walkers_are_found() {
    for speed in [0.3, 0.5, 1.0, 1.5, 2.0] {
        let mut trial = Trial::<3>::new(config(Rate::Hz96000, 21_000, 5, 2), 5);
        trial.room.walker(0.001, speed);
        trial.play(Scene::Still, 6.0);
        let seen = trial.play(Scene::Walk, 4.0);
        assert!(summary(&format!("speed {speed}"), &seen));
    }
}

#[test]
fn an_unchanging_room_stays_clear() {
    for rate in Rate::ALL {
        for seed in [1, 77, 4_096] {
            let mut trial = Trial::<3>::new(config(rate, 21_000, 5, 2), seed);
            let seen = trial.play(Scene::Still, 40.0);
            assert!(!summary(&format!("{rate:?} still {seed}"), &seen));
            assert_eq!(seen.last().unwrap().0, Reading::Clear);
        }
    }
}

#[test]
fn speech_hiss_and_music_are_not_motion() {
    for rate in Rate::ALL {
        for (scene, least, most) in [
            (Scene::Speech, 0.95, 2.51),
            (Scene::Hiss, 0.5, 2.51),
            (Scene::Music, 0.95, 4.0),
        ] {
            for seed in [3, 5, 7] {
                let mut trial = Trial::<3>::new(config(rate, 21_000, 5, 2), seed);
                trial.play(Scene::Still, 6.0);
                let seen = trial.play(scene, 20.0);
                assert!(!summary(&format!("{rate:?} {scene:?} {seed}"), &seen));
                assert!(seen.iter().all(|(reading, _)| *reading == Reading::Clear));
                let top = moving(&seen);
                let share = measured(&seen);
                println!("{rate:?} {scene:?} {seed}: measured {share:.3} one-sided {top:.2}");
                assert!(share >= least, "{share}");
                assert!(top < most, "{top}");
            }
        }
    }
}

#[test]
fn a_long_talk_does_not_hold_an_empty_room() {
    for rate in Rate::ALL {
        for scene in [Scene::Speech, Scene::Hiss] {
            let mut trial = Trial::<3>::new(config(rate, 21_000, 5, 2), 3);
            trial.play(Scene::Still, 6.0);
            assert!(summary("walk", &trial.play(Scene::Walk, 3.0)));
            let seen = trial.play(scene, 60.0);
            let end = seen.iter().position(|(r, _)| *r != Reading::Occupied);
            println!("{rate:?} {scene:?}: clear after {end:?}");
            assert!((400..1_500).contains(&end.unwrap()), "{end:?}");
            let rest = &seen[end.unwrap()..];
            assert!(rest.iter().all(|(r, _)| *r == Reading::Clear));
        }
    }
}

#[test]
fn the_room_is_learned_through_speech_and_hiss() {
    for rate in Rate::ALL {
        for scene in [Scene::Speech, Scene::Hiss] {
            let mut trial = Trial::<3>::new(config(rate, 21_000, 5, 2), 3);
            let seen = trial.play(scene, 15.0);
            let learned = seen.iter().position(|(r, _)| *r == Reading::Clear);
            println!("{rate:?} {scene:?}: learned after {learned:?}");
            assert!(learned.unwrap() < 1_200, "{learned:?}");
            assert!(summary("walk", &trial.play(Scene::Walk, 3.0)));
        }
    }
}

#[test]
fn noise_that_hides_the_tone_is_neither_empty_nor_occupied() {
    for rate in Rate::ALL {
        let mut trial = Trial::<3>::new(config(rate, 21_000, 5, 2), 3);
        trial.play(Scene::Still, 6.0);
        let seen = trial.play(Scene::Shout, 20.0);
        assert!(!summary(&format!("{rate:?} shout"), &seen));
        println!("{rate:?} shout: measured {:.3}", measured(&seen));
        assert_eq!(seen.last().unwrap().0, Reading::Masked);
        let clear = seen.iter().filter(|(r, _)| *r == Reading::Clear).count();
        assert!((300..1_000).contains(&clear), "{clear}");
        let after = trial.play(Scene::Still, 12.0);
        assert_eq!(after.last().unwrap().0, Reading::Clear);
        assert!(after.iter().any(|(r, _)| *r == Reading::Learning));
    }
}

#[test]
fn noise_does_not_run_down_the_hold() {
    let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 2, 2), 3);
    trial.play(Scene::Still, 6.0);
    assert!(summary("walk", &trial.play(Scene::Walk, 3.0)));
    let seen = trial.play(Scene::Shout, 20.0);
    let end = seen.iter().position(|(r, _)| *r != Reading::Occupied);
    assert_eq!(seen[end.unwrap()].0, Reading::Masked);
    assert!(seen.iter().all(|(r, _)| *r != Reading::Clear));
}

#[test]
fn clipped_microphones_are_neither_empty_nor_occupied() {
    for first in [Scene::Still, Scene::Walk] {
        let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 2, 2), 3);
        trial.play(Scene::Still, 6.0);
        let before = trial.play(first, 3.0).last().unwrap().0;
        assert_eq!(before == Reading::Occupied, first == Scene::Walk);
        let (mut emitted, mut heard) = (vec![0.0; 480], vec![[0.0; 3]; 480]);
        for step in 0..1_000 {
            trial.carrier.render(&mut emitted);
            trial.room.hear(&emitted, &mut heard);
            heard[7][1] = 1.0;
            for frame in &heard {
                trial.detector.push(frame).unwrap();
            }
            let reading = trial.detector.reading();
            let wanted = [before, Reading::Masked];
            assert!(wanted.contains(&reading), "{step} {reading:?}");
        }
        assert_eq!(trial.detector.reading(), Reading::Masked);
        trial.play(Scene::Still, 12.0);
        assert_eq!(trial.detector.reading(), Reading::Clear);
    }
}

#[test]
fn a_silent_microphone_has_a_score_of_zero() {
    let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 5, 2), 3);
    let mut emitted = [0.0; 480];
    let mut heard = [[0.0; 3]; 480];
    for _ in 0..800 {
        trial.carrier.render(&mut emitted);
        trial.room.hear(&emitted, &mut heard);
        for frame in &mut heard {
            frame[2] = 0.0;
            trial.detector.push(frame).unwrap();
        }
    }
    assert_eq!(trial.detector.reading(), Reading::Clear);
    let levels = trial.detector.levels();
    assert_eq!(levels[2].score.to_bits(), 0);
    assert!(levels.iter().all(|level| level.score.is_finite()));
}

#[test]
fn a_walker_who_never_pauses_becomes_part_of_the_room() {
    let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 5, 2), 3);
    trial.play(Scene::Walk, 50.0);
    assert_eq!(trial.detector.reading(), Reading::Learning);
    trial.play(Scene::Walk, 20.0);
    assert_eq!(trial.detector.reading(), Reading::Clear);
}

#[test]
fn a_walker_is_not_learned_as_an_empty_room_within_the_limit() {
    for rate in Rate::ALL {
        for seed in [1, 3, 11] {
            let mut trial = Trial::<3>::new(config(rate, 21_000, 5, 2), seed);
            let seen = trial.play(Scene::Walk, 50.0);
            assert!(seen.iter().all(|(r, _)| *r == Reading::Learning));
            let quiet = trial.play(Scene::Still, 6.0);
            assert_eq!(quiet.last().unwrap().0, Reading::Clear);
            assert!(summary("walks again", &trial.play(Scene::Walk, 3.0)));
        }
    }
}

#[test]
fn music_through_the_speaker_is_strong_but_symmetric() {
    let mut trial = Trial::<3>::new(config(Rate::Hz96000, 21_000, 5, 2), 3);
    trial.play(Scene::Still, 6.0);
    let seen = trial.play(Scene::Music, 6.0);
    let strong = seen.iter().filter(|(_, levels)| {
        levels
            .iter()
            .all(|level| level.score > 6.31 && level.symmetry > 0.9)
    });
    assert!(strong.count() > 500);
}

#[test]
fn a_person_is_found_again_right_after_the_music() {
    let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 5, 2), 3);
    trial.play(Scene::Still, 6.0);
    assert!(!summary("music", &trial.play(Scene::Music, 60.0)));
    assert!(summary("after", &trial.play(Scene::Walk, 3.0)));
}

#[test]
fn a_fan_that_was_running_before_is_part_of_the_room() {
    for (rate, seed) in [
        (Rate::Hz96000, 9),
        (Rate::Hz48000, 1),
        (Rate::Hz48000, 5),
        (Rate::Hz48000, 3),
    ] {
        let mut trial = Trial::<3>::new(config(rate, 21_000, 5, 2), seed);
        let seen = trial.play(Scene::Fan, 90.0);
        assert!(!summary("fan", &seen));
        let learned = seen.iter().position(|(r, _)| *r == Reading::Clear);
        assert!((5_500..7_000).contains(&learned.unwrap()), "{learned:?}");
        assert_eq!(seen.last().unwrap().0, Reading::Clear);
    }
}

#[test]
fn a_fan_that_is_switched_on_is_absorbed() {
    let mut trial = Trial::<1>::new(config(Rate::Hz48000, 21_000, 5, 2), 9);
    trial.play(Scene::Still, 6.0);
    assert!(summary("fan on", &trial.play(Scene::Fan, 5.0)));
    let seen = trial.play(Scene::Fan, 900.0);
    assert_eq!(seen.last().unwrap().0, Reading::Clear);
}

#[test]
fn occupancy_holds_and_then_clears_and_waits_for_the_cooldown() {
    let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 4, 3), 2);
    trial.play(Scene::Still, 6.0);
    trial.play(Scene::Walk, 3.0);
    let after = trial.play(Scene::Still, 8.0);
    let held = after
        .iter()
        .take_while(|(r, _)| *r == Reading::Occupied)
        .count();
    assert!((400..=520).contains(&held), "{held}");
    assert_eq!(after.last().unwrap().0, Reading::Clear);

    let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 1, 5), 2);
    trial.play(Scene::Still, 6.0);
    trial.play(Scene::Walk, 3.0);
    let quiet = trial.play(Scene::Still, 2.5);
    assert_eq!(quiet.last().unwrap().0, Reading::Clear);
    let again = trial.play(Scene::Walk, 8.0);
    let blocked = again
        .iter()
        .take_while(|(r, _)| *r == Reading::Clear)
        .count();
    assert!((250..=600).contains(&blocked), "{blocked}");
    assert_eq!(again.last().unwrap().0, Reading::Occupied);
}

#[test]
fn a_missing_echo_is_not_an_empty_room() {
    let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 5, 2), 2);
    let seen = trial.play(Scene::Deaf, 5.0);
    assert_eq!(seen.last().unwrap().0, Reading::NoEcho);
    assert!(
        seen.iter()
            .all(|(r, _)| matches!(r, Reading::Learning | Reading::NoEcho))
    );
    trial.play(Scene::Still, 6.0);
    assert_eq!(trial.detector.reading(), Reading::Clear);
}

#[test]
fn one_moving_microphone_is_not_enough() {
    let config = config(Rate::Hz48000, 21_000, 5, 2);
    let mut trial = Trial::<3>::new(config, 2);
    let mut other = Trial::<3>::new(config, 8);
    trial.play(Scene::Still, 6.0);
    other.play(Scene::Still, 6.0);
    other.room.set(Scene::Walk);
    let (mut a, mut b) = (vec![0.0; 480], vec![0.0; 480]);
    let (mut x, mut y) = (vec![[0.0; 3]; 480], vec![[0.0; 3]; 480]);
    let mut top = 0.0f32;
    for _ in 0..400 {
        trial.carrier.render(&mut a);
        other.carrier.render(&mut b);
        trial.room.hear(&a, &mut x);
        other.room.hear(&b, &mut y);
        for (near, moving) in x.iter().zip(&y) {
            let frame = [moving[0], near[1], near[2]];
            assert_eq!(trial.detector.push(&frame), Ok(Reading::Clear));
        }
        top = top.max(trial.detector.levels()[0].score);
    }
    assert!(top > 6.31);
}

#[test]
fn bad_samples_and_a_frozen_input_are_faults() {
    let config = Config::standard(Rate::Hz48000);
    for bad in [f32::NAN, f32::INFINITY, -f32::INFINITY] {
        let mut detector = Detector::<3>::new(&config);
        assert_eq!(detector.push(&[0.0, bad, 0.0]), Err(Fault::Sample));
        assert_eq!(detector.push(&[0.1, 0.0, 0.0]), Ok(Reading::Learning));
    }
    for level in [0.0, 0.25] {
        let mut detector = Detector::<3>::new(&config);
        let bad = (0..4_802).position(|_| detector.push(&[level; 3]).is_err());
        assert!((4_799..=4_801).contains(&bad.unwrap()), "{bad:?}");
    }
}

#[test]
fn extreme_but_finite_input_never_makes_a_bad_level() {
    let config = Config::standard(Rate::Hz48000);
    let mut detector = Detector::<2>::new(&config);
    let values = [
        f32::MAX,
        f32::MIN,
        1.0e-40,
        -1.0e-45,
        0.0,
        1.0,
        -1.0,
        3.0e-20,
    ];
    let mut seed = 99u64;
    for _ in 0..48_000 * 8 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let pick = |shift: u32| values[(seed >> shift) as usize % values.len()];
        assert_ne!(detector.push(&[pick(3), pick(23)]), Ok(Reading::Occupied));
        for level in detector.levels() {
            assert!(level.score.is_finite() && level.carrier.is_finite());
            assert!((0.0..=1.01).contains(&level.symmetry));
        }
    }
}

#[test]
fn extreme_values_on_top_of_a_carrier_are_measured_without_a_bad_level() {
    for (size, least) in [
        (1.0e-45, 0.95),
        (1.0e-39, 0.95),
        (3.0e-20, 0.95),
        (1.0e-3, 0.95),
        (0.1, 0.0),
        (0.9, 0.0),
    ] {
        let mut trial = Trial::<3>::new(config(Rate::Hz48000, 21_000, 5, 2), 4);
        trial.play(Scene::Still, 6.0);
        let (mut emitted, mut heard) = (vec![0.0; 480], vec![[0.0; 3]; 480]);
        let mut seen = Vec::new();
        for step in 0..600 {
            trial.carrier.render(&mut emitted);
            trial.room.hear(&emitted, &mut heard);
            for (index, frame) in heard.iter_mut().enumerate() {
                let sign = if (index / 7 + step) % 2 == 0 {
                    size
                } else {
                    -size
                };
                *frame = if index % 48 == 0 {
                    [sign; 3]
                } else {
                    frame.map(|sample| sample + sign)
                };
                trial.detector.push(frame).unwrap();
            }
            for level in trial.detector.levels() {
                assert!(level.score.is_finite() && level.carrier.is_finite());
                assert!((0.0..=1.01).contains(&level.symmetry));
            }
            assert_ne!(trial.detector.reading(), Reading::Occupied, "{size}");
            seen.push((trial.detector.reading(), *trial.detector.levels()));
        }
        let share = measured(&seen);
        println!("{size:e}: measured {share:.3}");
        if share < 0.5 {
            let end = seen.last().unwrap().0;
            assert!(
                matches!(end, Reading::Masked | Reading::NoEcho),
                "{size:e} {end:?}"
            );
        }
        assert!(share >= least, "{size:e}: {share}");
    }
}
