use super::{
    Attempt, Session, Settings, State,
    gatt::{Connection, MTU},
    listener::Listener,
};
use crate::input::Event;
use std::{
    ffi::{c_int, c_short, c_ulong},
    io,
    os::fd::{AsRawFd, OwnedFd},
    time::Duration,
};

const MSG_DONTWAIT: c_int = 0x40;
const MSG_NOSIGNAL: c_int = 0x4000;
const POLLRDHUP: c_short = 0x2000;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

unsafe extern "C" {
    fn recv(fd: c_int, data: *mut u8, len: usize, flags: c_int) -> isize;
    fn send(fd: c_int, data: *const u8, len: usize, flags: c_int) -> isize;
    fn poll(fds: *mut PollFd, count: c_ulong, timeout: c_int) -> c_int;
}

fn connected(socket: &OwnedFd) -> io::Result<()> {
    let mut fd = PollFd {
        fd: socket.as_raw_fd(),
        events: POLLRDHUP,
        revents: 0,
    };
    match unsafe { poll(&mut fd, 1, 0) } {
        -1 => Err(io::Error::last_os_error()),
        0 => Ok(()),
        _ => Err(io::ErrorKind::ConnectionAborted.into()),
    }
}

fn receive(socket: &OwnedFd, data: &mut [u8; MTU + 1]) -> io::Result<Option<usize>> {
    let n = unsafe {
        recv(
            socket.as_raw_fd(),
            data.as_mut_ptr(),
            data.len(),
            MSG_DONTWAIT,
        )
    };
    if n < 0 {
        let error = io::Error::last_os_error();
        return match error.kind() {
            io::ErrorKind::WouldBlock => Ok(None),
            _ => Err(error),
        };
    }
    match n as usize {
        0 => Err(io::ErrorKind::UnexpectedEof.into()),
        1..=MTU => Ok(Some(n as usize)),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn transmit(socket: &OwnedFd, mut messages: Vec<Vec<u8>>) -> io::Result<()> {
    let mut result = Ok(());
    for bytes in &mut messages {
        if result.is_ok() {
            let n = unsafe {
                send(
                    socket.as_raw_fd(),
                    bytes.as_ptr(),
                    bytes.len(),
                    MSG_DONTWAIT | MSG_NOSIGNAL,
                )
            };
            if n < 0 {
                result = Err(io::Error::last_os_error());
            } else if n as usize != bytes.len() {
                result = Err(io::ErrorKind::WriteZero.into());
            }
        }
        bytes.fill(0);
        std::hint::black_box(bytes);
    }
    result
}

pub trait Trial: Sized {
    fn ready(&mut self) -> io::Result<bool>;
    fn persist(self) -> io::Result<()>;
}

enum Bearer {
    Waiting(Listener),
    Attached(OwnedFd),
}

pub struct Server<'a, T: Trial> {
    connection: Connection<'a>,
    bearer: Bearer,
    pending: Option<(Attempt, T)>,
}

impl<'a, T: Trial> Server<'a, T> {
    pub fn bind(session: &'a mut Session, now: Duration, address: [u8; 6]) -> io::Result<Self> {
        let connection = Connection::accept(session, now).ok_or(io::ErrorKind::PermissionDenied)?;
        let bearer = Bearer::Waiting(Listener::bind(address)?);
        Ok(Self {
            connection,
            bearer,
            pending: None,
        })
    }

    pub fn advertising(&self) -> Option<State> {
        match self.bearer {
            Bearer::Waiting(_) => self.connection.state(),
            Bearer::Attached(_) => None,
        }
    }

    pub fn step(
        mut self,
        clock: impl Fn() -> Duration,
        event: Option<Event>,
        start: impl FnOnce(Settings<'_>) -> io::Result<T>,
    ) -> io::Result<Option<Self>> {
        let now = clock();
        let updates = match event {
            Some(event) => self.connection.input(now, event),
            None => self.connection.poll(now),
        };
        if self.connection.state().is_none() {
            return Ok(None);
        }
        if self.connection.state() != Some(State::Provisioning) {
            self.pending = None;
        }
        if let Bearer::Waiting(listener) = &self.bearer {
            let Some(socket) = listener.accept()? else {
                return Ok(Some(self));
            };
            self.bearer = Bearer::Attached(socket);
        }
        let Bearer::Attached(socket) = &self.bearer else {
            unreachable!()
        };
        connected(socket)?;
        transmit(socket, updates)?;
        let mut data = [0; MTU + 1];
        let received = receive(socket, &mut data);
        let mut started = None;
        let replies = match received {
            Ok(Some(len)) => self.connection.request(now, &data[..len], |id, settings| {
                started = Some((id, start(settings)));
            }),
            _ => Vec::new(),
        };
        data.fill(0);
        std::hint::black_box(&data);
        received?;
        transmit(socket, replies)?;
        if let Some((id, result)) = started {
            match result {
                Ok(trial) => self.pending = Some((id, trial)),
                Err(_) => transmit(socket, self.connection.finish(clock(), id, false))?,
            }
        }
        if let Some((id, mut trial)) = self.pending.take() {
            let ready = trial.ready();
            connected(socket)?;
            let now = clock();
            transmit(socket, self.connection.poll(now))?;
            if self.connection.active(now, &id) {
                match ready {
                    Ok(false) => self.pending = Some((id, trial)),
                    outcome => {
                        let persisted = outcome.is_ok() && trial.persist().is_ok();
                        transmit(socket, self.connection.finish(now, id, persisted))?;
                    }
                }
            }
        }
        Ok(self.connection.state().map(|_| self))
    }
}

#[cfg(test)]
mod tests;
