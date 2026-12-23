mod common;

use common::{Swapping, Sysfs};
use opendot_peripherals::{
    Error, Result,
    files::{Files, Tree},
    room::{
        Calibration, Estimate, Estimator, Input, Sensor, Snapshot, State,
        calibration::Term,
        sensors::{self, Reading},
    },
};
use std::{
    cell::{Cell, RefCell},
    io,
    path::PathBuf,
    time::Duration,
};

fn reading(millidegrees: i32) -> Result<Reading> {
    Ok(Reading {
        device: "synthetic".into(),
        millidegrees,
    })
}

fn snapshot(values: [Option<i32>; 5]) -> Snapshot {
    Sensor::ALL
        .into_iter()
        .zip(values)
        .map(|(sensor, value)| {
            (
                sensor,
                value.map(reading).unwrap_or(Err(Error::Absent("sensor"))),
            )
        })
        .collect()
}

fn only(sensor: Sensor, millidegrees: i32) -> Snapshot {
    [(sensor, reading(millidegrees))].into_iter().collect()
}

fn all(millidegrees: [i32; 5]) -> Snapshot {
    snapshot(millidegrees.map(Some))
}

fn board(sysfs: &Sysfs, readings: [i32; 5]) {
    for (index, millidegrees) in readings.into_iter().enumerate() {
        sysfs.zone(
            index as u32 + 3,
            &format!("ap-ntc{index}-thermal"),
            &millidegrees.to_string(),
        );
    }
}

fn step(
    estimator: &mut Estimator,
    snapshot: &Snapshot,
    elapsed: f64,
    uptime: f64,
    loaded: Option<bool>,
) -> Result<Estimate> {
    estimator.update(&Input {
        snapshot,
        elapsed: Duration::from_secs_f64(elapsed),
        uptime: Duration::from_secs_f64(uptime),
        loaded,
    })
}

fn calibration(text: &str) -> Calibration {
    Calibration::parse(text).unwrap()
}

fn rejected(text: &str) -> String {
    match Calibration::parse(text) {
        Err(Error::Invalid(place, reason)) => format!("{place}: {reason}"),
        other => panic!("{text:?} gave {other:?}"),
    }
}

struct Recording {
    tree: Tree,
    reads: RefCell<Vec<String>>,
}

impl Files for Recording {
    fn read(&self, path: &str) -> io::Result<String> {
        self.reads.borrow_mut().push(path.to_string());
        self.tree.read(path)
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        self.tree.list(path)
    }

    fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        self.tree.resolve(path)
    }
}

#[test]
fn room_is_ntc0_minus_the_offset() {
    let mut estimator = Estimator::new(Calibration::default());
    let e = step(
        &mut estimator,
        &only(Sensor::Ntc0, 22_600),
        0.0,
        9000.0,
        Some(false),
    )
    .unwrap();
    assert!((e.room - 17.1).abs() < 1e-9);
    assert!((e.weighted - 22.6).abs() < 1e-9);
    assert!(!e.calibrated);
    assert!(!e.trustworthy());
    let mut estimator = Estimator::new(calibration("offset = 5.55"));
    let e = step(
        &mut estimator,
        &only(Sensor::Ntc0, 22_600),
        0.0,
        9000.0,
        Some(false),
    )
    .unwrap();
    assert!((e.room - 17.05).abs() < 1e-9);
    assert!(e.trustworthy());
}

#[test]
fn negative_and_extreme_cold_rooms_are_valid() {
    let mut estimator = Estimator::new(Calibration::default());
    let e = step(&mut estimator, &only(Sensor::Ntc0, -2_000), 0.0, 0.0, None).unwrap();
    assert!((e.room + 7.5).abs() < 1e-9);
    let e = step(&mut estimator, &only(Sensor::Ntc0, -5_500), 1.0, 0.0, None).unwrap();
    assert!((e.room + 11.0).abs() < 1e-9);
}

