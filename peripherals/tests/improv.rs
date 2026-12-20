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

const REPEAT: Event = Event::Button(Button::Action, Action::Repeat);

fn routed(s: &mut Session, events: &[(u64, Event)]) -> Vec<bool> {
    events.iter().map(|&(t, e)| s.route(at(t), e)).collect()
}

fn tap(s: &mut Session, start: u64, end: u64) -> bool {
    assert!(!s.route(at(start), PRESS));
    s.route(at(end), RELEASE)
}

fn opened() -> Session {
    let mut s = Session::default();
    assert!(!tap(&mut s, 0, 5000));
    assert_eq!(s.poll(at(5000)), Some(State::AuthorizationRequired));
    s
}

#[test]
fn short_action_outside_window_routes_once_on_release() {
    let mut s = Session::default();
    assert_eq!(
        routed(&mut s, &[(0, PRESS), (1000, RELEASE), (1000, RELEASE)]),
        [false, true, false]
    );
    assert!(tap(&mut s, 2000, 2000));
    assert!(tap(&mut s, 3000, 3500));
    assert_eq!(s.poll(at(3500)), None);
}

#[test]
fn long_action_never_routes() {
    for held in [1001, 4999, 5000, 15000, 15001, 30000] {
        let mut s = Session::default();
        assert!(!tap(&mut s, 0, held));
    }
    let mut s = Session::default();
    assert!(!tap(&mut s, 0, 5000));
    assert_eq!(s.poll(at(5000)), Some(State::AuthorizationRequired));
}

#[test]
fn release_without_press_never_routes() {
    let mut s = Session::default();
    assert!(!s.route(at(0), RELEASE));
    assert!(!s.route(at(100), REPEAT));
    assert!(!s.route(at(200), RELEASE));
}

#[test]
fn repeat_events_do_not_invalidate_a_valid_press() {
    let mut s = Session::default();
    assert_eq!(
        routed(
            &mut s,
            &[
                (0, PRESS),
                (300, REPEAT),
                (600, REPEAT),
                (900, REPEAT),
                (1000, RELEASE)
            ]
        ),
        [false, false, false, false, true]
    );
    assert_eq!(
        routed(&mut s, &[(2000, PRESS), (2500, REPEAT), (3001, RELEASE)]),
        [false, false, false]
    );
}

#[test]
fn repeated_press_cancels_the_gesture() {
    let mut s = Session::default();
    assert_eq!(
        routed(&mut s, &[(0, PRESS), (200, PRESS), (400, RELEASE)]),
        [false, false, false]
    );
    assert!(tap(&mut s, 1000, 1200));
}

#[test]
fn lost_events_cancel_the_gesture() {
    let mut s = Session::default();
    assert_eq!(
        routed(&mut s, &[(0, PRESS), (100, Event::Lost), (200, RELEASE)]),
        [false, false, false]
    );
    assert!(tap(&mut s, 1000, 1200));
}

#[test]
fn reversed_time_cancels_the_gesture() {
    let mut s = Session::default();
    assert_eq!(
        routed(&mut s, &[(1000, PRESS), (999, RELEASE)]),
        [false, false]
    );
    let mut s = Session::default();
    assert_eq!(
        routed(&mut s, &[(1000, PRESS), (900, REPEAT), (1200, RELEASE)]),
        [false, false, false]
    );
    assert!(tap(&mut s, 2000, 2200));
}

#[test]
fn mute_key_interrupting_the_gesture_never_routes() {
    for mute in [
        Event::Button(Button::Mute, Action::Press),
        Event::Button(Button::Mute, Action::Repeat),
        Event::Button(Button::Mute, Action::Release),
    ] {
        let mut s = Session::default();
        assert_eq!(
            routed(&mut s, &[(0, PRESS), (200, mute), (400, RELEASE)]),
            [false, false, false]
        );
        assert!(tap(&mut s, 1000, 1200));
    }
}

#[test]
fn mute_switch_interrupting_the_gesture_never_routes() {
    for muted in [true, false] {
        let mut s = Session::default();
        assert_eq!(
            routed(
                &mut s,
                &[(0, PRESS), (200, Event::MuteSwitch(muted)), (400, RELEASE)]
            ),
            [false, false, false]
        );
        assert!(tap(&mut s, 1000, 1200));
    }
}

