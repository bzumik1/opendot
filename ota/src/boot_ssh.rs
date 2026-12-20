use bootctl::confirm::{DeviceKey, SigningKey};
use bootctl::identity::{BootId, hex};
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Endpoint {
    dir: PathBuf,
    user: String,
    host: Ipv4Addr,
    port: u16,
    known: Vec<u8>,
    attempts: Mutex<VecDeque<Instant>>,
}

fn invalid() -> io::Error {
    io::Error::other("invalid boot SSH configuration or reply")
}

struct Channel {
    stream: UnixStream,
    deadline: Instant,
}

impl Channel {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
    fn finish(&self) -> io::Result<()> {
        self.stream.shutdown(Shutdown::Write)
    }
}

impl Read for &Channel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        (&self.stream).read(buf)
    }
}

impl Write for &Channel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        (&self.stream).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&self.stream).flush()
    }
}

impl Endpoint {
    pub fn new(
        dir: PathBuf,
        user: &str,
        host: &str,
        port: u16,
        key: &DeviceKey,
    ) -> io::Result<Self> {
        let endpoint = Self::address(dir, user, host, port)?;
        endpoint.seed(key)?;
        Ok(endpoint)
    }

    pub fn address(dir: PathBuf, user: &str, host: &str, port: u16) -> io::Result<Self> {
        if !dir.is_absolute()
            || dir.canonicalize()? != dir
            || !user.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(invalid());
        }
        let mut endpoint = Self {
            dir,
            user: user.into(),
            host: host.parse().map_err(|_| invalid())?,
            port,
            known: Vec::new(),
            attempts: Mutex::default(),
        };
        endpoint.known = endpoint.host_pin()?;
        Ok(endpoint)
    }

    fn permissions(&self, names: &[&str]) -> io::Result<()> {
        let dir = self.dir.symlink_metadata()?;
        if !dir.is_dir() || dir.mode() & 0o7777 != 0o700 {
            return Err(invalid());
        }
        for name in names {
            let file = self.dir.join(name).symlink_metadata()?;
            if !file.is_file()
                || file.uid() != dir.uid()
                || file.mode() & 0o7777 != 0o600
                || file.nlink() != 1
                || !(1..=8192).contains(&file.len())
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn host_pin(&self) -> io::Result<Vec<u8>> {
        self.permissions(&["identity", "known_hosts"])?;
        let known = fs::read(self.dir.join("known_hosts"))?;
        let encoded = known
            .strip_prefix(b"opendot ssh-ed25519 ")
            .and_then(|s| s.strip_suffix(b"\n"))
            .ok_or_else(invalid)?;
        if encoded.len() != 68
            || !encoded
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        {
            return Err(invalid());
        }
        Ok(known)
    }

    fn seed(&self, key: &DeviceKey) -> io::Result<[u8; 32]> {
        self.permissions(&["boot.seed", "boot.pub"])?;
        let seed: [u8; 32] = fs::read(self.dir.join("boot.seed"))?
            .try_into()
            .map_err(|_| invalid())?;
        if SigningKey::from_bytes(&seed).verifying_key().to_bytes() != *key
            || fs::read(self.dir.join("boot.pub"))? != format!("{}\n", hex(key)).as_bytes()
        {
            return Err(invalid());
        }
        Ok(seed)
    }

    pub fn exchange(&self, key: &DeviceKey, query: [u8; 40]) -> io::Result<[u8; 320]> {
        let now = Instant::now();
        {
            let mut attempts = self.attempts.lock().map_err(|_| invalid())?;
            attempts.retain(|t| now.duration_since(*t) < Duration::from_secs(300));
            if attempts.len() >= 16 {
                return Err(invalid());
            }
            attempts.push_back(now);
        }
        let seed = self.seed(key)?;
        let command = format!(
            "/usr/bin/opendot-boot-observe --cannoli-read-only --query-stdin {}",
            hex(key)
        );
        self.run(
            command,
            &[&seed, &query],
            320,
            now + Duration::from_secs(14),
        )?
        .try_into()
        .map_err(|_| invalid())
    }

    pub fn verify_slot(
        dir: PathBuf,
        user: &str,
        host: &str,
        port: u16,
        slot: bootctl::Slot,
        approver: &bootctl::confirm::VerifyingKey,
        input: &[u8],
    ) -> io::Result<String> {
        let expected = bootctl::slot_check::SlotCheck::parse(slot, approver, input)?.reply();
        let endpoint = Self::address(dir, user, host, port)?;
        let command = format!(
            "/usr/bin/opendot-boot-observe --cannoli-read-only --verify-slot-stdin {slot} {}",
            hex(&approver.to_bytes())
        );
        let reply = endpoint.run(
            command,
            &[input],
            expected.len(),
            Instant::now() + Duration::from_secs(180),
        )?;
        if reply != expected.as_bytes() {
            return Err(invalid());
        }
        Ok(expected)
    }

    fn run(
        &self,
        command: String,
        input: &[&[u8]],
        length: usize,
        deadline: Instant,
    ) -> io::Result<Vec<u8>> {
        self.session(&command, deadline, |mut stream| {
            for part in input {
                stream.write_all(part)?;
            }
            stream.finish()?;
            let mut answer = Vec::new();
            stream.take(length as u64 + 1).read_to_end(&mut answer)?;
            if answer.len() != length {
                return Err(invalid());
            }
            Ok(answer)
        })
    }

    pub(crate) fn is_loopback(&self) -> bool {
        self.host == Ipv4Addr::LOCALHOST
    }

    pub(crate) fn separate_control(&self, control: &Self) -> io::Result<bool> {
        Ok(control.is_loopback()
            && control.port != self.port
            && control.known == self.known
            && control.dir != self.dir
            && fs::read(control.dir.join("identity"))? != fs::read(self.dir.join("identity"))?)
    }

    pub(crate) fn control(&self, request: &[u8], timeout: Duration) -> io::Result<String> {
        let line = request.strip_suffix(b"\n").ok_or_else(invalid)?;
        let verb = line.split(|b| *b == b' ').next().ok_or_else(invalid)?;
        if request.len() > crate::link::MAX_LINE as usize
            || !line.iter().all(|b| matches!(b, b' '..=b'~'))
            || !matches!(
                verb,
                b"statement" | b"try" | b"try-retained" | b"confirm" | b"reboot" | b"retained"
            )
        {
            return Err(invalid());
        }
        control_reply(verb, &self.control_exchange(request, timeout)?)
    }

    pub(crate) fn reach(&self, boot_id: &BootId, timeout: Duration) -> io::Result<()> {
        let id = hex(boot_id);
        let request = format!("reach {id}\n");
        reach_reply(&id, &self.control_exchange(request.as_bytes(), timeout)?)
    }

    fn control_exchange(&self, request: &[u8], timeout: Duration) -> io::Result<Vec<u8>> {
        if !self.is_loopback() {
            return Err(invalid());
        }
        let deadline = Instant::now().checked_add(timeout).ok_or_else(invalid)?;
        self.session(
            "/usr/bin/opendot-lab-control --stdio",
            deadline,
            |mut stream| {
                stream.write_all(request)?;
                stream.finish()?;
                let mut answer = Vec::new();
                stream
                    .take(crate::link::MAX_LINE + 1)
                    .read_to_end(&mut answer)?;
                Ok(answer)
            },
        )
    }

    pub fn install(&self, prepared: crate::install_stream::Prepared) -> io::Result<u32> {
        self.session(
            "/usr/bin/opendot-ubi-install --receive",
            Instant::now() + Duration::from_secs(600),
            |stream| prepared.send(stream, stream, || stream.finish()),
        )
    }

    fn session<T>(
        &self,
        command: &str,
        deadline: Instant,
        exchange: impl FnOnce(&Channel) -> io::Result<T>,
    ) -> io::Result<T> {
        if self.host_pin()? != self.known {
            return Err(invalid());
        }
        let (stream, peer) = UnixStream::pair()?;
        let mut child = Command::new("/usr/bin/ssh")
            .env_clear()
            .current_dir(&self.dir)
            .args([
                "-F",
                "/dev/null",
                "-T",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oHostKeyAlias=opendot",
                "-oUserKnownHostsFile=known_hosts",
                "-oGlobalKnownHostsFile=/dev/null",
                "-oUpdateHostKeys=no",
                "-oCheckHostIP=no",
                "-oHostKeyAlgorithms=ssh-ed25519",
                "-oIdentitiesOnly=yes",
                "-oIdentityAgent=none",
                "-oClearAllForwardings=yes",
                "-oConnectTimeout=5",
                "-oConnectionAttempts=1",
                "-oPreferredAuthentications=publickey",
                "-i",
                "identity",
                "-l",
                &self.user,
                "-p",
                &self.port.to_string(),
                &self.host.to_string(),
            ])
            .arg(command)
            .stdin(OwnedFd::from(peer.try_clone()?))
            .stdout(OwnedFd::from(peer))
            .stderr(Stdio::null())
            .spawn()?;
        let channel = Channel { stream, deadline };
        let result = (|| {
            let answer = exchange(&channel)?;
            loop {
                channel.remaining()?;
                if let Some(status) = child.try_wait()? {
                    return if status.success() {
                        Ok(answer)
                    } else {
                        Err(invalid())
                    };
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

fn control_reply(verb: &[u8], answer: &[u8]) -> io::Result<String> {
    let line = answer.strip_suffix(b"\n").ok_or_else(invalid)?;
    if answer.len() > crate::link::MAX_LINE as usize
        || !line.iter().all(|b| matches!(b, b' '..=b'~'))
    {
        return Err(invalid());
    }
    let text = std::str::from_utf8(line).map_err(|_| invalid())?;
    let (status, body) = text.split_once(' ').ok_or_else(invalid)?;
    let valid = match status {
        "refused" | "uncertain" => !body.is_empty() && body.trim() == body,
        "ok" => match verb {
            b"statement" => {
                bootctl::identity::unhex::<{ bootctl::confirm::SIGNED_STATEMENT_BYTES }>(body)
                    .is_some()
            }
            b"retained" => body
                .parse::<u32>()
                .is_ok_and(|seq| seq != 0 && seq != u32::MAX && seq.to_string() == body),
            b"try" | b"try-retained" | b"confirm" | b"reboot" => body.is_empty(),
            _ => false,
        },
        _ => false,
    };
    valid.then(|| text.to_owned()).ok_or_else(invalid)
}

fn reach_reply(id: &str, answer: &[u8]) -> io::Result<()> {
    if answer == format!("ok {id}\n").as_bytes() {
        Ok(())
    } else {
        Err(invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::{control_reply, reach_reply};
    use bootctl::confirm::SIGNED_STATEMENT_BYTES;

    #[test]
    fn control_requires_one_complete_reply() {
        for verb in ["try", "try-retained", "confirm", "reboot"] {
            let cmd = verb.as_bytes();
            assert_eq!(control_reply(cmd, b"ok \n").unwrap(), "ok ");
            for bad in [
                b"ok\n".as_slice(),
                b"ok ",
                b"ok \r\n",
                b"okay \n",
                b"ok 1\n",
                b"ok \nok \n",
                b"ok \nextra",
                b"refused \n",
                b"refused a\0b\n",
                b"uncertain a\nb\n",
            ] {
                assert!(control_reply(cmd, bad).is_err());
            }
        }
        for reason in ["refused busy", "uncertain reboot"] {
            let reply = format!("{reason}\n");
            assert_eq!(control_reply(b"try", reply.as_bytes()).unwrap(), reason);
        }
        let oversized = format!("refused {}\n", "a".repeat(crate::link::MAX_LINE as usize));
        assert!(control_reply(b"try", oversized.as_bytes()).is_err());
    }

    #[test]
    fn reach_requires_exact_lowercase_echo() {
        let id = "ab".repeat(16);
        let other = "cd".repeat(16);
        assert!(reach_reply(&id, format!("ok {id}\n").as_bytes()).is_ok());
        for bad in [
            format!("ok {id}"),
            format!("ok {id}\r\n"),
            format!("ok {id} \n"),
            format!("ok {id}\n\n"),
            format!("ok {id}\nok {id}\n"),
            format!("ok {}\n", id.to_uppercase()),
            format!("ok {}\n", &id[2..]),
            format!("ok {id}ef\n"),
            format!("ok {other}\n"),
            format!("okay {id}\n"),
            format!("reach {id}\n"),
            "ok \n".to_owned(),
            "refused busy\n".to_owned(),
            String::new(),
        ] {
            assert!(reach_reply(&id, bad.as_bytes()).is_err());
        }
    }

    #[test]
    fn control_checks_statement_and_retained_sequence_framing() {
        let reply = |body: &str| format!("ok {body}\n").into_bytes();
        let statement = "ab".repeat(SIGNED_STATEMENT_BYTES);
        assert!(control_reply(b"statement", &reply(&statement)).is_ok());
        assert!(control_reply(b"statement", &reply(&statement.to_uppercase())).is_err());
        assert!(control_reply(b"statement", &reply(&statement[2..])).is_err());
        for seq in ["1", "4294967294"] {
            assert!(control_reply(b"retained", &reply(seq)).is_ok());
        }
        for seq in ["0", "01", "+1", "-1", "4294967295", "4294967296", ""] {
            assert!(control_reply(b"retained", &reply(seq)).is_err());
        }
    }
}
