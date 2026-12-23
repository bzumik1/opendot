use std::fmt;
use std::hint::black_box;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::client::Config;
use crate::frame::{
    self, CLEAN_BYTES, FrameError, HEADER_BYTES, Kind, MICS_BYTES, REFERENCE_BYTES,
};
use crate::{CLEAN_SAMPLES, MICS_SAMPLES, REFERENCE_SAMPLES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    uid: u32,
    gid: u32,
}

impl Identity {
    pub const fn new(uid: u32, gid: u32) -> Option<Self> {
        if uid == 0 || gid == 0 || uid == u32::MAX || gid == u32::MAX {
            None
        } else {
            Some(Self { uid, gid })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Spawn(ErrorKind),
    Io(ErrorKind),
    Closed,
    Timeout,
    Frame(FrameError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Start(Cause),
    Process(Cause),
    Reset(Cause),
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(kind) => write!(f, "cannot start: {kind}"),
            Self::Io(kind) => write!(f, "socket error: {kind}"),
            Self::Closed => write!(f, "socket closed"),
            Self::Timeout => write!(f, "deadline passed"),
            Self::Frame(error) => write!(f, "invalid frame: {error}"),
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (step, cause) = match self {
            Self::Start(cause) => ("start", cause),
            Self::Process(cause) => ("audio", cause),
            Self::Reset(cause) => ("reset", cause),
        };
        write!(f, "{step}: {cause}")
    }
}

impl std::error::Error for Fault {}

impl From<FrameError> for Cause {
    fn from(error: FrameError) -> Self {
        Self::Frame(error)
    }
}

pub(crate) struct Retired {
    child: Child,
    started: Instant,
}

impl Retired {
    pub(crate) fn reap(mut self) -> (Option<ExitStatus>, Duration) {
        (self.child.wait().ok(), self.started.elapsed())
    }
}

pub(crate) struct Helper {
    child: Child,
    stream: UnixStream,
    started: Instant,
    sequence: u64,
    tx: Vec<u8>,
    rx: Vec<u8>,
}

fn wipe(bytes: &mut [u8]) {
    bytes.fill(0);
    black_box(bytes);
}

fn remaining(deadline: Instant) -> Result<Duration, Cause> {
    match deadline.checked_duration_since(Instant::now()) {
        Some(left) if !left.is_zero() => Ok(left),
        _ => Err(Cause::Timeout),
    }
}

fn retry(kind: ErrorKind) -> Result<(), Cause> {
    match kind {
        ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut => Ok(()),
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => Err(Cause::Closed),
        kind => Err(Cause::Io(kind)),
    }
}

fn send(mut stream: &UnixStream, mut bytes: &[u8], deadline: Instant) -> Result<(), Cause> {
    while !bytes.is_empty() {
        stream
            .set_write_timeout(Some(remaining(deadline)?))
            .map_err(|error| Cause::Io(error.kind()))?;
        match stream.write(bytes) {
            Ok(0) => return Err(Cause::Closed),
            Ok(sent) => bytes = bytes.get(sent..).unwrap_or_default(),
            Err(error) => retry(error.kind())?,
        }
    }
    Ok(())
}

fn receive(mut stream: &UnixStream, bytes: &mut [u8], deadline: Instant) -> Result<(), Cause> {
    let mut done = 0;
    while let Some(rest) = bytes.get_mut(done..).filter(|rest| !rest.is_empty()) {
        stream
            .set_read_timeout(Some(remaining(deadline)?))
            .map_err(|error| Cause::Io(error.kind()))?;
        match stream.read(rest) {
            Ok(0) => return Err(Cause::Closed),
            Ok(received) => done += received,
            Err(error) => retry(error.kind())?,
        }
    }
    Ok(())
}

fn append(tx: &mut Vec<u8>, kind: Kind, sequence: u64, samples: &[i32]) -> Result<(), Cause> {
    let start = tx.len();
    tx.extend_from_slice(&[0; HEADER_BYTES]);
    tx.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    let (head, payload) = tx
        .get_mut(start..)
        .and_then(|frame| frame.split_at_mut_checked(HEADER_BYTES))
        .ok_or(Cause::Io(ErrorKind::InvalidData))?;
    let header = frame::header(kind, sequence, payload).ok_or(Cause::Io(ErrorKind::InvalidData))?;
    head.copy_from_slice(&header);
    Ok(())
}

impl Helper {
    pub(crate) fn spawn(config: &Config) -> Result<Self, Cause> {
        let spawn = |error: std::io::Error| Cause::Spawn(error.kind());
        let (stream, theirs) = UnixStream::pair().map_err(spawn)?;
        let mut command = Command::new(&config.program);
        command
            .args(&config.args)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(Identity { uid, gid }) = config.identity {
            command.uid(uid).gid(gid);
        }
        let child = command.spawn().map_err(spawn)?;
        drop(command);
        Ok(Self {
            child,
            stream,
            started: Instant::now(),
            sequence: 0,
            tx: Vec::with_capacity(2 * HEADER_BYTES + REFERENCE_BYTES + MICS_BYTES),
            rx: vec![0; CLEAN_BYTES],
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    fn next(&mut self) -> u64 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }

    fn request(&mut self, kind: Kind, deadline: Instant) -> Result<(), Cause> {
        let sequence = self.next();
        self.tx.clear();
        append(&mut self.tx, kind, sequence, &[])?;
        send(&self.stream, &self.tx, deadline)
    }

    fn reply(&mut self, expected: Kind, deadline: Instant) -> Result<&[u8], Cause> {
        let mut head = [0; HEADER_BYTES];
        receive(&self.stream, &mut head, deadline)?;
        let length = frame::check_reply_header(&head, expected, self.sequence)?;
        let payload = self
            .rx
            .get_mut(..length)
            .ok_or(Cause::Io(ErrorKind::InvalidData))?;
        receive(&self.stream, payload, deadline)?;
        frame::check_payload(&head, payload)?;
        Ok(payload)
    }

    pub(crate) fn handshake(&mut self, deadline: Instant) -> Result<(), Cause> {
        self.request(Kind::Ping, deadline)?;
        self.reply(Kind::Pong, deadline).map(|_| ())
    }

    pub(crate) fn process(
        &mut self,
        mics: &[i32; MICS_SAMPLES],
        reference: Option<&[i32; REFERENCE_SAMPLES]>,
        out: &mut [i16; CLEAN_SAMPLES],
        deadline: Instant,
    ) -> Result<(), Cause> {
        self.tx.clear();
        if let Some(reference) = reference {
            let sequence = self.next();
            append(&mut self.tx, Kind::RefPcm, sequence, reference)?;
        }
        let sequence = self.next();
        append(&mut self.tx, Kind::AudioPcm, sequence, mics)?;
        send(&self.stream, &self.tx, deadline)?;
        let payload = self.reply(Kind::AudioPcm, deadline)?;
        let (samples, _) = payload.as_chunks::<2>();
        for (sample, bytes) in out.iter_mut().zip(samples) {
            *sample = i16::from_le_bytes(*bytes);
        }
        Ok(())
    }

    pub(crate) fn request_reset(&mut self, deadline: Instant) -> Result<(), Cause> {
        self.wipe();
        self.request(Kind::MuteReset, deadline)
    }

    pub(crate) fn finish_reset(&mut self, deadline: Instant) -> Result<(), Cause> {
        self.reply(Kind::MuteReset, deadline).map(|_| ())
    }

    fn wipe(&mut self) {
        self.tx.resize(self.tx.capacity(), 0);
        wipe(&mut self.tx);
        wipe(&mut self.rx);
    }

    pub(crate) fn retire(mut self) -> Retired {
        self.wipe();
        let _ = self.stream.shutdown(Shutdown::Both);
        let _ = self.child.kill();
        Retired {
            child: self.child,
            started: self.started,
        }
    }
}
