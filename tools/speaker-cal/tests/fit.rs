mod common;

use common::*;
use opendot_speaker_dsp::{Rate, Shape, Tuning};
use speaker_cal::{
    fit::{self, Options},
    seal,
};

#[test]
fn two_known_resonances_are_flattened() {
    let points = resonances(&[(900.0, 8.0, 2.0), (4_000.0, 5.0, 3.0)]);
    let fitted = fit::fit(&points, &Options::default()).unwrap();
    assert!(fitted.before > 1.5, "{}", fitted.before);
    assert!(fitted.after < 1.0, "{}", fitted.after);
    assert!(fitted.filters.len() <= 8);
    assert!(fitted.filters.iter().all(|filter| filter.db < 0.0));
    assert!(fit::accepts(&fitted.filters));
}

#[test]
fn the_fit_reaches_the_tool_output() {
    let points = resonances(&[(900.0, 8.0, 2.0), (4_000.0, 5.0, 3.0)]);
    let made = fit::make(csv(&points).as_bytes(), &Options::default()).unwrap();
    assert!(
        made.draft.starts_with(
            "opendot-speaker-profile 1\namplifier max98396\nsource measured\nstep 100\n"
        )
    );
    assert!(made.fitted.after < 1.0);
    let sealed = seal::seal_text(&made.draft).unwrap();
    for rate in Rate::ALL {
        let tuning = Tuning::load(Ok(sealed.text.clone().into_bytes()), rate);
        assert!(tuning.outcome().is_ok());
    }
}

#[test]
fn a_flat_measurement_needs_no_filters() {
    let points: Vec<(f64, f64)> = log_grid(20.0, 20_000.0, 12.0)
        .into_iter()
        .map(|hz| (hz, 75.0))
        .collect();
    let fitted = fit::fit(&points, &Options::default()).unwrap();
    assert!(fitted.filters.is_empty());
    assert!(fitted.after < 0.01);
}

#[test]
fn a_tilted_target_follows_the_slope() {
    let points: Vec<(f64, f64)> = log_grid(20.0, 20_000.0, 12.0)
        .into_iter()
        .map(|hz| (hz, 80.0 - 1.5 * (hz / 150.0).log2()))
        .collect();
    let options = Options {
        tilt: -1.5,
        ..Options::default()
    };
    let fitted = fit::fit(&points, &options).unwrap();
    assert!(fitted.after < 0.3, "{}", fitted.after);
    assert!(fitted.filters.len() <= 1);
}

#[test]
fn options_are_checked() {
    let points = resonances(&[(900.0, 8.0, 2.0)]);
    let bad = [
        Options {
            filters: 0,
            ..Options::default()
        },
        Options {
            filters: 33,
            ..Options::default()
        },
        Options {
            from: 99.0,
            ..Options::default()
        },
        Options {
            to: 20_001.0,
            ..Options::default()
        },
        Options {
            from: 5_000.0,
            to: 6_000.0,
            ..Options::default()
        },
        Options {
            tilt: 0.5,
            ..Options::default()
        },
        Options {
            tilt: -3.5,
            ..Options::default()
        },
        Options {
            tilt: f64::NAN,
            ..Options::default()
        },
    ];
    for options in bad {
        assert!(fit::fit(&points, &options).is_err(), "{options:?}");
    }
}

#[test]
fn a_short_measurement_is_refused() {
    let points: Vec<(f64, f64)> = log_grid(500.0, 800.0, 12.0)
        .into_iter()
        .map(|hz| (hz, 70.0))
        .collect();
    assert!(fit::fit(&points, &Options::default()).is_err());
}

#[test]
fn device_local_is_marked_in_the_draft() {
    let points = resonances(&[(900.0, 8.0, 2.0)]);
    let options = Options {
        device_local: true,
        ..Options::default()
    };
    let made = fit::make(csv(&points).as_bytes(), &options).unwrap();
    assert!(made.draft.contains("\nsource device-local\n"));
}

#[test]
fn random_measurements_always_give_an_accepted_draft() {
    for seed in 1..=14u64 {
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15 ^ (seed * 0x1234_5678_9abc_def1));
        let count = 20 + dice.below(80);
        let low = dice.between(20.0, 120.0);
        let high = dice.between(18_000.0, 22_000.0);
        let step = (high / low).powf(1.0 / (count - 1) as f64);
        let mut db = dice.between(60.0, 90.0);
        let mut points = Vec::new();
        for n in 0..count {
            db += dice.between(-6.0, 6.0);
            if dice.below(7) == 0 {
                db += dice.between(-15.0, 15.0);
            }
            points.push((low * step.powi(n as i32), db.clamp(20.0, 120.0)));
        }
        let options = Options {
            filters: 1 + dice.below(32),
            tilt: -dice.between(0.0, 3.0),
            device_local: seed % 2 == 0,
            ..Options::default()
        };
        let made = fit::make(csv(&points).as_bytes(), &options).unwrap();
        assert!(made.fitted.filters.len() <= options.filters, "seed {seed}");
        assert!(
            made.fitted.filters.iter().all(|filter| filter.db < 0.0),
            "seed {seed}"
        );
        assert!(
            made.fitted.filters.iter().all(|filter| match filter.shape {
                Shape::Peak => (0.5..=6.0).contains(&filter.q),
                _ => filter.q <= 0.7,
            }),
            "seed {seed}"
        );
        let sealed = seal::seal_text(&made.draft).unwrap();
        for rate in Rate::ALL {
            let tuning = Tuning::load(Ok(sealed.text.clone().into_bytes()), rate);
            assert!(tuning.outcome().is_ok(), "seed {seed}");
        }
        assert!(
            made.fitted.after <= made.fitted.before + 1e-9,
            "seed {seed}"
        );
    }
}