#[test]
fn a_room_outside_the_plausible_range_is_refused_and_state_dropped() {
    let mut estimator = Estimator::new(calibration("ntc0.time_constant = 100"));
    step(&mut estimator, &only(Sensor::Ntc0, 25_000), 0.0, 0.0, None).unwrap();
    let error = step(
        &mut estimator,
        &only(Sensor::Ntc0, 70_000),
        800.0,
        10.0,
        None,
    )
    .unwrap_err();
    assert!(matches!(error, Error::Invalid(..)));
    let e = step(
        &mut estimator,
        &only(Sensor::Ntc0, 30_000),
        10.0,
        20.0,
        None,
    )
    .unwrap();
    assert!((e.weighted - 30.0).abs() < 1e-9);
    let mut estimator = Estimator::new(calibration("offset = 30"));
    assert!(step(&mut estimator, &only(Sensor::Ntc0, -5_500), 0.0, 0.0, None).is_err());
    let mut estimator = Estimator::new(calibration("offset = -10"));
    assert!(step(&mut estimator, &only(Sensor::Ntc0, 50_000), 0.0, 0.0, None).is_ok());
    assert!(step(&mut estimator, &only(Sensor::Ntc0, 50_001), 1.0, 0.0, None).is_err());
}

#[test]
fn a_missing_term_sensor_is_named_and_one_without_a_term_is_ignored() {
    let mut estimator = Estimator::new(Calibration::default());
    let snap = snapshot([Some(22_000), None, None, None, None]);
    assert!(step(&mut estimator, &snap, 0.0, 0.0, None).is_ok());
    let mut estimator = Estimator::new(calibration("ntc0.weight = 0.5\nntc1.weight = 0.5"));
    let error = step(&mut estimator, &snap, 0.0, 0.0, None).unwrap_err();
    assert!(error.to_string().contains("ntc1"), "{error}");
    let error = step(&mut estimator, &snapshot([None; 5]), 1.0, 0.0, None).unwrap_err();
    assert!(error.to_string().contains("ntc0"), "{error}");
}

#[test]
fn a_sensor_named_by_the_calibration_but_not_asked_for_is_an_error() {
    let sysfs = Sysfs::new();
    board(&sysfs, [22_000, 23_000, 24_000, 25_000, 26_000]);
    let snap = Snapshot::take(&sysfs.tree(), [Sensor::Ntc0]);
    assert!(snap.get(Sensor::Ntc1).is_none());
    let mut estimator = Estimator::new(calibration("ntc0.weight = 0.5\nntc1.weight = 0.5"));
    let error = step(&mut estimator, &snap, 0.0, 0.0, None).unwrap_err();
    assert!(matches!(error, Error::Invalid(..)));
    assert!(error.to_string().contains("ntc1"), "{error}");
    let mut estimator = Estimator::new(Calibration::default());
    assert!(step(&mut estimator, &snap, 0.0, 0.0, None).is_ok());
    let empty: Snapshot = Snapshot::take(&sysfs.tree(), []);
    let mut estimator = Estimator::new(Calibration::default());
    let error = step(&mut estimator, &empty, 0.0, 0.0, None).unwrap_err();
    assert!(error.to_string().contains("ntc0"), "{error}");
}

#[test]
fn ntc2_never_influences_the_estimate() {
    let text = "ntc0.weight = 0.6\nntc3.weight = 0.4";
    let mut results = Vec::new();
    for ntc2 in [None, Some(-5_000), Some(24_570), Some(119_000)] {
        let mut estimator = Estimator::new(calibration(text));
        let snap = snapshot([Some(22_000), Some(1), ntc2, Some(23_000), Some(5)]);
        results.push(step(&mut estimator, &snap, 0.0, 0.0, None).unwrap().room);
    }
    assert!(results.windows(2).all(|w| w[0] == w[1]));
    let mut estimator = Estimator::new(Calibration::default());
    let a = step(&mut estimator, &all([22_000, 0, 0, 0, 0]), 0.0, 0.0, None).unwrap();
    let mut estimator = Estimator::new(Calibration::default());
    let b = step(
        &mut estimator,
        &all([22_000, 9, 99_999, 9, 9]),
        0.0,
        0.0,
        None,
    )
    .unwrap();
    assert_eq!(a.room, b.room);
}

