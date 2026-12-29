use bootctl::confirm::{DeviceKey, SIGNATURE_BYTES, SigningKey};
use bootctl::identity::{BootId, hex};
use bootctl::uboot_bundle::{READY, receipt};
use bootctl::uboot_ota::MAX_STATEMENT;
use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt;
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

const LAB_CONTROL: &str = "/usr/bin/opendot-lab-control --stdio";
const DEVICE_CONTROL: &str = "/usr/bin/opendot-ota-control --stdio";

const LAST_WORDS: Duration = Duration::from_secs(1);
const MAX_SAID: u64 = 4096;

#[derive(Debug, PartialEq, Eq)]
pub enum InstallFailure {
    NotStarted(Option<String>),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageFailure {
    pub sent: bool,
    pub reason: Option<String>,
}

impl fmt::Display for InstallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallFailure::NotStarted(Some(why)) => {
                write!(f, "the installer refused before any data: {why}")
            }
            InstallFailure::NotStarted(None) => {
                f.write_str("the installer did not answer before any data")
            }
            InstallFailure::Unknown => f.write_str("the outcome of the install is unknown"),
        }
    }
}

impl std::error::Error for InstallFailure {}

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

    pub(crate) fn is_at(&self, host: Ipv4Addr, port: u16) -> bool {
        self.host == host && self.port == port
    }

    pub(crate) fn paired(&self, control: &Self) -> io::Result<bool> {
        Ok(control.host == self.host
            && control.port == self.port
            && control.user == self.user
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

    pub(crate) fn device_control(&self, request: &[u8], timeout: Duration) -> io::Result<String> {
        let verb = device_verb(request)?;
        let answer = self.exchange_with(DEVICE_CONTROL, request, timeout)?;
        control_reply(verb, &plain_ok(answer))
    }

    pub(crate) fn device_approve(
        &self,
        list: &[u8],
        sequence: u64,
        timeout: Duration,
    ) -> io::Result<String> {
        if list.is_empty() || list.len() > bootctl::approved::MAX_LIST_BYTES {
            return Err(invalid());
        }
        let request = [format!("approve {}\n", list.len()).as_bytes(), list].concat();
        let answer = self.exchange_with(DEVICE_CONTROL, &request, timeout)?;
        let reply = control_reply(b"approve", &plain_ok(answer))?;
        if reply.starts_with("ok") && reply != format!("ok {sequence}") {
            return Err(invalid());
        }
        Ok(reply)
    }

    pub(crate) fn device_reach(&self, boot_id: &BootId, timeout: Duration) -> io::Result<()> {
        let id = hex(boot_id);
        let request = format!("reach {id}\n");
        let answer = self.exchange_with(DEVICE_CONTROL, request.as_bytes(), timeout)?;
        reach_reply(&id, &answer)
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
        self.exchange_with(LAB_CONTROL, request, timeout)
    }

    fn exchange_with(
        &self,
        command: &str,
        request: &[u8],
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let deadline = Instant::now().checked_add(timeout).ok_or_else(invalid)?;
        self.session(command, deadline, |mut stream| {
            stream.write_all(request)?;
            stream.finish()?;
            let mut answer = Vec::new();
            stream
                .take(crate::link::MAX_LINE + 1)
                .read_to_end(&mut answer)?;
            Ok(answer)
        })
    }

    pub fn install(
        &self,
        prepared: crate::install_stream::Prepared,
    ) -> Result<u32, InstallFailure> {
        let started = Cell::new(false);
        let mut said = Vec::new();
        self.session_heard(
            "/usr/bin/opendot-ubi-install --receive",
            Instant::now() + Duration::from_secs(600),
            Some(&mut said),
            |stream| {
                let ready = prepared.start(stream, stream)?;
                started.set(true);
                ready.send(stream, stream, || stream.finish())
            },
        )
        .map_err(|_| {
            if started.get() {
                InstallFailure::Unknown
            } else {
                InstallFailure::NotStarted(installer_reason(&said))
            }
        })
    }

    pub fn install_loader(
        &self,
        signed: &[u8],
        image: &[u8],
        sha256: &[u8; 32],
    ) -> Result<(), StageFailure> {
        let started = Cell::new(false);
        let mut said = Vec::new();
        self.session_heard(
            "/usr/bin/opendot-ubi-install --receive",
            Instant::now() + Duration::from_secs(600),
            Some(&mut said),
            |stream| {
                send_loader(stream, stream, signed, image, sha256, &started, || {
                    stream.finish()
                })
            },
        )
        .map_err(|_| StageFailure {
            sent: started.get(),
            reason: installer_reason(&said),
        })
    }

    fn session<T>(
        &self,
        command: &str,
        deadline: Instant,
        exchange: impl FnOnce(&Channel) -> io::Result<T>,
    ) -> io::Result<T> {
        self.session_heard(command, deadline, None, exchange)
    }

    fn session_heard<T>(
        &self,
        command: &str,
        deadline: Instant,
        heard: Option<&mut Vec<u8>>,
        exchange: impl FnOnce(&Channel) -> io::Result<T>,
    ) -> io::Result<T> {
        if self.host_pin()? != self.known {
            return Err(invalid());
        }
        let (stream, peer) = UnixStream::pair()?;
        let mut child = self
            .ssh(command)
            .stdin(OwnedFd::from(peer.try_clone()?))
            .stdout(OwnedFd::from(peer))
            .stderr(if heard.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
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
            if heard.is_some() {
                let end = Instant::now() + LAST_WORDS;
                while Instant::now() < end && matches!(child.try_wait(), Ok(None)) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            if let (Some(heard), Some(errors)) = (heard, child.stderr.take()) {
                let _ = errors.take(MAX_SAID).read_to_end(heard);
            }
        }
        result
    }

    fn ssh(&self, command: &str) -> Command {
        let mut ssh = Command::new("/usr/bin/ssh");
        ssh.env_clear()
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
                "-oServerAliveInterval=15",
                "-oServerAliveCountMax=19",
                "-oPreferredAuthentications=publickey",
                "-i",
                "identity",
                "-l",
                &self.user,
                "-p",
                &self.port.to_string(),
                &self.host.to_string(),
            ])
            .arg(command);
        ssh
    }
}

