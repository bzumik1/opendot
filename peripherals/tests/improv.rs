use opendot_peripherals::{
    improv::{Error, Session, State},
    input::{Action, Button, Event},
};
use std::time::Duration;

const REQUEST: &[u8] = b"\x01\r\x03lab\x08abcdefghl";
const PRESS: Event = Event::Button(Button::Action, Action::Press);
const RELEASE: Event = Event::Button(Button::Action, Action::Release);

fn at(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn gesture(s: &mut Session, start: u64, end: u64) {
    s.input(at(start), PRESS);
    s.input(at(end), RELEASE);
}

fn authorized() -> Session {
    let mut s = Session::default();
    gesture(&mut s, 0, 5000);
    gesture(&mut s, 5100, 5300);
    assert_eq!(s.poll(at(5300)), Some(State::Authorized));
    s
}

#[test]
fn ha_client_round_trip() {
    let mut s = authorized();
    let (attempt, settings) = s.begin(at(5400), REQUEST).unwrap();
    assert_eq!(settings.ssid, b"lab");
    assert_eq!(settings.passphrase, b"abcdefgh");
    assert_eq!(s.poll(at(5500)).unwrap().service_data(), [3, 0, 0, 0, 0, 0]);
    assert!(matches!(
        s.begin(at(5600), REQUEST),
        Err(Error::NotAuthorized)
    ));
    assert_eq!(
        s.finish(at(5700), attempt, true),
        Ok((State::Provisioned, [1, 0, 1]))
    );
    assert_eq!(s.poll(at(5700)), None);
    assert!(s.begin(at(5800), REQUEST).is_err());
}

#[test]
fn only_complete_long_action_opens_and_a_separate_tap_authorizes() {
    let mut s = Session::default();
    s.input(at(0), RELEASE);
    gesture(&mut s, 1, 5000);
    gesture(&mut s, 5001, 21000);
    for button in [Button::Mute, Button::VolumeDown, Button::VolumeUp] {
        s.input(at(21000), Event::Button(button, Action::Press));
        s.input(at(27000), Event::Button(button, Action::Release));
    }
    assert_eq!(s.poll(at(27000)), None);
    s.input(at(27000), PRESS);
    s.input(at(31500), Event::Button(Button::Action, Action::Repeat));
    assert_eq!(s.poll(at(32000)), None);
    s.input(at(32000), RELEASE);
    gesture(&mut s, 32500, 34500);
    assert_eq!(s.poll(at(34500)), Some(State::AuthorizationRequired));
    assert!(matches!(s.begin(at(34500), &[]), Err(Error::NotAuthorized)));
    gesture(&mut s, 35000, 36000);
    assert!(matches!(s.begin(at(36000), &[]), Err(Error::InvalidPacket)));
    assert!(matches!(
        s.begin(at(36000), &[2, 0, 2]),
        Err(Error::UnknownCommand)
    ));
    assert!(s.begin(at(36000), REQUEST).is_ok());
}

#[test]
fn authorization_does_not_slide_and_retries_stop_at_expiry() {
    let mut s = authorized();
    gesture(&mut s, 20000, 20100);
    let (a, _) = s.begin(at(30000), REQUEST).unwrap();
    assert_eq!(s.finish(at(65299), a, false), Err(Error::UnableToConnect));
    assert_eq!(s.poll(at(65299)), Some(State::Authorized));
    assert_eq!(s.poll(at(65300)), Some(State::AuthorizationRequired));
    assert!(s.begin(at(65300), REQUEST).is_err());
    gesture(&mut s, 66000, 66200);
    assert!(s.begin(at(66300), REQUEST).is_ok());
}

#[test]
fn connection_timeout_cannot_complete_a_retry() {
    let mut s = authorized();
    let (a, _) = s.begin(at(6000), REQUEST).unwrap();
    assert!(s.active(at(50999), &a));
    assert!(!s.active(at(51000), &a));
    let (b, _) = s.begin(at(51000), REQUEST).unwrap();
    assert_eq!(s.finish(at(51001), a, true), Err(Error::NotAuthorized));
    assert!(s.active(at(51001), &b));
    assert_eq!(s.poll(at(65300)), Some(State::Provisioning));
    assert_eq!(s.finish(at(65400), b, false), Err(Error::UnableToConnect));
    assert_eq!(s.poll(at(65400)), Some(State::AuthorizationRequired));
}

#[test]
fn absolute_window_cuts_off_the_last_attempt() {
    let mut s = authorized();
    gesture(&mut s, 303000, 303100);
    let (a, _) = s.begin(at(304000), REQUEST).unwrap();
    assert!(s.active(at(304999), &a));
    assert_eq!(s.finish(at(305000), a, true), Err(Error::NotAuthorized));
    assert_eq!(s.poll(at(305000)), None);
}

#[test]
fn closing_gesture_cannot_reopen_across_expiry() {
    let mut s = authorized();
    s.input(at(302000), PRESS);
    s.input(at(308000), RELEASE);
    assert_eq!(s.poll(at(308000)), None);
}

#[test]
fn loss_duplicate_press_and_clock_regression_cancel_gestures() {
    for (time, event) in [(2000, Event::Lost), (2000, PRESS), (999, RELEASE)] {
        let mut s = Session::default();
        s.input(at(1000), PRESS);
        s.input(at(time), event);
        s.input(at(8000), RELEASE);
        assert_eq!(s.poll(at(8000)), None);
    }
}

#[test]
fn stale_callbacks_after_close_never_complete_a_new_window() {
    for kind in 0..4 {
        let mut s = authorized();
        let (a, _) = s.begin(at(6000), REQUEST).unwrap();
        match kind {
            0 => s.input(at(6100), Event::Lost),
            1 => gesture(&mut s, 6100, 11100),
            2 => assert_eq!(s.poll(at(5999)), None),
            _ => s.close(),
        }
        assert_eq!(s.poll(at(12000)), None);
        gesture(&mut s, 12000, 17000);
        gesture(&mut s, 17100, 17200);
        let (b, _) = s.begin(at(17200), REQUEST).unwrap();
        assert_eq!(s.finish(at(17300), a, true), Err(Error::NotAuthorized));
        assert!(s.active(at(17300), &b));
    }
}