#[test]
fn a_uniform_shift_moves_the_room_one_to_one() {
    for text in [
        "offset = 5.5",
        "ntc0.weight = 0.6\nntc3.weight = 0.3\nntc4.weight = 0.1\noffset = 4",
        "ntc0.weight = 1.5\nntc1.weight = -0.5\nntc1.time_constant = 1\nntc0.time_constant = 100\n",
    ] {
        for shift in [-3_000, 2_500, 7_000] {
            let mut a = Estimator::new(calibration(text));
            let mut b = Estimator::new(calibration(text));
            let base = [22_000, 24_000, 0, 25_000, 26_000];
            let shifted = base.map(|v| v + shift);
            let one = step(&mut a, &all(base), 0.0, 0.0, None).unwrap();
            let two = step(&mut b, &all(shifted), 0.0, 0.0, None).unwrap();
            assert!(
                (two.room - one.room - f64::from(shift) / 1000.0).abs() < 1e-9,
                "{text} {shift}"
            );
        }
    }
}

#[test]
fn the_filter_matches_the_closed_form_with_uneven_steps() {
    let tau = 600.0;
    let mut estimator = Estimator::new(calibration("ntc0.time_constant = 600\noffset = 5"));
    step(&mut estimator, &only(Sensor::Ntc0, 20_000), 0.0, 0.0, None).unwrap();
    let mut t = 0.0;
    for dt in [10.0, 90.0, 300.0, 45.0, 600.0, 7.5] {
        t += dt;
        let e = step(&mut estimator, &only(Sensor::Ntc0, 30_000), dt, 0.0, None).unwrap();
        let expected = 30.0 - 10.0 * (-t / tau).exp();
        assert!((e.weighted - expected).abs() < 1e-9, "{t}");
        assert!((e.room - (expected - 5.0)).abs() < 1e-9);
    }
}

#[test]
fn two_terms_filter_independently() {
    let mut estimator = Estimator::new(calibration(
        "ntc0.weight = 0.5\nntc1.weight = 0.5\nntc0.time_constant = 100\nntc1.time_constant = 0\noffset = 0",
    ));
    step(
        &mut estimator,
        &all([20_000, 20_000, 0, 0, 0]),
        0.0,
        0.0,
        None,
    )
    .unwrap();
    let e = step(
        &mut estimator,
        &all([30_000, 30_000, 0, 0, 0]),
        100.0,
        0.0,
        None,
    )
    .unwrap();
    let expected = 0.5 * (30.0 - 10.0 * (-1.0f64).exp()) + 0.5 * 30.0;
    assert!((e.weighted - expected).abs() < 1e-9);
}

#[test]
fn smoothing_filters_the_room() {
    let mut estimator = Estimator::new(calibration("smoothing = 300\noffset = 5"));
    step(&mut estimator, &only(Sensor::Ntc0, 20_000), 0.0, 0.0, None).unwrap();
    let e = step(
        &mut estimator,
        &only(Sensor::Ntc0, 30_000),
        150.0,
        0.0,
        None,
    )
    .unwrap();
    assert!((e.room - (15.0 + 10.0 * (1.0 - (-0.5f64).exp()))).abs() < 1e-9);
    assert!((e.weighted - 30.0).abs() < 1e-9);
}

#[test]
fn a_gap_or_an_error_primes_afresh() {
    let text = "ntc0.time_constant = 600";
    let mut estimator = Estimator::new(calibration(text));
    step(&mut estimator, &only(Sensor::Ntc0, 20_000), 0.0, 0.0, None).unwrap();
    let e = step(
        &mut estimator,
        &only(Sensor::Ntc0, 30_000),
        900.0,
        0.0,
        None,
    )
    .unwrap();
    let expected = 30.0 - 10.0 * (-1.5f64).exp();
    assert!((e.weighted - expected).abs() < 1e-9);
    let e = step(
        &mut estimator,
        &only(Sensor::Ntc0, 10_000),
        900.1,
        0.0,
        None,
    )
    .unwrap();
    assert!((e.weighted - 10.0).abs() < 1e-9);
    assert!(step(&mut estimator, &snapshot([None; 5]), 10.0, 0.0, None).is_err());
    let e = step(&mut estimator, &only(Sensor::Ntc0, 40_000), 10.0, 0.0, None).unwrap();
    assert!((e.weighted - 40.0).abs() < 1e-9);
    let e = step(&mut estimator, &only(Sensor::Ntc0, 50_000), 60.0, 0.0, None).unwrap();
    assert!((e.weighted - (50.0 - 10.0 * (-0.1f64).exp())).abs() < 1e-9);
}

