use super::{Unused, at, descriptors};
use opendot_peripherals::{
    improv::{
        Session, State,
        radio::{Radio, controllers},
    },
    input::{Action, Button, Event},
};
use std::time::{Duration, Instant};

#[path = "../../peripherals/src/improv/mgmt.rs"]
mod mgmt;
pub(super) mod pair;

const READ_INFO: u16 = 4;
const READ_ADVERTISING_FEATURES: u16 = 0x3d;
const POWERED: u32 = 1;
const LE: u32 = 1 << 9;

fn controller() -> u16 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match controllers().unwrap().as_slice() {
            [index] => return *index,
            [] => assert!(Instant::now() < deadline, "missing virtual controller"),
            indices => panic!("expected one virtual controller, got {indices:?}"),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn settings(control: &mut mgmt::Control, index: u16) -> u32 {
    let reply = control.command(index, READ_INFO, &[]).unwrap();
    assert_eq!(reply.len(), 280);
    let supported = u32::from_le_bytes(reply[9..13].try_into().unwrap());
    assert_ne!(supported & LE, 0);
    u32::from_le_bytes(reply[13..17].try_into().unwrap())
}

fn advertising(control: &mut mgmt::Control, index: u16, expected: &[u8]) {
    let reply = control
        .command(index, READ_ADVERTISING_FEATURES, &[])
        .unwrap();
    assert!(reply.len() >= 8);
    assert_eq!(usize::from(reply[7]), expected.len());
    assert_eq!(&reply[8..], expected);
}

pub(super) fn run() {
    let base = descriptors();
    let index = controller();
    let mut control = mgmt::Control::open().unwrap();
    let original = settings(&mut control, index);
    assert_eq!(original & POWERED, 0);
    advertising(&mut control, index, &[]);
    let press = Event::Button(Button::Action, Action::Press);
    let release = Event::Button(Button::Action, Action::Release);
    for round in 0..3 {
        let mut session = Session::default();
        session.input(at(0), press);
        session.input(at(5), release);
        assert_eq!(session.poll(at(5)), Some(State::AuthorizationRequired));
        let radio = Radio::<Unused>::open(&mut session, index, || at(5)).unwrap();
        assert_eq!(descriptors(), base + 3);
        assert_eq!(settings(&mut control, index) & (POWERED | LE), POWERED | LE);
        advertising(&mut control, index, &[1]);

        let radio = radio
            .step(|| at(6), &[(at(6), press)], |_| unreachable!())
            .unwrap()
            .unwrap()
            .step(|| at(7), &[(at(7), release)], |_| unreachable!())
            .unwrap()
            .unwrap();
        advertising(&mut control, index, &[1]);
        let radio = radio
            .step(|| at(67), &[], |_| unreachable!())
            .unwrap()
            .unwrap();
        advertising(&mut control, index, &[1]);

        match round {
            0 => assert!(
                radio
                    .step(|| at(305), &[], |_| unreachable!())
                    .unwrap()
                    .is_none()
            ),
            1 => assert!(
                radio
                    .step(|| at(70), &[(at(70), Event::Lost)], |_| unreachable!())
                    .unwrap()
                    .is_none()
            ),
            _ => radio.close().unwrap(),
        }
        advertising(&mut control, index, &[]);
        assert_eq!(settings(&mut control, index), original);
        assert_eq!(descriptors(), base + 1);
    }
    drop(control);
    assert_eq!(descriptors(), base);
}
