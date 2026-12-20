use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

use crate::confirm::{
    DeviceKey, SIGNATURE_BYTES, SIGNED_STATEMENT_BYTES, SigningKey, VerifyingKey,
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
    channel.send(&[STOP])?;
    channel.finish()?;
    Ok(seen)
}

pub fn decide(
    socket: TcpStream,
    control: &mut Controller,
    device: &DeviceKey,
) -> Result<Reply, Error> {
    let mut channel = Channel::new(socket);
    let reply = channel.query(control, device, Controller::receive)?;
    match &reply {
        Reply::Confirm(signature) => {
            channel.send(&[CONFIRM])?;
            channel.send(signature)?;
        }
        _ => channel.send(&[STOP])?,
    }
    channel.finish()?;
    Ok(reply)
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