#[test]
fn the_first_elapsed_is_ignored() {
    let mut estimator = Estimator::new(calibration("ntc0.time_constant = 600"));
    let e = step(
        &mut estimator,
        &only(Sensor::Ntc0, 20_000),
        5000.0,
        0.0,
        None,
    )
    .unwrap();
    assert!((e.weighted - 20.0).abs() < 1e-9);
    let e = step(&mut estimator, &only(Sensor::Ntc0, 30_000), 1.0, 0.0, None).unwrap();
    assert!(e.weighted < 20.1);
}

#[test]
fn states_and_trustworthiness() {
    let snap = only(Sensor::Ntc0, 22_000);
    let configured = "offset = 5.5\nwarm_up = 1000\nload_settle = 500";

    let mut e = Estimator::new(calibration(configured));
    let r = step(&mut e, &snap, 0.0, 999.0, Some(false)).unwrap();
    assert_eq!(r.state, State::WarmingUp);
    assert!(!r.trustworthy());
    let r = step(&mut e, &snap, 1.0, 1000.0, Some(false)).unwrap();
    assert_eq!(r.state, State::Settled);
    assert!(r.trustworthy());
    assert_eq!(r.state.name(), "settled");

    let mut e = Estimator::new(calibration(configured));
    let r = step(&mut e, &snap, 0.0, 2000.0, Some(true)).unwrap();
    assert_eq!(r.state, State::LoadSettling);
    assert!(!r.trustworthy());
    let r = step(&mut e, &snap, 499.0, 2499.0, Some(false)).unwrap();
    assert_eq!(r.state, State::LoadSettling);
    let r = step(&mut e, &snap, 1.0, 2500.0, Some(false)).unwrap();
    assert_eq!(r.state, State::Settled);
    let r = step(&mut e, &snap, 10.0, 2510.0, Some(true)).unwrap();
    assert_eq!(r.state, State::LoadSettling);
    let r = step(&mut e, &snap, 10.0, 2520.0, None).unwrap();
    assert_eq!(r.state, State::LoadUnknown);
    let r = step(&mut e, &snap, 600.0, 3120.0, None).unwrap();
    assert_eq!(r.state, State::LoadUnknown);
    assert!(!r.trustworthy());
    assert_eq!(r.state.name(), "load_unknown");

    let mut e = Estimator::new(calibration(configured));
    let r = step(&mut e, &snap, 0.0, 2000.0, None).unwrap();
    assert_eq!(r.state, State::LoadUnknown);

    let mut e = Estimator::new(calibration(configured));
    let r = step(&mut e, &snap, 0.0, 10.0, Some(true)).unwrap();
    assert_eq!(r.state, State::WarmingUp);
    assert_eq!(r.state.name(), "warming_up");
    assert_eq!(State::LoadSettling.name(), "load_settling");
}

#[test]
fn load_is_tracked_through_errors_and_gaps() {
    let good = only(Sensor::Ntc0, 22_000);
    let bad = snapshot([None; 5]);
    let mut e = Estimator::new(calibration("offset = 5\nwarm_up = 0\nload_settle = 500"));
    step(&mut e, &good, 0.0, 5000.0, Some(true)).unwrap();
    assert!(step(&mut e, &bad, 400.0, 5400.0, Some(false)).is_err());
    let r = step(&mut e, &good, 99.0, 5499.0, Some(false)).unwrap();
    assert_eq!(r.state, State::LoadSettling);
    let r = step(&mut e, &good, 1.0, 5500.0, Some(false)).unwrap();
    assert_eq!(r.state, State::Settled);
}

