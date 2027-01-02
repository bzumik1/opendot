use opendot_peripherals::{
    improv::{Attempt, Session, State, gatt::Connection},
    input::{Action, Button, Event},
};
use std::time::Duration;

const PRESS: Event = Event::Button(Button::Action, Action::Press);
const RELEASE: Event = Event::Button(Button::Action, Action::Release);
const WRITE: &[u8] = b"\x12\r\0\x01\r\x03lab\x08abcdefghl";

fn at(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn open() -> Session {
    let mut s = Session::default();
    s.input(at(0), PRESS);
    s.input(at(5), RELEASE);
    s
}

fn control(c: &mut Connection<'_>, time: u64, req: &[u8]) -> Vec<Vec<u8>> {
    c.request(at(time), req, |_, _| panic!("unexpected provisioning"))
}

fn connect(s: &mut Session) -> Connection<'_> {
    let mut c = Connection::accept(s, at(5)).unwrap();
    for h in [8, 11, 16] {
        assert_eq!(control(&mut c, 5, &[0x12, h, 0, 1, 0]), [vec![0x13]]);
        assert_eq!(control(&mut c, 5, &[10, h, 0]), [vec![11, 1, 0]]);
    }
    assert!(c.input(at(6), PRESS).is_empty());
    assert_eq!(c.input(at(7), RELEASE), [vec![27, 7, 0, 2]]);
    c
}

fn start(c: &mut Connection<'_>, t: u64, req: &[u8]) -> (Attempt, Vec<Vec<u8>>) {
    let mut token = None;
    let replies = c.request(at(t), req, |a, settings| {
        assert_eq!(settings.ssid, b"lab");
        assert_eq!(settings.passphrase, b"abcdefgh");
        token = Some(a);
    });
    (token.unwrap(), replies)
}

fn prepare(offset: u16, data: &[u8]) -> Vec<u8> {
    let mut pdu = vec![22, 13, 0];
    pdu.extend(offset.to_le_bytes());
    pdu.extend(data);
    pdu
}

#[test]
fn subscriptions_and_success_match_the_client() {
    let mut s = open();
    let mut c = connect(&mut s);
    for (h, v) in [(7, 2), (10, 0), (18, 0)] {
        assert_eq!(control(&mut c, 7, &[10, h, 0]), [vec![11, v]]);
    }
    assert_eq!(control(&mut c, 7, &[10, 15, 0]), [vec![11]]);
    assert_eq!(control(&mut c, 7, &[10, 13, 0]), [vec![1, 10, 13, 0, 2]]);
    let (a, replies) = start(&mut c, 8, WRITE);
    assert_eq!(replies, [vec![19], vec![27, 7, 0, 3]]);
    assert!(c.active(at(9), &a));
    assert_eq!(
        c.finish(at(10), a, true),
        [vec![27, 7, 0, 4], vec![27, 15, 0, 1, 0, 1]]
    );
    assert_eq!(c.state(), None);
    assert!(control(&mut c, 10, WRITE).is_empty());
}

#[test]
fn prepared_writes_are_inert_until_execute_at_every_split() {
    let data = &WRITE[3..];
    for i in 1..data.len() {
        let mut s = open();
        let mut c = connect(&mut s);
        for (off, part) in [(0, &data[..i]), (i, &data[i..])] {
            let mut pdu = prepare(off as u16, part);
            let echo = control(&mut c, 8, &pdu);
            pdu[0] = 23;
            assert_eq!(echo, [pdu]);
            assert_eq!(c.state(), Some(State::Authorized));
        }
        let (_, reply) = start(&mut c, 9, &[24, 1]);
        assert_eq!(reply, [vec![25], vec![27, 7, 0, 3]]);
        assert_eq!(control(&mut c, 9, &[24, 1]), [vec![25]]);
    }
}

