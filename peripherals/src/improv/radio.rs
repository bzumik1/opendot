use super::{
    Session, Settings, State,
    gatt::{SCAN_RESPONSE, advertisement},
    linux::{Server, Trial},
    mgmt::Control,
};
use crate::input::Event;
use std::{io, time::Duration};

const READ_INDEX_LIST: u16 = 3;
const READ_INFO: u16 = 4;
const SET_POWER: u16 = 5;
const SET_LE: u16 = 13;
const FEATURES: u16 = 0x3d;
const ADD: u16 = 0x3e;
const REMOVE: u16 = 0x3f;
const POWERED: u32 = 1;
const BREDR: u32 = 1 << 7;
const LE: u32 = 1 << 9;
const ADVERTISING: u32 = 1 << 10;
const INSTANCE: u8 = 1;
const CONNECTABLE: u32 = 1;

trait Commands {
    fn request(&mut self, index: u16, op: u16, data: &[u8]) -> io::Result<Vec<u8>>;
}

impl Commands for Control {
    fn request(&mut self, index: u16, op: u16, data: &[u8]) -> io::Result<Vec<u8>> {
        self.command(index, op, data)
    }
}

fn require(condition: bool) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

fn word(bytes: &[u8]) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        bytes.try_into().map_err(|_| io::ErrorKind::InvalidData)?,
    ))
}

struct Info {
    address: [u8; 6],
    settings: u32,
}

fn info(commands: &mut impl Commands, index: u16) -> io::Result<Info> {
    let reply = commands.request(index, READ_INFO, &[])?;
    require(reply.len() == 280)?;
    let address = reply[..6].try_into().unwrap();
    let supported = word(&reply[9..13])?;
    let settings = word(&reply[13..17])?;
    require(address != [0; 6] && address != [255; 6] && supported & LE != 0)?;
    Ok(Info { address, settings })
}

struct Controller<C: Commands> {
    commands: C,
    index: u16,
    address: [u8; 6],
    power: bool,
    le: bool,
    installed: bool,
    state: Option<State>,
    renew: Duration,
}

impl<C: Commands> Controller<C> {
    fn acquire(mut commands: C, index: u16) -> io::Result<Self> {
        require(index != u16::MAX)?;
        let original = info(&mut commands, index)?;
        require(original.settings & ADVERTISING == 0)?;
        let mut controller = Self {
            commands,
            index,
            address: original.address,
            power: false,
            le: false,
            installed: false,
            state: None,
            renew: Duration::ZERO,
        };
        controller.available(false)?;
        if original.settings & LE == 0 {
            require(original.settings & (BREDR | POWERED) == BREDR)?;
            controller.le = true;
            controller.setting(SET_LE, LE, true)?;
        }
        if original.settings & POWERED == 0 {
            controller.power = true;
            controller.setting(SET_POWER, POWERED, true)?;
        }
        Ok(controller)
    }

    fn setting(&mut self, op: u16, bit: u32, on: bool) -> io::Result<()> {
        let reply = self.commands.request(self.index, op, &[u8::from(on)])?;
        require((word(&reply)? & bit != 0) == on)
    }

    fn current(&mut self) -> io::Result<u32> {
        let current = info(&mut self.commands, self.index)?;
        require(current.address == self.address && current.settings & ADVERTISING == 0)?;
        Ok(current.settings)
    }

    fn available(&mut self, ours: bool) -> io::Result<bool> {
        let reply = self.commands.request(self.index, FEATURES, &[])?;
        require(
            reply.len() >= 8
                && word(&reply[..4])? & CONNECTABLE != 0
                && reply[4] >= 31
                && usize::from(reply[5]) >= SCAN_RESPONSE.len()
                && reply[6] > 0,
        )?;
        match reply[7..] {
            [0] => Ok(false),
            [1, INSTANCE] if ours => Ok(true),
            _ => Err(io::ErrorKind::ResourceBusy.into()),
        }
    }

