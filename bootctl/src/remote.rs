use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

use crate::confirm::{
    DeviceKey, SIGNATURE_BYTES, SIGNED_STATEMENT_BYTES, SigningKey, Statement, VerifyingKey,
    fresh_nonce,
};
use crate::control::Seen;
use crate::{
    ConfirmError, Confirmer, ControlError, Controller, RecordStore, RemoteConfirmation, Reply,
    RunningSystem, Snapshot,
};

const HEADER: &[u8; 8] = b"ODBOOT2\n";
const LIMIT: Duration = Duration::from_secs(10);
const STOP: u8 = 0;
const CONFIRM: u8 = 1;

#[derive(Debug)]
pub enum Error {
    Transport(io::Error),
    Protocol,
    Control(ControlError),
    Confirmation(ConfirmError),
    Source(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Transport(error)
    }
}

struct Channel {
    socket: TcpStream,
    deadline: Instant,
}

impl Channel {
    fn new(socket: TcpStream) -> Self {
        Self {
            socket,
            deadline: Instant::now() + LIMIT,
        }
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }

    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        loop {
            self.socket.set_read_timeout(Some(self.remaining()?))?;
            match self.socket.read(data) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => {
                    self.remaining()?;
                    return result;
                }
            }
        }
    }

    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut data = [0; N];
        let mut at = 0;
        while at < N {
            let count = self.read(&mut data[at..])?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            at += count;
        }
        Ok(data)
    }

    fn end(&mut self) -> Result<(), Error> {
        match self.read(&mut [0])? {
            0 => Ok(()),
            _ => Err(Error::Protocol),
        }
    }

    fn send(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            self.socket.set_write_timeout(Some(self.remaining()?))?;
            match self.socket.write(data) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        self.remaining()?;
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.socket.shutdown(Shutdown::Write)
    }

    fn query<T>(
        &mut self,
        control: &mut Controller,
        device: &DeviceKey,
        evaluate: impl FnOnce(&mut Controller, &DeviceKey, &[u8], Instant) -> Result<T, ControlError>,
    ) -> Result<T, Error> {
        let nonce = control
            .query(device, Instant::now())
            .map_err(Error::Control)?;
        let result = (|| {
            self.send(HEADER)?;
            self.send(&nonce)?;
            let signed = self.take::<SIGNED_STATEMENT_BYTES>()?;
            self.end()?;
            evaluate(control, device, &signed, Instant::now()).map_err(Error::Control)
        })();
        control.cancel_query(device);
        result
    }
}

pub fn observe(
    socket: TcpStream,
    control: &mut Controller,
    device: &DeviceKey,
) -> Result<Seen, Error> {
    let mut channel = Channel::new(socket);
    let seen = channel.query(control, device, Controller::observe)?;
    channel.stop()?;
    Ok(seen)
}

pub fn decide(
    socket: TcpStream,
    control: &mut Controller,
    device: &DeviceKey,
) -> Result<Reply, Error> {
    let mut channel = Channel::new(socket);
    let reply = channel.query(control, device, Controller::receive)?;
    channel.deliver(&reply)?;
    Ok(reply)
}

pub fn decide_with_reach(
    socket: TcpStream,
    control: &mut Controller,
    device: &DeviceKey,
    reach: impl FnOnce(&crate::identity::BootId) -> io::Result<()>,
) -> Result<Reply, Error> {
    let mut channel = Channel::new(socket);
    let (reply, boot_id) = channel.query(control, device, Controller::receive_with_boot)?;
    if matches!(reply, Reply::Confirm(_))
        && let Err(error) = reach(&boot_id)
    {
        channel.stop()?;
        return Err(error.into());
    }
    channel.deliver(&reply)?;
    Ok(reply)
}

impl Channel {
    fn stop(&mut self) -> Result<(), Error> {
        self.send(&[STOP])?;
        self.finish()?;
        Ok(())
    }

    fn deliver(&mut self, reply: &Reply) -> Result<(), Error> {
        if let Reply::Confirm(signature) = reply {
            self.send(&[CONFIRM])?;
            self.send(signature)?;
            self.finish()?;
            Ok(())
        } else {
            self.stop()
        }
    }
}