#[test]
fn default_mtu_accepts_the_longest_frame_in_six_fragments() {
    let mut data = vec![1, 97, 32];
    data.extend([b'x'; 32]);
    data.push(63);
    data.extend([b'y'; 63]);
    data.push(data.iter().copied().fold(0u8, u8::wrapping_add));
    let mut s = open();
    let mut c = connect(&mut s);
    for (i, part) in data.chunks(18).enumerate() {
        let req = prepare((18 * i) as u16, part);
        assert_eq!(control(&mut c, 8, &req)[0][0], 23);
    }
    let reply = c.request(at(9), &[24, 1], |_, settings| {
        assert_eq!(settings.ssid.len(), 32);
        assert_eq!(settings.passphrase.len(), 63);
    });
    assert_eq!(reply, [vec![25], vec![27, 7, 0, 3]]);
}

#[test]
fn bad_offsets_cancel_and_malformed_execute_destroy_the_queue() {
    for invalid in [
        prepare(0, b"x"),
        prepare(17, b"x"),
        vec![24, 0],
        vec![24, 2],
        vec![22],
        WRITE.to_vec(),
        prepare(16, &[0; 19]),
    ] {
        let mut s = open();
        let mut c = connect(&mut s);
        control(&mut c, 8, &prepare(0, &WRITE[3..]));
        control(&mut c, 8, &invalid);
        assert_eq!(control(&mut c, 8, &[24, 1]), [vec![25]]);
        assert_eq!(c.state(), Some(State::Authorized));
    }
}

#[test]
fn expiry_and_disconnect_discard_prepared_data() {
    let mut s = open();
    {
        let mut c = connect(&mut s);
        control(&mut c, 8, &prepare(0, &WRITE[3..]));
        assert_eq!(c.poll(at(67)), [vec![27, 7, 0, 1]]);
        c.input(at(68), PRESS);
        c.input(at(69), RELEASE);
        control(&mut c, 69, &[24, 1]);
        control(&mut c, 69, &prepare(0, &WRITE[3..]));
    }
    assert!(Connection::accept(&mut s, at(70)).is_none());
    s.input(at(71), PRESS);
    s.input(at(76), RELEASE);
    let mut c = Connection::accept(&mut s, at(76)).unwrap();
    assert_eq!(control(&mut c, 76, &[10, 8, 0]), [vec![11, 0, 0]]);
    assert_eq!(control(&mut c, 76, &[24, 1]), [vec![25]]);
    assert_eq!(c.state(), Some(State::AuthorizationRequired));
}

#[test]
fn retry_reports_failure_clears_error_and_rejects_stale_completions() {
    let mut s = open();
    let mut c = connect(&mut s);
    let (old, _) = start(&mut c, 8, WRITE);
    assert_eq!(c.poll(at(53)), [vec![27, 10, 0, 3], vec![27, 7, 0, 2]]);
    let (a, reply) = start(&mut c, 54, WRITE);
    assert_eq!(reply, [vec![19], vec![27, 10, 0, 0], vec![27, 7, 0, 3]]);
    assert!(c.finish(at(54), old, true).is_empty());
    assert!(c.active(at(54), &a));
    assert_eq!(
        c.finish(at(55), a, false),
        [vec![27, 10, 0, 3], vec![27, 7, 0, 2]]
    );
}

#[test]
fn refuse_before_authorization_and_close_on_input_loss() {
    let mut s = open();
    let mut c = Connection::accept(&mut s, at(5)).unwrap();
    assert_eq!(control(&mut c, 6, WRITE), [vec![19]]);
    assert_eq!(control(&mut c, 6, &[10, 10, 0]), [vec![11, 4]]);
    assert_eq!(
        control(&mut c, 6, &prepare(0, b"a")),
        [vec![1, 22, 13, 0, 8]]
    );
    c.input(at(7), Event::Lost);
    assert!(control(&mut c, 8, WRITE).is_empty());
    assert_eq!(c.state(), None);
}

