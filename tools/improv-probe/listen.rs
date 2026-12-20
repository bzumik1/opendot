use opendot_peripherals::{
    improv::{
        Session, State,
        linux::{Server, Trial},
        radio::{Radio, controllers},
    },
    input::{Action, Button, Event},
};
use std::{fs, io, time::Duration};

struct Unused;

impl Trial for Unused {
    fn ready(&mut self) -> io::Result<bool> {
        unreachable!()
    }
    fn persist(self) -> io::Result<()> {
        unreachable!()
    }
}

fn at(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn descriptors() -> usize {
    fs::read_dir("/proc/self/fd")
        .unwrap()
        .map(Result::unwrap)
        .count()
}

fn main() {
    assert_eq!(
        fs::read("/proc/device-tree/compatible").unwrap(),
        b"linux,dummy-virt\0"
    );
    assert!(
        fs::read_to_string("/proc/cmdline")
            .unwrap()
            .split_whitespace()
            .any(|s| s == "opendot.improv=1")
    );
    assert!(
        fs::read_dir("/sys/class/bluetooth")
            .unwrap()
            .next()
            .is_none()
    );
    let base = descriptors();
    assert!(controllers().unwrap().is_empty());
    let mut missing = Session::default();
    missing.input(at(0), Event::Button(Button::Action, Action::Press));
    missing.input(at(5), Event::Button(Button::Action, Action::Release));
    assert!(Radio::<Unused>::open(&mut missing, 0, || at(5)).is_err());
    assert_eq!(missing.poll(at(5)), None);
    assert_eq!(descriptors(), base);
    let address = [1, 2, 3, 4, 5, 6];
    let mut session = Session::default();
    for round in 0..3 {
        let start = round * 310;
        assert!(Server::<Unused>::bind(&mut session, at(start), address).is_err());
        assert_eq!(descriptors(), base);
        let press = Event::Button(Button::Action, Action::Press);
        let release = Event::Button(Button::Action, Action::Release);
        session.input(at(start), press);
        session.input(at(start + 5), release);
        let server = Server::<Unused>::bind(&mut session, at(start + 5), address).unwrap();
        assert_eq!(server.advertising(), Some(State::AuthorizationRequired));
        assert_eq!(descriptors(), base + 1);
        let server = server
            .step(|| at(start + 6), Some(press), |_| panic!())
            .unwrap()
            .unwrap();
        let server = server
            .step(|| at(start + 7), Some(release), |_| panic!())
            .unwrap()
            .unwrap();
        assert_eq!(server.advertising(), Some(State::Authorized));
        let server = server
            .step(|| at(start + 67), None, |_| panic!())
            .unwrap()
            .unwrap();
        assert_eq!(server.advertising(), Some(State::AuthorizationRequired));
        let (t, event) = match round {
            0 => (305, None),
            1 => (70, Some(Event::Lost)),
            _ => {
                let server = server
                    .step(|| at(start + 70), Some(press), |_| panic!())
                    .unwrap()
                    .unwrap();
                assert!(
                    server
                        .step(|| at(start + 75), Some(release), |_| panic!())
                        .unwrap()
                        .is_none()
                );
                assert_eq!(descriptors(), base);
                continue;
            }
        };
        assert!(
            server
                .step(|| at(start + t), event, |_| panic!())
                .unwrap()
                .is_none()
        );
        assert_eq!(descriptors(), base);
    }
    assert_eq!(session.poll(at(930)), None);
    println!(
        "IMPROV-PASS controllers=0 absent=refused listeners=3 expired=1 lost=1 closed=1 leaked=0"
    );
}
