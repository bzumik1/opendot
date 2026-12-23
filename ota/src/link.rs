use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bootctl::confirm::{Nonce, SIGNATURE_BYTES, SIGNED_STATEMENT_BYTES};
use bootctl::control::Order;
use bootctl::identity::{BootId, BuildIdentity, hex, unhex};
use bootctl::record::{SEQ_FIRST, SEQ_LAST};
use bootctl::slot::Slot;

use crate::approved::Package;
use crate::boot_ssh::Endpoint;
use crate::measure::Sources;
use crate::registry::Transport;

pub const MAX_LINE: u64 = 5120;
pub const READY: &str = "ready";
pub const DEVICE_HASH_TIMEOUT: Duration = Duration::from_secs(290);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    Silent,
    Refused(String),
    Uncertain(String),
}

#[derive(Clone, Debug)]
enum Route {
    Local(PathBuf),
    LabSsh(Arc<Endpoint>),
    Device(Arc<Endpoint>),
}

#[derive(Clone, Debug)]
pub struct Link {
    route: Route,
    timeout: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallError {
    NotStarted(String),
    Refused(String),
    Unknown,
}

pub fn read_line(stream: &UnixStream) -> io::Result<String> {
    next_line(&mut BufReader::new(stream))
}

pub fn next_line(from: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    from.take(MAX_LINE).read_line(&mut line)?;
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

pub(crate) fn bytes(text: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|pair| Some(unhex::<1>(std::str::from_utf8(pair).ok()?)?[0]))
        .collect()
}

pub(crate) fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
        .take(96)
        .collect()
}

pub(crate) fn sequence(text: &str) -> Option<u32> {
    let seq = text.parse().ok()?;
    let canonical = (SEQ_FIRST..=SEQ_LAST).contains(&seq) && seq.to_string() == text;
    canonical.then_some(seq)
}

impl Link {
    pub fn new(transport: Transport, timeout: Duration) -> Option<Link> {
        let Transport::Simulation(socket) = transport else {
            return None;
        };
        Some(Link {
            route: Route::Local(socket),
            timeout,
        })
    }

    pub(crate) fn device(endpoint: Arc<Endpoint>, timeout: Duration) -> Link {
        Link {
            route: Route::Device(endpoint),
            timeout,
        }
    }

    pub(crate) fn lab_ssh(endpoint: Arc<Endpoint>, timeout: Duration) -> Link {
        Link {
            route: Route::LabSsh(endpoint),
            timeout,
        }
    }

    fn hold(&self, request: &[u8]) -> Duration {
        let slow = [&b"try "[..], b"try-retained ", b"retained ", b"uboot-"];
        if slow.iter().any(|verb| request.starts_with(verb)) {
            DEVICE_HASH_TIMEOUT
        } else {
            self.timeout
        }
    }

    fn connect(&self) -> io::Result<UnixStream> {
        let Route::Local(socket) = &self.route else {
            return Err(io::Error::other("no local fallback for SSH control"));
        };
        let stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        Ok(stream)
    }