#[test]
fn enforce_mtu_permissions_and_subscription_bits() {
    let mut s = open();
    let mut c = connect(&mut s);
    assert_eq!(
        control(&mut c, 8, &prepare(0, &[0; 19])),
        [vec![1, 22, 0, 0, 4]]
    );
    assert_eq!(control(&mut c, 8, &[2, 5, 2]), [vec![3, 247, 0]]);
    assert_eq!(control(&mut c, 8, &[2, 5, 2]), [vec![1, 2, 0, 0, 6]]);
    assert_eq!(
        control(&mut c, 8, &prepare(0, &[0; 101])),
        [vec![1, 22, 13, 0, 13]]
    );
    assert_eq!(
        control(&mut c, 8, &[18, 8, 0, 2, 0]),
        [vec![1, 18, 8, 0, 19]]
    );
    assert_eq!(control(&mut c, 8, &[18, 7, 0, 2]), [vec![1, 18, 7, 0, 3]]);
    assert_eq!(control(&mut c, 8, &[18, 8, 0, 0, 0]), [vec![19]]);
    let mut unconfirmed = WRITE.to_vec();
    unconfirmed[0] = 0x52;
    assert!(control(&mut c, 8, &unconfirmed).is_empty());
    let (_, reply) = start(&mut c, 8, WRITE);
    assert_eq!(reply, [vec![19]]);
}

#[test]
fn legacy_advertisement_fits_both_discovery_filters() {
    use opendot_peripherals::improv::gatt::{SCAN_RESPONSE, advertisement};
    for state in [
        State::AuthorizationRequired,
        State::Authorized,
        State::Provisioning,
    ] {
        let data = advertisement(state);
        assert_eq!(&data[..5], &[2, 1, 6, 17, 7]);
        assert_eq!(
            &data[5..21],
            &[
                0, 128, 38, 120, 116, 39, 99, 70, 114, 34, 40, 98, 104, 119, 70, 0
            ]
        );
        assert_eq!(&data[21..], &[9, 22, 119, 70, state as u8, 0, 0, 0, 0, 0]);
    }
    assert_eq!(SCAN_RESPONSE[0] as usize, SCAN_RESPONSE.len() - 1);
    assert_eq!(&SCAN_RESPONSE[2..], b"OpenDot");
}

#[test]
fn discover_primary_service_and_walk_characteristics_at_default_mtu() {
    let mut s = open();
    let mut c = Connection::accept(&mut s, at(5)).unwrap();
    let uuid =
        &opendot_peripherals::improv::gatt::advertisement(State::AuthorizationRequired)[5..21];
    let groups = control(&mut c, 5, &[16, 1, 0, 255, 255, 0, 40]);
    assert_eq!(groups, [vec![17, 6, 1, 0, 3, 0, 0, 24, 4, 0, 4, 0, 1, 24]]);
    let service = control(&mut c, 5, &[16, 5, 0, 255, 255, 0, 40]);
    assert_eq!(&service[0][..6], &[17, 20, 5, 0, 18, 0]);
    assert_eq!(&service[0][6..], uuid);
    let mut start = 6;
    for (n, (decl, value, properties)) in [
        (6, 7, 18),
        (9, 10, 18),
        (12, 13, 8),
        (14, 15, 18),
        (17, 18, 2),
    ]
    .into_iter()
    .enumerate()
    {
        let reply = control(&mut c, 5, &[8, start, 0, 18, 0, 3, 40]);
        let mut expected = vec![9, 21, decl, 0, properties, value, 0];
        expected.extend(uuid);
        expected[7] = n as u8 + 1;
        assert_eq!(reply, [expected]);
        if properties == 18 {
            let descriptors = control(&mut c, 5, &[4, value + 1, 0, value + 1, 0]);
            assert_eq!(descriptors, [vec![5, 1, value + 1, 0, 2, 41]]);
        }
        start = decl + 1;
    }
    assert_eq!(
        control(&mut c, 5, &[8, 18, 0, 18, 0, 3, 40]),
        [vec![1, 8, 18, 0, 10]]
    );
}