#[test]
fn unknown_load_and_long_gaps_count_as_load() {
    let good = only(Sensor::Ntc0, 22_000);
    let text = "offset = 5\nwarm_up = 0\nload_settle = 500";

    let mut e = Estimator::new(calibration(text));
    step(&mut e, &good, 0.0, 5000.0, Some(true)).unwrap();
    for i in 1..=10 {
        let r = step(&mut e, &good, 100.0, 5000.0 + 100.0 * f64::from(i), None).unwrap();
        assert_eq!(r.state, State::LoadUnknown);
    }
    let r = step(&mut e, &good, 499.0, 6499.0, Some(false)).unwrap();
    assert_eq!(r.state, State::LoadSettling);
    assert!(!r.trustworthy());
    let r = step(&mut e, &good, 1.0, 6500.0, Some(false)).unwrap();
    assert!(r.trustworthy());

    let r = step(&mut e, &good, 901.0, 7401.0, Some(false)).unwrap();
    assert_eq!(r.state, State::LoadSettling);
    let r = step(&mut e, &good, 500.0, 7901.0, Some(false)).unwrap();
    assert_eq!(r.state, State::Settled);

    let mut e = Estimator::new(calibration(text));
    let r = step(&mut e, &good, 5000.0, 5000.0, Some(false)).unwrap();
    assert_eq!(r.state, State::Settled);
}

#[test]
fn empty_text_is_the_default() {
    assert_eq!(Calibration::parse("").unwrap(), Calibration::default());
    assert_eq!(
        Calibration::parse("\n  \n\n").unwrap(),
        Calibration::default()
    );
    let d = Calibration::default();
    assert!(!d.calibrated);
    assert_eq!(d.offset, 5.5);
    assert_eq!(d.warm_up, 6000.0);
    assert_eq!(d.load_settle, 6000.0);
    assert_eq!(d.smoothing, 0.0);
    assert_eq!(
        d.terms,
        vec![Term {
            sensor: Sensor::Ntc0,
            weight: 1.0,
            time_constant: 0.0
        }]
    );
}

#[test]
fn offset_makes_it_calibrated() {
    let c = Calibration::parse("offset = 6.25\n").unwrap();
    assert!(c.calibrated);
    assert_eq!(c.offset, 6.25);
    assert_eq!(c.terms, Calibration::default().terms);
    let c = Calibration::parse("warm_up = 10\nload_settle=20\nsmoothing =  30").unwrap();
    assert!(!c.calibrated);
    assert_eq!((c.warm_up, c.load_settle, c.smoothing), (10.0, 20.0, 30.0));
}

#[test]
fn ntc0_time_constant_alone_applies_to_the_default_term() {
    let c = Calibration::parse("ntc0.time_constant = 120").unwrap();
    assert_eq!(c.terms.len(), 1);
    assert_eq!(c.terms[0].time_constant, 120.0);
    assert_eq!(c.terms[0].weight, 1.0);
}

#[test]
fn weights_define_the_terms_exactly() {
    let c = Calibration::parse(
        "ntc0.weight = 0.7\nntc3.weight = 0.5\nntc4.weight = -0.2\nntc3.time_constant = 300\n",
    )
    .unwrap();
    let got: Vec<_> = c
        .terms
        .iter()
        .map(|t| (t.sensor, t.weight, t.time_constant))
        .collect();
    assert_eq!(
        got,
        [
            (Sensor::Ntc0, 0.7, 0.0),
            (Sensor::Ntc3, 0.5, 300.0),
            (Sensor::Ntc4, -0.2, 0.0)
        ]
    );
    let c = Calibration::parse("ntc1.weight = 1").unwrap();
    assert_eq!(c.terms.len(), 1);
    assert_eq!(c.terms[0].sensor, Sensor::Ntc1);
}

#[test]
fn weights_must_sum_to_one() {
    assert!(Calibration::parse("ntc0.weight = 0.5\nntc1.weight = 0.5").is_ok());
    assert!(Calibration::parse("ntc0.weight = 0.5\nntc1.weight = 0.5009").is_ok());
    assert!(rejected("ntc0.weight = 0.5\nntc1.weight = 0.502").contains("sum"));
    assert!(rejected("ntc0.weight = 0.5").contains("sum"));
}

#[test]
fn time_constant_without_weight_is_an_error() {
    assert!(rejected("ntc0.weight = 1\nntc1.time_constant = 5").starts_with("line 2"));
    assert!(rejected("ntc1.weight = 1\nntc0.time_constant = 5").starts_with("line 2"));
    assert!(rejected("ntc1.time_constant = 5").starts_with("line 1"));
    assert!(rejected("ntc3.time_constant = 5").contains("ntc3.weight"));
}

