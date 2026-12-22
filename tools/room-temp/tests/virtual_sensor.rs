use opendot_room_temp::virtual_sensor::{STOCK_INTERVAL, Term, VirtualSensor, time_constant};

#[test]
fn first_use_primes_the_state() {
    let mut sensor = VirtualSensor::new(vec![Term {
        offset: 5500,
        alpha: 17,
        weight: 1000,
    }]);
    assert_eq!(sensor.update(&[30_000]), 24_500);
    assert_eq!(sensor.update(&[30_000]), 24_500);
}

#[test]
fn follows_with_truncating_division() {
    let mut sensor = VirtualSensor::new(vec![Term {
        offset: 5500,
        alpha: 17,
        weight: 1000,
    }]);
    sensor.update(&[30_000]);
    assert_eq!(sensor.update(&[31_000]), 24_500 + (17 * 1000) / 1000);
    assert_eq!(sensor.update(&[31_000]), 24_517 + (17 * 983) / 1000);
}

#[test]
fn a_zero_state_primes_again() {
    let mut sensor = VirtualSensor::new(vec![Term {
        offset: 1000,
        alpha: 500,
        weight: 1000,
    }]);
    assert_eq!(sensor.update(&[1000]), 0);
    assert_eq!(sensor.update(&[11_000]), 10_000);
}

#[test]
fn negative_values_truncate_toward_zero() {
    let mut sensor = VirtualSensor::new(vec![Term {
        offset: 0,
        alpha: 500,
        weight: 1000,
    }]);
    assert_eq!(sensor.update(&[-3]), -3);
    assert_eq!(sensor.update(&[-4]), (500 * -4 + 500 * -3) / 1000);
    assert_eq!(sensor.update(&[-4]), -3);
    let mut weighted = VirtualSensor::new(vec![Term {
        offset: 0,
        alpha: 1000,
        weight: 500,
    }]);
    assert_eq!(weighted.update(&[-3]), -1);
}

#[test]
fn two_terms_are_divided_separately() {
    let mut sensor = VirtualSensor::new(vec![
        Term {
            offset: 1000,
            alpha: 100,
            weight: 600,
        },
        Term {
            offset: 0,
            alpha: 1000,
            weight: 400,
        },
    ]);
    assert_eq!(sensor.update(&[21_001, 20_005]), 12_000 + 8_002);
    let second = sensor.update(&[22_001, 21_005]);
    let first_state = (100 * 21_001 + 900 * 20_001) / 1000;
    assert_eq!(first_state, 20_101);
    assert_eq!(second, 600 * first_state / 1000 + 400 * 21_005 / 1000);
    assert_eq!(second, 12_060 + 8_402);
}

#[test]
fn the_time_constant_of_alpha() {
    assert_eq!(STOCK_INTERVAL, 15.0);
    let tau = time_constant(17);
    assert!((tau - 875.0).abs() < 2.0, "{tau}");
    assert!(time_constant(500) < time_constant(17));
}
