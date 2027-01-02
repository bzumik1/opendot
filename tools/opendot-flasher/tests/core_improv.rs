use opendot_flasher::api::Outcome;
use opendot_flasher::core::improv::*;
use std::collections::VecDeque;
use std::time::Duration;

struct Fake {
    state: u8,
    queue: VecDeque<Notification>,
    wrote: Vec<Vec<u8>>,
    after_write: Vec<Notification>,
}

impl Gatt for Fake {
    fn subscribe(&mut self, _: &'static str) -> Outcome<()> {
        Ok(())
    }
    fn read(&mut self, _: &'static str) -> Outcome<Vec<u8>> {
        Ok(vec![self.state])
    }
    fn write(&mut self, _: &'static str, data: &[u8]) -> Outcome<()> {
        self.wrote.push(data.to_vec());
        self.queue.extend(self.after_write.drain(..));
        Ok(())
    }
    fn next(&mut self, _: Duration) -> Outcome<Option<Notification>> {
        Ok(self.queue.pop_front())
    }
}

fn note(uuid: &'static str, data: Vec<u8>) -> Notification {
    Notification { uuid, data }
}

fn result() -> Vec<u8> {
    let mut data = vec![1, 0];
    let sum = data.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    data.push(sum);
    data
}

fn short() -> Limits {
    Limits {
        authorize: Duration::from_millis(50),
        connect: Duration::from_millis(50),
    }
}

#[test]
fn a_ready_echo_takes_the_packet_and_reports_the_connection() {
    let mut fake = Fake {
        state: 2,
        queue: VecDeque::new(),
        wrote: vec![],
        after_write: vec![
            note(STATE, vec![3]),
            note(STATE, vec![4]),
            note(RESULT, result()),
        ],
    };
    let mut states = vec![];
    provision(
        &mut fake,
        "Home net",
        "password1",
        &mut |s| states.push(s.to_owned()),
        short(),
    )
    .unwrap();
    assert_eq!(
        fake.wrote,
        vec![wifi_packet("Home net", "password1").unwrap()]
    );
    assert_eq!(states, ["authorized", "provisioning", "provisioned"]);
}

#[test]
fn the_button_is_waited_for_and_a_missing_press_times_out() {
    let mut fake = Fake {
        state: 1,
        queue: VecDeque::from([note(STATE, vec![2])]),
        wrote: vec![],
        after_write: vec![note(RESULT, result())],
    };
    provision(&mut fake, "Home net", "password1", &mut |_| {}, short()).unwrap();
    let mut idle = Fake {
        state: 1,
        queue: VecDeque::new(),
        wrote: vec![],
        after_write: vec![],
    };
    let stop = provision(&mut idle, "Home net", "password1", &mut |_| {}, short()).unwrap_err();
    assert_eq!(stop.code, "E_TIMEOUT");
    assert!(idle.wrote.is_empty());
}

#[test]
fn a_repeated_state_is_reported_once_and_the_press_is_still_waited_for() {
    let mut fake = Fake {
        state: 1,
        queue: VecDeque::from([1, 1, 1, 2, 2].map(|state| note(STATE, vec![state]))),
        wrote: vec![],
        after_write: vec![note(STATE, vec![3]), note(RESULT, result())],
    };
    let mut states = vec![];
    provision(
        &mut fake,
        "Home net",
        "password1",
        &mut |s| states.push(s.to_owned()),
        short(),
    )
    .unwrap();
    assert_eq!(states, ["authorization", "authorized", "provisioning"]);
    assert_eq!(
        fake.wrote,
        vec![wifi_packet("Home net", "password1").unwrap()]
    );
}

#[test]
fn errors_and_damaged_answers_are_named_and_a_busy_echo_is_not_written_to() {
    let mut refused = Fake {
        state: 2,
        queue: VecDeque::new(),
        wrote: vec![],
        after_write: vec![note(ERROR, vec![3])],
    };
    let stop = provision(&mut refused, "Home net", "password1", &mut |_| {}, short()).unwrap_err();
    assert_eq!(stop.code, "E_WIFI");
    assert!(stop.text.contains("could not join"));
    let mut damaged = Fake {
        state: 2,
        queue: VecDeque::new(),
        wrote: vec![],
        after_write: vec![note(RESULT, vec![1, 0, 9])],
    };
    let stop = provision(&mut damaged, "Home net", "password1", &mut |_| {}, short()).unwrap_err();
    assert!(stop.text.contains("damaged"));
    let mut busy = Fake {
        state: 3,
        queue: VecDeque::new(),
        wrote: vec![],
        after_write: vec![],
    };
    let stop = provision(&mut busy, "Home net", "password1", &mut |_| {}, short()).unwrap_err();
    assert_eq!(stop.code, "E_WIFI");
    assert!(busy.wrote.is_empty());
}