fn installer_reason(said: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(said);
    let why = text
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("opendot-ubi-install: "))?;
    let why = crate::link::plain(&why.trim().replace(' ', "-"));
    (!why.is_empty()).then_some(why)
}

fn send_loader(
    mut output: impl Write,
    mut input: impl Read,
    signed: &[u8],
    image: &[u8],
    sha256: &[u8; 32],
    started: &Cell<bool>,
    finish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    output.write_all(signed)?;
    output.flush()?;
    let mut ready = [0; READY.len()];
    input.read_exact(&mut ready)?;
    if ready != READY {
        return Err(invalid());
    }
    started.set(true);
    output.write_all(image)?;
    output.flush()?;
    finish()?;
    let want = receipt(sha256);
    let mut answer = Vec::new();
    input.take(want.len() as u64 + 1).read_to_end(&mut answer)?;
    if answer != want.as_bytes() {
        return Err(invalid());
    }
    Ok(())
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
            b"uboot-statement" => crate::link::bytes(body)
                .is_some_and(|raw| (SIGNATURE_BYTES + 1..=MAX_STATEMENT).contains(&raw.len())),
            b"retained" => crate::link::sequence(body).is_some(),
            b"approve" => body
                .parse::<u64>()
                .is_ok_and(|seq| seq != 0 && seq.to_string() == body),
            b"try" | b"try-retained" | b"confirm" | b"reboot" | b"uboot-try" | b"uboot-confirm" => {
                body.is_empty()
            }
            _ => false,
        },
        _ => false,
    };
    valid.then(|| text.to_owned()).ok_or_else(invalid)
}

fn device_verb(request: &[u8]) -> io::Result<&[u8]> {
    let line = request.strip_suffix(b"\n").ok_or_else(invalid)?;
    let verb = line.split(|b| *b == b' ').next().ok_or_else(invalid)?;
    if request.len() > crate::link::MAX_LINE as usize
        || !line.iter().all(|b| matches!(b, b' '..=b'~'))
        || !matches!(
            verb,
            b"statement"
                | b"try"
                | b"try-retained"
                | b"confirm"
                | b"reboot"
                | b"retained"
                | b"uboot-statement"
                | b"uboot-try"
                | b"uboot-confirm"
        )
    {
        return Err(invalid());
    }
    Ok(verb)
}

