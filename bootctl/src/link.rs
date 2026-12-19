use std::fs;
use std::io::ErrorKind;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::time::{Duration, Instant};

use crate::confirm::fresh_nonce;
use crate::identity::hex;
use crate::supervisor::{Moment, SupervisorCheck, SupervisorLink, UPTIME_FILE, parse_uptime};

pub const SUPERVISOR_SOCKET: &str = "opendot/supervisor";

const MAX_REPLY_BYTES: usize = 4096;

#[derive(Debug)]
pub struct SupervisorSocket {
    name: String,
    asked: Option<UnixDatagram>,
}

impl Default for SupervisorSocket {
    fn default() -> Self {
        SupervisorSocket::named(SUPERVISOR_SOCKET)
    }
}

impl SupervisorSocket {
    pub fn named(name: &str) -> SupervisorSocket {
        SupervisorSocket {
            name: name.to_owned(),
            asked: None,
        }
    }

    fn connect(&self, own_name: &str) -> std::io::Result<UnixDatagram> {
        let socket = UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(own_name)?)?;
        socket.connect_addr(&SocketAddr::from_abstract_name(&self.name)?)?;
        socket.set_nonblocking(true)?;
        Ok(socket)
    }
}

impl SupervisorLink for SupervisorSocket {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        let text = fs::read_to_string(UPTIME_FILE).map_err(|_| SupervisorCheck::NoClock)?;
        Ok(Moment {
            uptime: parse_uptime(&text).ok_or(SupervisorCheck::NoClock)?,
            monotonic: Instant::now(),
        })
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        self.asked = None;
        let own = hex(&fresh_nonce().map_err(|_| SupervisorCheck::NoRandomness)?);
        let socket = self
            .connect(&format!("opendot/commit/{own}"))
            .map_err(|_| SupervisorCheck::Unreachable)?;
        match socket.send(request.as_bytes()) {
            Ok(n) if n == request.len() => {}
            _ => return Err(SupervisorCheck::Unreachable),
        }
        socket
            .set_nonblocking(false)
            .map_err(|_| SupervisorCheck::Unreachable)?;
        self.asked = Some(socket);
        Ok(())
    }

    fn answer(&mut self, timeout: Duration) -> Result<String, SupervisorCheck> {
        let socket = self.asked.take().ok_or(SupervisorCheck::NoReply)?;
        let end = Instant::now() + timeout;
        let mut reply = [0; MAX_REPLY_BYTES];
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(SupervisorCheck::NoReply);
            }
            socket
                .set_read_timeout(Some(left))
                .map_err(|_| SupervisorCheck::Unreachable)?;
            match socket.recv(&mut reply) {
                Ok(n) => {
                    return String::from_utf8(reply[..n].to_vec())
                        .map_err(|_| SupervisorCheck::MalformedReply);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(SupervisorCheck::NoReply);
                }
                Err(_) => return Err(SupervisorCheck::Unreachable),
            }
        }
    }
}