#[test]
fn only_a_device_named_opendot_is_taken() {
    assert_eq!(
        device_name(Some("OpenDot kitchen")).as_deref(),
        Some("OpenDot kitchen")
    );
    assert_eq!(device_name(None), None);
    assert_eq!(device_name(Some("Lamp")), None);
    assert_eq!(device_name(Some("My OpenDot")), None);
    assert_eq!(device_name(Some("OpenDot\u{1b}[2J")), None);
    assert_eq!(
        device_name(Some(&format!("OpenDot{}", "x".repeat(40)))),
        None
    );
}

type Pass<'a> = &'a [(u8, bool, Option<&'a str>)];

fn search(passes: &[Pass]) -> (Outcome<(u8, String)>, usize) {
    let mut looks = 0;
    let found = find_echo(Duration::from_secs(20), &mut || {
        let devices = passes[looks.min(passes.len() - 1)]
            .iter()
            .map(|(id, offers_setup, name)| Nearby {
                id: *id,
                offers_setup: *offers_setup,
                name: name.map(str::to_owned),
            })
            .collect();
        looks += 1;
        Ok((Duration::from_secs(looks as u64), devices))
    });
    (found, looks)
}

#[test]
fn an_echo_whose_name_arrives_late_is_still_found() {
    let (found, looks) = search(&[
        &[],
        &[(7, true, None)],
        &[(7, true, Some(""))],
        &[(7, true, None)],
        &[(7, true, None)],
        &[(7, true, None)],
        &[(7, true, None)],
        &[(7, true, Some("OpenDot kitchen"))],
    ]);
    assert_eq!(found.unwrap(), (7, "OpenDot kitchen".to_owned()));
    assert_eq!(looks, 8);
}

#[test]
fn an_echo_whose_service_arrives_after_its_name_is_still_found() {
    let (found, _) = search(&[
        &[(7, false, Some("OpenDot kitchen"))],
        &[(7, true, Some("OpenDot kitchen"))],
    ]);
    assert_eq!(found.unwrap().0, 7);
}

#[test]
fn an_echo_that_is_seen_again_and_again_counts_once() {
    let (found, looks) = search(&[&[(7, true, Some("OpenDot kitchen"))]]);
    assert_eq!(found.unwrap().0, 7);
    assert_eq!(looks, 6);
}

#[test]
fn a_second_echo_whose_name_arrives_late_is_not_overlooked() {
    let (found, looks) = search(&[
        &[(7, true, Some("OpenDot kitchen")), (8, true, None)],
        &[(7, true, Some("OpenDot kitchen")), (8, true, None)],
        &[
            (7, true, Some("OpenDot kitchen")),
            (8, true, Some("OpenDot hall")),
        ],
    ]);
    let stop = found.unwrap_err();
    assert_eq!(stop.code, "E_WIFI");
    assert!(stop.text.contains("More than one"), "{}", stop.text);
    assert_eq!(looks, 3);
}

#[test]
fn other_devices_are_never_taken_and_the_search_ends() {
    let (found, looks) = search(&[&[
        (1, true, Some("Lamp")),
        (2, false, Some("OpenDot kitchen")),
        (3, true, None),
    ]]);
    let stop = found.unwrap_err();
    assert_eq!(stop.code, "E_WIFI");
    assert!(stop.text.starts_with("No Echo"), "{}", stop.text);
    assert_eq!(looks, 20);
}

#[test]
fn bad_names_and_passwords_never_reach_the_echo() {
    assert!(wifi_packet("", "password1").is_err());
    assert!(wifi_packet(&"x".repeat(33), "password1").is_err());
    assert!(wifi_packet("net", "short").is_err());
    assert!(wifi_packet("net", &"x".repeat(64)).is_err());
    assert!(wifi_packet("ne\u{7}t", "password1").is_err());
    assert!(wifi_packet("net", "pass\nword1").is_err());
    let packet = wifi_packet("net", "password1").unwrap();
    assert_eq!(packet[0], 1);
    assert_eq!(packet[1] as usize, packet.len() - 3);
    assert!(parse_result(&result()));
    assert!(!parse_result(&[1, 0, 0]));
}