fn plain_ok(answer: Vec<u8>) -> Vec<u8> {
    if answer == b"ok\n" {
        b"ok \n".to_vec()
    } else {
        answer
    }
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
    use super::*;
    use bootctl::confirm::SIGNED_STATEMENT_BYTES;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    const PIN: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    #[test]
    fn only_the_installers_last_line_becomes_a_reason() {
        assert_eq!(
            installer_reason(
                b"Warning: added\nopendot-ubi-install: installs are refused in this boot\n"
            )
            .as_deref(),
            Some("installs-are-refused-in-this-boot")
        );
        for quiet in [
            &b""[..],
            b"ssh: connect to host 192.0.2.7 port 22: Connection refused\n",
            b"opendot-ubi-install: \n",
            b"\xff\xfe",
        ] {
            assert_eq!(installer_reason(quiet), None);
        }
        let long = [&b"opendot-ubi-install: "[..], &[b'a'; 4000]].concat();
        assert_eq!(installer_reason(&long).unwrap().len(), 96);
    }

    fn endpoint(name: &str) -> Endpoint {
        let dir = std::env::temp_dir().join(format!("boot-ssh-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        for (file, text) in [
            ("identity", "key".to_owned()),
            ("known_hosts", format!("opendot ssh-ed25519 {PIN}\n")),
        ] {
            fs::write(dir.join(file), text).unwrap();
            fs::set_permissions(dir.join(file), fs::Permissions::from_mode(0o600)).unwrap();
        }
        Endpoint::address(dir, "root", "192.0.2.7", 22).unwrap()
    }

    #[test]
    fn a_device_route_may_leave_loopback_and_the_lab_route_may_not() {
        let remote = endpoint("route");
        assert!(!remote.is_loopback());
        let request = format!("reach {}\n", "ab".repeat(16));
        assert!(
            remote
                .control_exchange(request.as_bytes(), Duration::from_secs(1))
                .is_err()
        );
        fs::remove_dir_all(&remote.dir).unwrap();
    }

    #[test]
    fn a_silent_device_is_given_up_after_300_seconds() {
        let remote = endpoint("silent");
        let args: Vec<_> = remote
            .ssh("true")
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let host = args.iter().position(|arg| arg == "192.0.2.7").unwrap();
        for option in ["-oServerAliveInterval=15", "-oServerAliveCountMax=19"] {
            let (name, _) = option.split_once('=').unwrap();
            let first = args[..host].iter().find(|arg| arg.starts_with(name));
            assert_eq!(first.map(String::as_str), Some(option));
        }
        fs::remove_dir_all(&remote.dir).unwrap();
    }

    #[test]
    fn device_control_refuses_malformed_requests_before_any_connection() {
        let remote = endpoint("verbs");
        let long = format!("statement {}\n", "a".repeat(crate::link::MAX_LINE as usize));
        for bad in [
            "statement\n".replace('\n', ""),
            "approve 5\nabcde\n".to_owned(),
            "reach ab\n".to_owned(),
            "install a b c\n".to_owned(),
            "statement a\nstatement b\n".to_owned(),
            "statement a\r\n".to_owned(),
            "statement \u{e9}\n".to_owned(),
            long,
        ] {
            assert!(
                remote
                    .device_control(bad.as_bytes(), Duration::from_secs(1))
                    .is_err(),
                "{bad:?}"
            );
        }
        fs::remove_dir_all(&remote.dir).unwrap();
    }

    #[test]
    fn device_approve_refuses_an_empty_or_oversized_list() {
        let remote = endpoint("approve");
        let limit = bootctl::approved::MAX_LIST_BYTES;
        for list in [Vec::new(), vec![b'a'; limit + 1]] {
            assert!(
                remote
                    .device_approve(&list, 1, Duration::from_secs(1))
                    .is_err()
            );
        }
        fs::remove_dir_all(&remote.dir).unwrap();
    }

    #[test]
    fn approve_replies_carry_a_canonical_positive_sequence() {
        let reply = |body: &str| format!("ok {body}\n").into_bytes();
        for seq in ["1", "18446744073709551615"] {
            assert_eq!(
                control_reply(b"approve", &reply(seq)).unwrap(),
                format!("ok {seq}")
            );
        }
        for seq in ["0", "01", "+1", "-1", "1 ", "", "18446744073709551616"] {
            assert!(control_reply(b"approve", &reply(seq)).is_err(), "{seq:?}");
        }
        assert!(control_reply(b"approve", b"refused busy\n").is_ok());
        assert!(control_reply(b"approve", b"uncertain x\n").is_ok());
        assert_eq!(plain_ok(b"ok\n".to_vec()), b"ok \n");
        assert_eq!(plain_ok(b"ok 1\n".to_vec()), b"ok 1\n");
    }

    #[test]
    fn a_pair_needs_one_address_user_and_pin_but_two_identities() {
        let (a, b) = (endpoint("pair-a"), endpoint("pair-b"));
        assert!(!a.paired(&b).unwrap());
        fs::write(b.dir.join("identity"), "other").unwrap();
        assert!(a.paired(&b).unwrap());
        assert!(!a.paired(&a).unwrap());
        let moved = Endpoint::address(b.dir.clone(), "root", "192.0.2.7", 2222).unwrap();
        assert!(!a.paired(&moved).unwrap());
        let host = Endpoint::address(b.dir.clone(), "root", "192.0.2.8", 22).unwrap();
        assert!(!a.paired(&host).unwrap());
        let user = Endpoint::address(b.dir.clone(), "other", "192.0.2.7", 22).unwrap();
        assert!(!a.paired(&user).unwrap());
        fs::write(
            b.dir.join("known_hosts"),
            format!("opendot ssh-ed25519 {}\n", PIN.replace("AAAAI", "AAAAJ")),
        )
        .unwrap();
        let repinned = Endpoint::address(b.dir.clone(), "root", "192.0.2.7", 22).unwrap();
        assert!(!a.paired(&repinned).unwrap());
        for e in [a, b] {
            fs::remove_dir_all(&e.dir).unwrap();
        }
    }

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
    fn loader_replies_carry_a_bounded_statement_or_nothing() {
        let reply = |body: &str| format!("ok {body}\n").into_bytes();
        for bytes in [SIGNATURE_BYTES + 1, MAX_STATEMENT] {
            assert!(control_reply(b"uboot-statement", &reply(&"ab".repeat(bytes))).is_ok());
        }
        for bad in [
            "ab".repeat(SIGNATURE_BYTES),
            "ab".repeat(MAX_STATEMENT + 1),
            "ab".repeat(200) + "a",
            "AB".repeat(200),
            String::new(),
        ] {
            assert!(control_reply(b"uboot-statement", &reply(&bad)).is_err());
        }
        for verb in [&b"uboot-try"[..], b"uboot-confirm"] {
            assert!(control_reply(verb, b"ok \n").is_ok());
            assert!(control_reply(verb, b"ok 1\n").is_err());
        }
        for verb in ["uboot-statement", "uboot-try", "uboot-confirm"] {
            assert!(device_verb(format!("{verb} a\n").as_bytes()).is_ok());
        }
        assert!(device_verb(b"uboot-erase a\n").is_err());
    }

    #[test]
    fn a_loader_is_sent_only_after_ready_and_needs_its_own_receipt() {
        let sha256 = [7; 32];
        let send = |answers: Vec<u8>| {
            let started = Cell::new(false);
            let mut sent = Vec::new();
            let done = send_loader(
                &mut sent,
                &answers[..],
                b"manifest",
                b"image",
                &sha256,
                &started,
                || Ok(()),
            );
            (done.is_ok(), started.get(), sent)
        };
        let good = [READY, receipt(&sha256).as_bytes()].concat();
        assert_eq!(send(good.clone()), (true, true, b"manifestimage".to_vec()));
        assert_eq!(send(Vec::new()), (false, false, b"manifest".to_vec()));
        assert_eq!(
            send(vec![b'x'; READY.len()]),
            (false, false, b"manifest".to_vec())
        );
        for answers in [
            READY.to_vec(),
            [READY, receipt(&[8; 32]).as_bytes()].concat(),
            [&good[..], b"more"].concat(),
        ] {
            assert_eq!(send(answers), (false, true, b"manifestimage".to_vec()));
        }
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
