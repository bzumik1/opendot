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