    fn publish(
        &mut self,
        state: Option<State>,
        end: Duration,
        clock: impl Fn() -> Duration,
    ) -> io::Result<()> {
        if state == self.state && (state.is_none() || clock() < self.renew) {
            return Ok(());
        }
        let Some(state) = state else {
            return self.remove();
        };
        require(matches!(
            state,
            State::AuthorizationRequired | State::Authorized
        ))?;
        require(self.current()? & (POWERED | LE) == POWERED | LE)?;
        let exists = self.available(self.installed)?;
        require(exists == self.installed)?;
        let now = clock();
        let seconds = end.saturating_sub(now).as_secs();
        if !(1..=super::WINDOW.as_secs()).contains(&seconds) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut payload = vec![INSTANCE];
        self.renew = if seconds > 60 {
            now + Duration::from_secs(45)
        } else {
            end
        };
        payload.extend(CONNECTABLE.to_le_bytes());
        payload.extend(0u16.to_le_bytes());
        payload.extend((seconds.min(60) as u16).to_le_bytes());
        payload.extend([31, SCAN_RESPONSE.len() as u8]);
        payload.extend(advertisement(state));
        payload.extend(SCAN_RESPONSE);
        self.installed = true;
        require(self.commands.request(self.index, ADD, &payload)? == [INSTANCE])?;
        self.state = Some(state);
        if clock() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn remove(&mut self) -> io::Result<()> {
        if self.installed {
            self.current()?;
            if self.available(true)? {
                require(self.commands.request(self.index, REMOVE, &[INSTANCE])? == [INSTANCE])?;
            }
            self.installed = false;
            self.state = None;
        }
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()> {
        self.remove()?;
        if self.power || self.le {
            let settings = self.current()?;
            self.available(false)?;
            if self.power && settings & POWERED != 0 {
                self.setting(SET_POWER, POWERED, false)?;
            }
            self.power = false;
            if self.le && settings & LE != 0 {
                self.setting(SET_LE, LE, false)?;
            }
            self.le = false;
        }
        Ok(())
    }
}

impl<C: Commands> Drop for Controller<C> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

pub fn controllers() -> io::Result<Vec<u16>> {
    let list = Control::open()?.command(u16::MAX, READ_INDEX_LIST, &[])?;
    let [lo, hi, rest @ ..] = list.as_slice() else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    require(rest.len() == usize::from(u16::from_le_bytes([*lo, *hi])) * 2)?;
    Ok(rest
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect())
}

pub struct Radio<'a, T: Trial> {
    server: Server<'a, T>,
    controller: Controller<Control>,
    end: Duration,
}

impl<'a, T: Trial> Radio<'a, T> {
    pub fn open(
        session: &'a mut Session,
        index: u16,
        clock: impl Fn() -> Duration,
    ) -> io::Result<Self> {
        let Some(State::AuthorizationRequired | State::Authorized) = session.poll(clock()) else {
            return Err(io::ErrorKind::PermissionDenied.into());
        };
        let end = session.window.as_ref().unwrap().end;
        let mut controller = match Control::open().and_then(|c| Controller::acquire(c, index)) {
            Ok(c) => c,
            Err(e) => {
                session.close();
                return Err(e);
            }
        };
        let server = Server::bind(session, clock(), controller.address)?;
        controller.publish(server.advertising(), end, clock)?;
        Ok(Self {
            server,
            controller,
            end,
        })
    }

    pub fn step(
        self,
        clock: impl Fn() -> Duration,
        events: &[(Duration, Event)],
        start: impl FnOnce(Settings<'_>) -> io::Result<T>,
    ) -> io::Result<Option<Self>> {
        let Self {
            server,
            mut controller,
            end,
        } = self;
        let Some(server) = server.step(&clock, events, start)? else {
            controller.restore()?;
            return Ok(None);
        };
        controller.publish(server.advertising(), end, clock)?;
        Ok(Some(Self {
            server,
            controller,
            end,
        }))
    }

    pub fn close(self) -> io::Result<()> {
        let Self {
            server,
            mut controller,
            ..
        } = self;
        drop(server);
        controller.restore()
    }
}

#[cfg(test)]
mod tests;
