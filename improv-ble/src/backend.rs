use opendot_peripherals::{
    improv::{
        Session, Settings,
        linux::Trial,
        radio::{Radio, controllers},
    },
    input::Event,
};
use std::{io, time::Duration};

pub type Timed = (Duration, Event);
pub type Clock<'c> = dyn Fn() -> Duration + 'c;

pub trait BleBackend {
    type Window<'a, T: Trial + 'a>: BleWindow<T>;

    fn open<'a, T: Trial + 'a>(
        &mut self,
        session: &'a mut Session,
        clock: &Clock<'_>,
    ) -> io::Result<Self::Window<'a, T>>;
}

pub trait BleWindow<T: Trial>: Sized {
    fn step(
        self,
        clock: &Clock<'_>,
        events: &[Timed],
        start: impl FnOnce(Settings<'_>) -> io::Result<T>,
    ) -> io::Result<Option<Self>>;

    fn close(self) -> io::Result<()>;
}

pub struct KernelBackend;

pub fn only(controllers: &[u16]) -> io::Result<u16> {
    match controllers {
        [index] => Ok(*index),
        [] => Err(io::ErrorKind::NotFound.into()),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

impl BleBackend for KernelBackend {
    type Window<'a, T: Trial + 'a> = Radio<'a, T>;

    fn open<'a, T: Trial + 'a>(
        &mut self,
        session: &'a mut Session,
        clock: &Clock<'_>,
    ) -> io::Result<Radio<'a, T>> {
        Radio::open(session, only(&controllers()?)?, clock)
    }
}

impl<T: Trial> BleWindow<T> for Radio<'_, T> {
    fn step(
        self,
        clock: &Clock<'_>,
        events: &[Timed],
        start: impl FnOnce(Settings<'_>) -> io::Result<T>,
    ) -> io::Result<Option<Self>> {
        Radio::step(self, clock, events, start)
    }

    fn close(self) -> io::Result<()> {
        Radio::close(self)
    }
}
