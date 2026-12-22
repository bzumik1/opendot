use super::phone::Phone;
use improv_ble::backend::{BleBackend, BleWindow, Clock, Timed};
use opendot_peripherals::improv::{
    Attempt, Session, Settings, State, gatt::Connection, linux::Trial,
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    io,
    rc::Rc,
};

#[derive(Default)]
pub struct Air {
    pub powered: Cell<bool>,
    pub openings: Cell<usize>,
    pub refuse: Cell<bool>,
    pub drop_link: Cell<bool>,
    pub phones: RefCell<VecDeque<Phone>>,
    pub done: RefCell<Vec<Phone>>,
}

pub struct FakeRadio(pub Rc<Air>);

pub struct FakeWindow<'a, T: Trial> {
    connection: Connection<'a>,
    air: Rc<Air>,
    phone: Option<Phone>,
    connected: bool,
    pending: Option<(Attempt, T)>,
}

impl<T: Trial> Drop for FakeWindow<'_, T> {
    fn drop(&mut self) {
        self.air.powered.set(false);
        self.air.done.borrow_mut().extend(self.phone.take());
    }
}

impl BleBackend for FakeRadio {
    type Window<'a, T: Trial + 'a> = FakeWindow<'a, T>;

    fn open<'a, T: Trial + 'a>(
        &mut self,
        session: &'a mut Session,
        clock: &Clock<'_>,
    ) -> io::Result<FakeWindow<'a, T>> {
        self.0.openings.set(self.0.openings.get() + 1);
        if self.0.refuse.get() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let connection = Connection::accept(session, clock()).unwrap();
        assert_eq!(connection.state(), Some(State::AuthorizationRequired));
        assert!(!self.0.powered.replace(true));
        Ok(FakeWindow {
            connection,
            air: self.0.clone(),
            phone: self.0.phones.borrow_mut().pop_front(),
            connected: false,
            pending: None,
        })
    }
}

impl<T: Trial> BleWindow<T> for FakeWindow<'_, T> {
    fn step(
        mut self,
        clock: &Clock<'_>,
        events: &[Timed],
        start: impl FnOnce(Settings<'_>) -> io::Result<T>,
    ) -> io::Result<Option<Self>> {
        let connection = &mut self.connection;
        let mut updates = connection.poll(clock());
        for &(_, event) in events {
            updates.extend(connection.input(clock(), event));
        }
        if connection.state().is_none() {
            return Ok(None);
        }
        if connection.state() != Some(State::Provisioning) {
            self.pending = None;
        }
        let Some(phone) = &mut self.phone else {
            return Ok(Some(self));
        };
        if self.air.drop_link.get() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        if !self.connected {
            phone.connect(&mut |pdu| {
                connection.request(clock(), pdu, |_, _| panic!("provisioned by discovery"))
            });
            self.connected = true;
            updates.clear();
        }
        updates.iter().for_each(|pdu| phone.receive(pdu));
        let mut start = Some(start);
        let mut started = None;
        phone.act(&mut |pdu| {
            connection.request(clock(), pdu, |id, settings| {
                let start = start.take().unwrap();
                started = Some((id, start(settings)));
            })
        });
        let mut replies = Vec::new();
        match started {
            Some((id, Ok(trial))) => self.pending = Some((id, trial)),
            Some((id, Err(_))) => replies.extend(connection.finish(clock(), id, false)),
            None => {}
        }
        if let Some((id, mut trial)) = self.pending.take() {
            let ready = trial.ready();
            let now = clock();
            replies.extend(connection.poll(now));
            if connection.active(now, &id) {
                match ready {
                    Ok(false) => self.pending = Some((id, trial)),
                    outcome => {
                        let persisted = outcome.is_ok() && trial.persist().is_ok();
                        replies.extend(connection.finish(now, id, persisted));
                    }
                }
            }
        }
        replies.iter().for_each(|pdu| phone.receive(pdu));
        Ok(connection.state().map(|_| self))
    }

    fn close(self) -> io::Result<()> {
        Ok(())
    }
}