pub fn answer(
    socket: TcpStream,
    device: &SigningKey,
    controller: &VerifyingKey,
    running: &RunningSystem,
    store: &mut dyn RecordStore,
) -> Result<Option<RemoteConfirmation>, Error> {
    let mut channel = Channel::new(socket);
    if channel.take::<8>()? != *HEADER {
        return Err(Error::Protocol);
    }
    let nonce = channel.take()?;
    let mut confirmer = Confirmer::new(device.clone(), *controller);
    let snapshot = Snapshot::load(store);
    let signed = confirmer
        .statement(running, &snapshot, nonce, Instant::now())
        .map_err(Error::Confirmation)?;
    channel.send(&signed)?;
    channel.finish()?;
    let signature = match channel.take::<1>()?[0] {
        STOP => None,
        CONFIRM => Some(channel.take::<SIGNATURE_BYTES>()?),
        _ => return Err(Error::Protocol),
    };
    channel.end()?;
    signature
        .map(|s| {
            confirmer
                .accept(&s, Instant::now())
                .map_err(Error::Confirmation)
        })
        .transpose()
}

const OBSERVE_HEADER: &[u8; 8] = b"ODREAD2\n";
const OBSERVE_CONTEXT: &[u8] = b"opendot boot observation 2\0";

#[derive(Debug)]
pub struct Observation {
    pub seen: Seen,
    pub current: Option<crate::Record>,
}

pub fn probe(socket: TcpStream, device: &DeviceKey) -> Result<Observation, Error> {
    let mut channel = Channel::new(socket);
    exchange_observation(device, |query| {
        channel.send(&query)?;
        channel.finish()?;
        let signed = channel.take()?;
        channel.end()?;
        Ok(signed)
    })
}

pub fn probe_via(
    device: &DeviceKey,
    exchange: impl FnOnce([u8; 40]) -> io::Result<[u8; SIGNED_STATEMENT_BYTES]>,
) -> Result<Observation, Error> {
    exchange_observation(device, |query| Ok(exchange(query)?))
}

fn exchange_observation(
    device: &DeviceKey,
    exchange: impl FnOnce([u8; 40]) -> Result<[u8; SIGNED_STATEMENT_BYTES], Error>,
) -> Result<Observation, Error> {
    let key =
        VerifyingKey::from_bytes(device).map_err(|_| Error::Control(ControlError::BadStatement))?;
    let nonce = fresh_nonce().map_err(Error::Confirmation)?;
    let mut query = [0; 40];
    query[..8].copy_from_slice(OBSERVE_HEADER);
    query[8..].copy_from_slice(&nonce);
    let signed = exchange(query)?;
    let statement = Statement::open_in(&key, &signed, OBSERVE_CONTEXT)
        .ok_or(Error::Control(ControlError::BadStatement))?;
    if statement.controller_nonce != nonce {
        return Err(Error::Control(ControlError::AnotherNonce));
    }
    Ok(Observation {
        seen: Controller::seen(&statement),
        current: statement.current(),
    })
}

pub fn report(
    socket: TcpStream,
    device: &SigningKey,
    running: &RunningSystem,
    snapshot: &Snapshot,
) -> Result<(), Error> {
    report_with(socket, device, || Ok((*running, snapshot.clone())))
}

pub fn report_with(
    socket: TcpStream,
    device: &SigningKey,
    sample: impl FnOnce() -> io::Result<(RunningSystem, Snapshot)>,
) -> Result<(), Error> {
    let mut channel = Channel::new(socket);
    if channel.take::<8>()? != *OBSERVE_HEADER {
        return Err(Error::Protocol);
    }
    let nonce = channel.take()?;
    channel.end()?;
    let signed = observation_reply(device, nonce, sample)?;
    channel.send(&signed)?;
    channel.finish()?;
    Ok(())
}

pub fn report_query(
    device: &SigningKey,
    query: [u8; 40],
    sample: impl FnOnce() -> io::Result<(RunningSystem, Snapshot)>,
) -> Result<[u8; SIGNED_STATEMENT_BYTES], Error> {
    if query[..8] != *OBSERVE_HEADER {
        return Err(Error::Protocol);
    }
    let mut nonce = [0; 32];
    nonce.copy_from_slice(&query[8..]);
    observation_reply(device, nonce, sample)
}

fn observation_reply(
    device: &SigningKey,
    nonce: [u8; 32],
    sample: impl FnOnce() -> io::Result<(RunningSystem, Snapshot)>,
) -> Result<[u8; SIGNED_STATEMENT_BYTES], Error> {
    let (running, snapshot) = sample().map_err(Error::Source)?;
    let (_, signed) = Statement::issue(device, &running, &snapshot, nonce, OBSERVE_CONTEXT)
        .map_err(Error::Confirmation)?;
    Ok(signed)
}