#[test]
fn authorization_tap_inside_window_never_routes() {
    let mut s = opened();
    assert!(!tap(&mut s, 5100, 5300));
    assert_eq!(s.poll(at(5300)), Some(State::Authorized));
    assert!(!tap(&mut s, 5400, 5600));
    assert!(s.begin(at(5700), REQUEST).is_ok());
    assert!(!tap(&mut s, 5800, 6000));
}

#[test]
fn closing_gesture_never_routes() {
    let mut s = opened();
    assert!(!tap(&mut s, 6000, 11000));
    assert_eq!(s.poll(at(11000)), None);
    assert!(tap(&mut s, 12000, 12500));
}

#[test]
fn window_expiring_mid_gesture_never_routes() {
    let mut s = opened();
    assert_eq!(
        routed(&mut s, &[(304900, PRESS), (305100, RELEASE)]),
        [false, false]
    );
    assert_eq!(s.poll(at(305100)), None);
    assert!(tap(&mut s, 306000, 306500));
}

#[test]
fn short_action_after_window_expiry_routes_again() {
    let mut s = opened();
    assert_eq!(s.poll(at(305000)), None);
    assert!(tap(&mut s, 305000, 306000));
}

#[test]
fn route_drives_the_same_session_as_input() {
    let mut s = Session::default();
    assert!(!tap(&mut s, 0, 5000));
    assert!(!tap(&mut s, 5100, 5300));
    assert_eq!(s.poll(at(5300)), Some(State::Authorized));
    let (a, _) = s.begin(at(5400), REQUEST).unwrap();
    assert_eq!(
        s.finish(at(5500), a, true),
        Ok((State::Provisioned, [1, 0, 1]))
    );
    assert!(tap(&mut s, 6000, 6500));
}

#[test]
fn queued_gestures_use_edge_times_without_rewinding_the_window_clock() {
    let mut s = Session::default();
    assert!(!s.route_batch(at(250), &[(at(0), PRESS)]));
    assert_eq!(s.poll(at(5150)), None);
    assert!(!s.route_batch(at(5200), &[(at(5000), RELEASE)]));
    assert_eq!(s.poll(at(5200)), Some(State::AuthorizationRequired));
    assert!(!s.route_batch(at(5500), &[(at(5250), PRESS), (at(5300), RELEASE)]));
    assert_eq!(s.poll(at(65299)), Some(State::Authorized));
    assert_eq!(s.poll(at(65300)), Some(State::AuthorizationRequired));
    assert!(!s.route_batch(at(65310), &[(at(65290), PRESS), (at(65300), RELEASE)]));
    assert_eq!(s.poll(at(65310)), Some(State::AuthorizationRequired));
    assert_eq!(s.poll(at(305000)), None);
    assert!(!s.route_batch(at(305010), &[(at(304999), PRESS), (at(305001), RELEASE)]));
}

#[test]
fn validate_the_whole_batch_before_acting() {
    for batch in [
        vec![(at(749), PRESS), (at(990), RELEASE)],
        vec![(at(800), PRESS), (at(1001), RELEASE)],
        vec![(at(990), PRESS), (at(980), RELEASE)],
        vec![(at(800), PRESS), (at(900), RELEASE), (at(901), Event::Lost)],
        vec![
            (at(800), PRESS),
            (at(900), RELEASE),
            (at(910), Event::MuteSwitch(true)),
        ],
        vec![(at(800), PRESS), (at(900), RELEASE), (at(950), PRESS)],
    ] {
        let mut s = Session::default();
        assert!(!s.route_batch(at(1000), &batch));
        assert_eq!(s.poll(at(1000)), None);
        assert!(s.route_batch(at(1250), &[(at(1010), PRESS), (at(1100), RELEASE)]));
    }
}

#[test]
fn delayed_release_cannot_open_an_improv_window() {
    let mut s = Session::default();
    assert!(!s.route_batch(at(0), &[(at(0), PRESS)]));
    assert!(!s.route_batch(at(5251), &[(at(5000), RELEASE)]));
    assert_eq!(s.poll(at(5251)), None);
    assert!(!s.route_batch(at(6000), &[(at(6000), PRESS)]));
    assert!(!s.route_batch(at(11000), &[(at(6000), RELEASE)]));
    assert_eq!(s.poll(at(11000)), None);
}
