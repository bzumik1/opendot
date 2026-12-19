use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use bootctl::confirm::{Nonce, SIGNATURE_BYTES, SIGNED_STATEMENT_BYTES};
use bootctl::control::Order;
use bootctl::identity::{BootId, BuildIdentity, hex, unhex};
use bootctl::slot::Slot;

use crate::registry::Transport;

pub const MAX_LINE: u64 = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    Silent,
    Refused(String),
}

#[derive(Clone, Debug)]
pub struct Link {
    transport: Transport,
    timeout: Duration,
}

pub fn read_line(stream: &UnixStream) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(stream.take(MAX_LINE)).read_line(&mut line)?;
    match line.strip_suffix('\n') {
        Some(l) => Ok(l.to_owned()),
        None => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

fn build_text(build: &BuildIdentity) -> String {
    format!(
        "{} {} {}",
        hex(&build.fit_sha256),
        build.system.bytes,
        hex(&build.system.sha256)
    )
}

fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
        .take(96)
        .collect()
}

impl Link {
    pub fn new(transport: Transport, timeout: Duration) -> Link {
        Link { transport, timeout }
    }

    fn exchange(&self, line: &str) -> io::Result<String> {
        let Transport::Simulation(socket) = &self.transport;
        let mut stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        stream.write_all(format!("{line}\n").as_bytes())?;
        stream.shutdown(Shutdown::Write)?;
        read_line(&stream)
    }

    fn call(&self, line: &str) -> Result<String, LinkError> {
        let answer = self.exchange(line).map_err(|_| LinkError::Silent)?;
        if let Some(reason) = answer.strip_prefix("refused ") {
            return Err(LinkError::Refused(plain(reason)));
        }
        match answer.strip_prefix("ok") {
            Some(rest) => Ok(rest.trim_start().to_owned()),
            None => Err(LinkError::Silent),
        }
    }

    fn number(&self, line: &str) -> Result<u32, LinkError> {
        self.call(line)?.parse().map_err(|_| LinkError::Silent)
    }

    pub fn statement(&self, nonce: &Nonce) -> Result<[u8; SIGNED_STATEMENT_BYTES], LinkError> {
        unhex(&self.call(&format!("statement {}", hex(nonce)))?).ok_or(LinkError::Silent)
    }

    pub fn confirm(&self, confirmation: &[u8; SIGNATURE_BYTES]) -> Result<(), LinkError> {
        self.call(&format!("confirm {}", hex(confirmation)))
            .map(drop)
    }

    pub fn install(
        &self,
        from: &BootId,
        slot: Slot,
        build: &BuildIdentity,
    ) -> Result<u32, LinkError> {
        self.number(&format!(
            "install {} {slot} {}",
            hex(from),
            build_text(build)
        ))
    }

    pub fn retained(
        &self,
        from: &BootId,
        slot: Slot,
        build: &BuildIdentity,
    ) -> Result<u32, LinkError> {
        self.number(&format!(
            "retained {} {slot} {}",
            hex(from),
            build_text(build)
        ))
    }

    pub fn try_slot(&self, order: &Order) -> Result<(), LinkError> {
        self.call(&format!(
            "try {} {} {} {}",
            hex(&order.from_boot),
            order.slot,
            order.seq,
            build_text(&order.build)
        ))
        .map(drop)
    }

    pub fn reboot(&self, from: &BootId) -> Result<(), LinkError> {
        self.call(&format!("reboot {}", hex(from))).map(drop)
    }
}