    fn exchange(&self, request: &[u8]) -> io::Result<String> {
        if let Route::LabSsh(remote) = &self.route {
            return remote.control(request, self.timeout);
        }
        if let Route::Device(remote) = &self.route {
            return remote.device_control(request, self.hold(request));
        }
        let mut stream = self.connect()?;
        match stream.write_all(request) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
            result => {
                result?;
                stream.shutdown(Shutdown::Write)?;
            }
        }
        read_line(&stream)
    }

    fn call(&self, line: &str) -> Result<String, LinkError> {
        self.ask(format!("{line}\n").as_bytes())
    }

    fn ask(&self, request: &[u8]) -> Result<String, LinkError> {
        let answer = self.exchange(request).map_err(|_| LinkError::Silent)?;
        Link::parse(&answer)
    }

    fn parse(answer: &str) -> Result<String, LinkError> {
        if let Some(reason) = answer.strip_prefix("refused ") {
            return Err(LinkError::Refused(plain(reason)));
        }
        if let Some(reason) = answer.strip_prefix("uncertain ") {
            return Err(LinkError::Uncertain(plain(reason)));
        }
        match answer.split_once(' ').unwrap_or((answer, "")) {
            ("ok", body) => Ok(body.to_owned()),
            _ => Err(LinkError::Silent),
        }
    }

    fn number(&self, line: &str) -> Result<u32, LinkError> {
        sequence(&self.call(line)?).ok_or(LinkError::Silent)
    }

    pub fn statement(&self, nonce: &Nonce) -> Result<[u8; SIGNED_STATEMENT_BYTES], LinkError> {
        unhex(&self.call(&format!("statement {}", hex(nonce)))?).ok_or(LinkError::Silent)
    }

    pub fn confirm(&self, confirmation: &[u8; SIGNATURE_BYTES]) -> Result<(), LinkError> {
        self.call(&format!("confirm {}", hex(confirmation)))
            .map(drop)
    }

    pub fn approve_device(&self, list: &[u8], sequence: u64) -> Result<(), LinkError> {
        let Route::Device(remote) = &self.route else {
            return Err(LinkError::Silent);
        };
        let answer = remote
            .device_approve(list, sequence, DEVICE_HASH_TIMEOUT)
            .map_err(|_| LinkError::Silent)?;
        Link::parse(&answer).map(drop)
    }

    pub fn approve(&self, list: &[u8]) -> Result<(), LinkError> {
        let line = format!("approve {}\n", list.len());
        self.ask(&[line.as_bytes(), list].concat()).map(drop)
    }

    pub fn install(
        &self,
        from: &BootId,
        slot: Slot,
        package: &Package,
        sources: &mut Sources,
    ) -> Result<u32, InstallError> {
        let unknown = |_| InstallError::Unknown;
        let mut stream = self.connect().map_err(unknown)?;
        let mut answers = BufReader::new(stream.try_clone().map_err(unknown)?);
        stream
            .write_all(format!("install {} {slot} {package}\n", hex(from)).as_bytes())
            .map_err(unknown)?;
        let first = next_line(&mut answers).map_err(unknown)?;
        if let Some(why) = first.strip_prefix("refused ") {
            return Err(InstallError::NotStarted(plain(why)));
        }
        if first != READY {
            return Err(InstallError::Unknown);
        }
        let _the_answer_decides = sources.send(package, &mut stream);
        let _closed_by_the_device = stream.shutdown(Shutdown::Write);
        let last = next_line(&mut answers).map_err(unknown)?;
        if let Some(why) = last.strip_prefix("refused ") {
            return Err(InstallError::Refused(plain(why)));
        }
        last.strip_prefix("ok ")
            .and_then(sequence)
            .ok_or(InstallError::Unknown)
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

    pub fn try_slot(&self, order: &Order, rollback: bool) -> Result<(), LinkError> {
        self.call(&format!(
            "{} {} {} {} {}",
            if rollback { "try-retained" } else { "try" },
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

    pub fn loader_statement(&self, nonce: &Nonce) -> Result<Vec<u8>, LinkError> {
        let answer = self.call(&format!("uboot-statement {}", hex(nonce)))?;
        bytes(&answer).ok_or(LinkError::Silent)
    }

    pub fn try_loader(&self, from: &BootId, slot: Slot, signed: &[u8]) -> Result<(), LinkError> {
        self.call(&format!("uboot-try {} {slot} {}", hex(from), hex(signed)))
            .map(drop)
    }

    pub fn confirm_loader(&self, confirmation: &[u8; SIGNATURE_BYTES]) -> Result<(), LinkError> {
        self.call(&format!("uboot-confirm {}", hex(confirmation)))
            .map(drop)
    }

    pub fn reach(&self, boot_id: &BootId) -> bool {
        match &self.route {
            Route::Local(_) => true,
            Route::LabSsh(remote) => remote.reach(boot_id, self.timeout).is_ok(),
            Route::Device(remote) => remote.device_reach(boot_id, self.timeout).is_ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::process;
    use std::thread;

    use bootctl::identity::SystemId;

    use super::*;

    fn retained(name: &str, answers: &[&str]) -> Vec<Result<u32, LinkError>> {
        let socket = env::temp_dir().join(format!("ota-link-{}-{name}", process::id()));
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        let link = Link::new(
            Transport::Simulation(socket.clone()),
            Duration::from_secs(5),
        )
        .unwrap();
        let build = BuildIdentity {
            fit_sha256: [1; 32],
            system: SystemId {
                bytes: 4096,
                sha256: [2; 32],
            },
        };
        let told = answers.iter().map(|answer| {
            thread::scope(|scope| {
                scope.spawn(|| {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream.read_to_end(&mut Vec::new()).unwrap();
                    stream.write_all(answer.as_bytes()).unwrap();
                });
                link.retained(&[3; 16], Slot::B, &build)
            })
        });
        let told = told.collect();
        fs::remove_file(&socket).unwrap();
        told
    }

    #[test]
    fn only_a_whole_ok_with_a_canonical_sequence_is_taken() {
        assert_eq!(
            retained("good", &["ok 1\n", "ok 4294967294\n"]),
            [Ok(1), Ok(SEQ_LAST)]
        );
        let bad = [
            "okay 5\n",
            "okay\n",
            "ok\n",
            "ok \n",
            "ok 0\n",
            "ok +5\n",
            "ok 05\n",
            "ok  5\n",
            "ok 5 \n",
            "ok 5",
            "ok 4294967295\n",
            "ok 4294967296\n",
        ];
        assert_eq!(
            retained("bad", &bad),
            [const { Err(LinkError::Silent) }; 12]
        );
        assert_eq!(
            retained("refused", &["refused busy\n"]),
            [Err(LinkError::Refused("busy".to_owned()))]
        );
    }
}
