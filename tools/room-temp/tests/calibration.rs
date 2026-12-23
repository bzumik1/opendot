use opendot_room_temp::{
    Error,
    calibration::{Calibration, Term},
    sensors::Sensor,
};

fn rejected(text: &str) -> String {
    match Calibration::parse(text) {
        Err(Error::Invalid(place, reason)) => format!("{place}: {reason}"),
        other => panic!("{text:?} gave {other:?}"),
    }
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
