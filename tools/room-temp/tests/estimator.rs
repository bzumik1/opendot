mod common;

use common::{all, only, snapshot};
use opendot_room_temp::{
    Error,
    calibration::Calibration,
    estimator::{Estimate, Estimator, Input, State},
    sensors::{Sensor, Snapshot},
};
use std::time::Duration;

fn step(
    estimator: &mut Estimator,
    snapshot: &Snapshot,
    elapsed: f64,
    uptime: f64,
    loaded: Option<bool>,
) -> opendot_room_temp::Result<Estimate> {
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