#[test]
fn ntc2_is_rejected() {
    assert!(rejected("ntc2.weight = 1").contains("not a temperature"));
    assert!(rejected("offset = 1\nntc2.time_constant = 1").starts_with("line 2"));
}

#[test]
fn unknown_duplicate_and_malformed_lines_name_the_line() {
    assert!(rejected("offset = 1\nbogus = 2").starts_with("line 2"));
    assert!(rejected("ntc5.weight = 1").starts_with("line 1"));
    assert!(rejected("ntc0.gain = 1").starts_with("line 1"));
    assert!(rejected("\n\noffset = 1\noffset = 2").starts_with("line 4"));
    assert!(rejected("ntc0.weight = 1\nntc0.weight = 1").contains("duplicate"));
    assert!(rejected("offset 1").starts_with("line 1"));
    assert!(rejected("# comment").starts_with("line 1"));
    assert!(rejected("offset = 1 # note").starts_with("line 1"));
    assert!(rejected("offset = ").starts_with("line 1"));
}

#[test]
fn numbers_must_be_finite_and_in_range() {
    for text in [
        "offset = nan",
        "offset = inf",
        "offset = -10.01",
        "offset = 30.01",
        "warm_up = -1",
        "warm_up = 86400.1",
        "load_settle = -0.5",
        "load_settle = 86401",
        "smoothing = -1",
        "smoothing = 90000",
        "ntc0.weight = 0",
        "ntc0.weight = 2.01",
        "ntc0.weight = -2.01",
        "ntc0.weight = nan",
        "ntc0.time_constant = -1",
        "ntc0.time_constant = 86401",
        "ntc0.time_constant = inf",
    ] {
        assert!(rejected(text).starts_with("line 1"), "{text}");
    }
    for text in [
        "offset = -10",
        "offset = 30",
        "warm_up = 0",
        "warm_up = 86400",
        "smoothing = 86400",
        "ntc0.time_constant = 0",
        "ntc0.time_constant = 86400",
    ] {
        assert!(Calibration::parse(text).is_ok(), "{text}");
    }
    assert!(Calibration::parse("ntc0.weight = 2\nntc1.weight = -1").is_ok());
}

#[test]
fn names_and_zones() {
    let names: Vec<_> = Sensor::ALL.iter().map(|s| (s.name(), s.zone())).collect();
    assert_eq!(names[0], ("ntc0", "ap-ntc0-thermal"));
    assert_eq!(names[4], ("ntc4", "ap-ntc4-thermal"));
    assert_eq!(names.len(), 5);
}

#[test]
fn finds_zones_by_type_not_by_index() {
    let sysfs = Sysfs::new();
    sysfs.zone(9, "ap-ntc0-thermal", "22600");
    sysfs.zone(2, "ap-ntc1-thermal", "23100");
    sysfs.zone(0, "ap-ntc2-thermal", "24000");
    sysfs.zone(7, "ap-ntc3-thermal", "25000");
    sysfs.zone(4, "ap-ntc4-thermal", "26000");
    sysfs.zone(1, "cpu-thermal", "51000");
    let snapshot = Snapshot::take(&sysfs.tree(), Sensor::ALL);
    let got: Vec<_> = Sensor::ALL
        .iter()
        .map(|s| snapshot.get(*s).unwrap().as_ref().unwrap().millidegrees)
        .collect();
    assert_eq!(got, [22_600, 23_100, 24_000, 25_000, 26_000]);
    assert!(
        snapshot
            .get(Sensor::Ntc0)
            .unwrap()
            .as_ref()
            .unwrap()
            .device
            .ends_with("thermal_zone9")
    );
}

#[test]
fn a_duplicate_zone_is_ambiguous_and_only_that_sensor_fails() {
    let sysfs = Sysfs::new();
    board(&sysfs, [22_000, 23_000, 24_000, 25_000, 26_000]);
    sysfs.zone(20, "ap-ntc1-thermal", "1");
    let snapshot = Snapshot::take(&sysfs.tree(), Sensor::ALL);
    assert!(matches!(
        snapshot.get(Sensor::Ntc1),
        Some(Err(Error::Ambiguous(..)))
    ));
    assert!(snapshot.get(Sensor::Ntc0).unwrap().is_ok());
}