#[test]
fn read_by_uuid_returns_live_state_but_never_the_command() {
    let mut s = open();
    let mut c = connect(&mut s);
    let mut req = vec![8, 1, 0, 255, 255];
    req.extend_from_slice(
        &opendot_peripherals::improv::gatt::advertisement(State::Authorized)[5..21],
    );
    req[5] = 1;
    assert_eq!(control(&mut c, 7, &req), [vec![9, 3, 7, 0, 2]]);
    start(&mut c, 8, WRITE);
    assert_eq!(control(&mut c, 8, &req), [vec![9, 3, 7, 0, 3]]);
    req[5] = 3;
    assert_eq!(control(&mut c, 8, &req), [vec![1, 8, 13, 0, 2]]);
    assert_eq!(
        control(&mut c, 8, &[8, 1, 0, 255, 255, 2, 41]),
        [vec![9, 4, 8, 0, 1, 0, 11, 0, 1, 0, 16, 0, 1, 0]]
    );
}

#[test]
fn an_idle_subscriber_hears_the_state_every_thirty_seconds() {
    let mut s = open();
    let mut c = connect(&mut s);
    for (from, until, state) in [(8, 37, 2), (38, 67, 1), (68, 97, 1), (98, 127, 1)] {
        for t in from..until {
            assert!(c.poll(at(t)).is_empty(), "{t}");
        }
        assert_eq!(c.poll(at(until)), [vec![27, 7, 0, state]]);
    }
    assert_eq!(control(&mut c, 150, &[10, 7, 0]), [vec![11, 1]]);
    assert!(c.poll(at(179)).is_empty());
    assert_eq!(c.poll(at(180)), [vec![27, 7, 0, 1]]);
    assert_eq!(control(&mut c, 210, &[10, 7, 0]), [vec![11, 1]]);
    assert_eq!(control(&mut c, 211, &[18, 8, 0, 0, 0]), [vec![19]]);
    for t in 212..=305 {
        assert!(c.poll(at(t)).is_empty(), "{t}");
    }
    assert_eq!(c.state(), None);
}

#[test]
fn a_trial_is_not_interrupted_and_an_error_is_not_repeated() {
    let mut s = open();
    let mut c = connect(&mut s);
    let (a, _) = start(&mut c, 8, WRITE);
    for t in 9..50 {
        assert!(c.poll(at(t)).is_empty(), "{t}");
    }
    assert_eq!(
        c.finish(at(50), a, false),
        [vec![27, 10, 0, 3], vec![27, 7, 0, 2]]
    );
    assert_eq!(c.poll(at(67)), [vec![27, 7, 0, 1]]);
    assert_eq!(c.poll(at(97)), [vec![27, 7, 0, 1]]);
    assert_eq!(control(&mut c, 98, &[10, 10, 0]), [vec![11, 3]]);
}

#[test]
fn repeating_the_state_extends_neither_the_authorization_nor_the_window() {
    let mut seen = Vec::new();
    for subscribed in [true, false] {
        let mut s = open();
        let mut c = connect(&mut s);
        if !subscribed {
            control(&mut c, 7, &[18, 8, 0, 0, 0]);
        }
        let mut states = Vec::new();
        let mut repeats = 0;
        for t in 7..=306 {
            let before = c.state();
            let sent = c.poll(at(t));
            repeats += usize::from(!sent.is_empty() && c.state() == before);
            states.push(c.state());
        }
        assert_eq!(repeats, if subscribed { 8 } else { 0 });
        assert!(states[..60].iter().all(|&s| s == Some(State::Authorized)));
        assert!(
            states[60..298]
                .iter()
                .all(|&s| s == Some(State::AuthorizationRequired))
        );
        assert_eq!(states[298..], [None, None]);
        seen.push(states);
    }
    assert_eq!(seen[0], seen[1]);

    let mut s = open();
    let mut c = connect(&mut s);
    assert_eq!(c.poll(at(37)), [vec![27, 7, 0, 2]]);
    assert_eq!(
        control(&mut c, 67, WRITE),
        [vec![19], vec![27, 7, 0, 1], vec![27, 10, 0, 4]]
    );
}
