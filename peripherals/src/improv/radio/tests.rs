use super::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Default)]
struct Model {
    settings: u32,
    instance: Option<u8>,
    writes: Vec<(u16, Vec<u8>)>,
    fault: Option<u16>,
    replaced: bool,
    small: bool,
}

type Mock = Rc<RefCell<Model>>;

impl Commands for Mock {
    fn request(&mut self, index: u16, op: u16, data: &[u8]) -> io::Result<Vec<u8>> {
        assert_eq!(index, 2);
        let mut m = self.borrow_mut();
        if !data.is_empty() {
            m.writes.push((op, data.to_vec()));
        }
        let result = match op {
            READ_INFO => {
                let mut out = vec![0; 280];
                out[0] = if m.replaced { 2 } else { 1 };
                out[9..13].copy_from_slice(&LE.to_le_bytes());
                out[13..17].copy_from_slice(&m.settings.to_le_bytes());
                out
            }
            FEATURES => {
                let mut out = vec![
                    1,
                    0,
                    0,
                    0,
                    if m.small { 30 } else { 31 },
                    31,
                    2,
                    u8::from(m.instance.is_some()),
                ];
                out.extend(m.instance);
                out
            }
            SET_LE | SET_POWER => {
                let bit = if op == SET_LE { LE } else { POWERED };
                match data {
                    [1] => m.settings |= bit,
                    [0] => m.settings &= !bit,
                    _ => panic!(),
                }
                m.settings.to_le_bytes().to_vec()
            }
            ADD => {
                assert_eq!(data.len(), 51);
                assert_eq!(&data[..7], &[1, 1, 0, 0, 0, 0, 0]);
                assert_eq!(&data[9..11], &[31, 9]);
                assert_eq!(&data[42..], SCAN_RESPONSE);
                m.instance = Some(1);
                vec![1]
            }
            REMOVE => {
                assert_eq!(data, &[1]);
                assert_eq!(m.instance.take(), Some(1));
                vec![1]
            }
            _ => panic!(),
        };
        if m.fault == Some(op) {
            m.fault = None;
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(result)
    }
}

fn model(settings: u32) -> Mock {
    Rc::new(RefCell::new(Model {
        settings,
        ..Model::default()
    }))
}

fn at(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn refreshes_keep_the_same_absolute_deadline() {
    let m = model(LE | POWERED);
    let mut c = Controller::acquire(m.clone(), 2).unwrap();
    let wait = Some(State::AuthorizationRequired);
    let auth = Some(State::Authorized);
    for (time, state) in [
        (0, wait),
        (1, wait),
        (44, wait),
        (45, wait),
        (46, auth),
        (91, auth),
        (106, wait),
        (151, wait),
        (196, wait),
        (241, wait),
        (290, auth),
        (299, auth),
    ] {
        c.publish(state, at(300), || at(time)).unwrap();
    }
    c.publish(None, at(300), || at(299)).unwrap();
    drop(c);
    let m = m.borrow();
    let timeouts: Vec<_> = m
        .writes
        .iter()
        .filter(|(op, _)| *op == ADD)
        .map(|(_, data)| (u16::from_le_bytes([data[7], data[8]]), data[36]))
        .collect();
    assert_eq!(
        timeouts,
        [
            (60, 1),
            (60, 1),
            (60, 2),
            (60, 2),
            (60, 1),
            (60, 1),
            (60, 1),
            (59, 1),
            (10, 2)
        ]
    );
    assert_eq!(m.writes.last(), Some(&(REMOVE, vec![1])));
    assert_eq!(m.instance, None);
    assert_eq!(m.writes.len(), 10);
}

#[test]
fn restore_only_settings_changed_here() {
    for initial in [BREDR, LE, LE | POWERED] {
        let m = model(initial);
        let mut c = Controller::acquire(m.clone(), 2).unwrap();
        c.publish(Some(State::Authorized), at(300), || at(5))
            .unwrap();
        c.restore().unwrap();
        drop(c);
        let m = m.borrow();
        assert_eq!(m.settings, initial);
        assert!(m.instance.is_none());
        let ops: Vec<_> = m.writes.iter().map(|(op, _)| *op).collect();
        let expected = match initial {
            BREDR => vec![SET_LE, SET_POWER, ADD, REMOVE, SET_POWER, SET_LE],
            LE => vec![SET_POWER, ADD, REMOVE, SET_POWER],
            _ => vec![ADD, REMOVE],
        };
        assert_eq!(ops, expected);
    }
}

#[test]
fn a_lost_command_reply_still_restores_the_original_state() {
    for op in [SET_LE, SET_POWER, ADD, REMOVE] {
        let m = model(BREDR);
        m.borrow_mut().fault = Some(op);
        let result = Controller::acquire(m.clone(), 2).and_then(|mut c| {
            c.publish(Some(State::Authorized), at(300), || at(5))?;
            c.restore()
        });
        assert!(result.is_err());
        let m = m.borrow();
        assert_eq!(m.settings, BREDR);
        assert_eq!(m.instance, None);
    }
}

#[test]
fn refuses_busy_or_incompatible_controllers_before_any_change() {
    for kind in 0..5 {
        let m = model(LE);
        match kind {
            0 => m.borrow_mut().settings |= ADVERTISING,
            1 => m.borrow_mut().small = true,
            2 => m.borrow_mut().instance = Some(1),
            3 => m.borrow_mut().instance = Some(2),
            _ => m.borrow_mut().settings = POWERED | BREDR,
        }
        assert!(Controller::acquire(m.clone(), 2).is_err());
        assert!(m.borrow().writes.is_empty());
    }
}

#[test]
fn restore_refuses_a_replaced_or_shared_controller() {
    for kind in 0..3 {
        let m = model(LE);
        let mut c = Controller::acquire(m.clone(), 2).unwrap();
        c.publish(Some(State::Authorized), at(300), || at(2))
            .unwrap();
        match kind {
            0 => m.borrow_mut().replaced = true,
            1 => m.borrow_mut().instance = Some(2),
            _ => m.borrow_mut().settings |= ADVERTISING,
        }
        let count = m.borrow().writes.len();
        assert!(c.restore().is_err());
        drop(c);
        assert_eq!(m.borrow().writes.len(), count);
    }
}

#[test]
fn subsecond_window_never_requests_unlimited_advertising() {
    let m = model(LE | POWERED);
    let mut c = Controller::acquire(m.clone(), 2).unwrap();
    assert!(
        c.publish(Some(State::Authorized), at(300), || at(300)
            - Duration::from_millis(999))
            .is_err()
    );
    assert!(m.borrow().writes.is_empty());
}

#[test]
fn late_add_reply_closes_and_removes_the_instance() {
    let m = model(LE | POWERED);
    let mut c = Controller::acquire(m.clone(), 2).unwrap();
    let t = Cell::new(at(299));
    assert!(
        c.publish(Some(State::AuthorizationRequired), at(300), || t
            .replace(at(300)))
            .is_err()
    );
    drop(c);
    assert_eq!(m.borrow().instance, None);
    assert_eq!(m.borrow().writes.len(), 2);
}