#[test]
fn missing_optional_sensors_degrade() {
    let sysfs = Sysfs::new();
    sysfs.zone(3, "ap-ntc0-thermal", "22000");
    let snapshot = Snapshot::take(&sysfs.tree(), Sensor::ALL);
    assert!(snapshot.get(Sensor::Ntc0).unwrap().is_ok());
    for sensor in [Sensor::Ntc1, Sensor::Ntc2, Sensor::Ntc3, Sensor::Ntc4] {
        assert!(matches!(snapshot.get(sensor), Some(Err(Error::Absent(_)))));
    }
}

#[test]
fn a_missing_thermal_class_is_absent_for_the_sensor() {
    let sysfs = Sysfs::new();
    assert!(matches!(
        sensors::read(&sysfs.tree(), Sensor::Ntc0),
        Err(Error::Absent(_))
    ));
    let snapshot = Snapshot::take(&sysfs.tree(), Sensor::ALL);
    assert!(
        Sensor::ALL
            .iter()
            .all(|s| matches!(snapshot.get(*s), Some(Err(Error::Absent(_)))))
    );
    sysfs.put("class/thermal/cooling_device0/type", "fan");
    assert!(matches!(
        sensors::read(&sysfs.tree(), Sensor::Ntc0),
        Err(Error::Absent(_))
    ));
}

#[test]
fn take_for_ntc0_reads_no_other_zone() {
    let sysfs = Sysfs::new();
    board(&sysfs, [22_000, 23_000, 24_000, 25_000, 26_000]);
    sysfs.zone(1, "cpu-thermal", "garbage");
    sysfs.put("class/thermal/thermal_zone4/temp", "garbage");
    let files = Recording {
        tree: sysfs.tree(),
        reads: RefCell::new(Vec::new()),
    };
    let snapshot = Snapshot::take(&files, [Sensor::Ntc0]);
    assert_eq!(
        snapshot
            .get(Sensor::Ntc0)
            .unwrap()
            .as_ref()
            .unwrap()
            .millidegrees,
        22_000
    );
    for sensor in [Sensor::Ntc1, Sensor::Ntc2, Sensor::Ntc3, Sensor::Ntc4] {
        assert!(snapshot.get(sensor).is_none());
    }
    let reads = files.reads.borrow();
    let temps: Vec<_> = reads.iter().filter(|p| p.ends_with("/temp")).collect();
    assert_eq!(temps, ["class/thermal/thermal_zone3/temp"]);
}

#[test]
fn a_changed_type_during_the_reading_is_refused() {
    let sysfs = Sysfs::new();
    board(&sysfs, [22_000, 23_000, 24_000, 25_000, 26_000]);
    let files = Swapping {
        sysfs: &sysfs,
        trigger: "thermal_zone3/temp",
        change: ("class/thermal/thermal_zone3/type", "other"),
        done: Cell::new(false),
    };
    assert!(matches!(
        sensors::read(&files, Sensor::Ntc0),
        Err(Error::Changed(_))
    ));
}

#[test]
fn range_bounds_are_inclusive() {
    for (value, valid) in [
        (-5_501, false),
        (-5_500, true),
        (0, true),
        (120_000, true),
        (120_001, false),
        (i64::from(i32::MAX), false),
        (i64::from(i32::MIN), false),
    ] {
        let sysfs = Sysfs::new();
        sysfs.zone(3, "ap-ntc0-thermal", &value.to_string());
        let result = sensors::read(&sysfs.tree(), Sensor::Ntc0);
        assert_eq!(result.is_ok(), valid, "{value}");
        if !valid {
            let text = result.unwrap_err().to_string();
            assert!(text.contains("thermistor circuit's range"), "{text}");
            assert!(text.contains("1500 mV"), "{text}");
        }
    }
}

#[test]
fn garbage_is_invalid() {
    for text in ["x", "", "1.5", "99999999999", "--1"] {
        let sysfs = Sysfs::new();
        sysfs.put("class/thermal/thermal_zone0/type", "ap-ntc0-thermal");
        sysfs.put("class/thermal/thermal_zone0/temp", text);
        assert!(
            matches!(
                sensors::read(&sysfs.tree(), Sensor::Ntc0),
                Err(Error::Invalid(..))
            ),
            "{text:?}"
        );
    }
}
