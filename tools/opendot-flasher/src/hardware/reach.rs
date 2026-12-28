use crate::api::{Outcome, Stop};
use crate::core::bytes::nonce;
use crate::core::simple::outside::{Answer, Login, Reach};
use std::fs;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const PROGRAM: &str = "/usr/bin/ssh";
const ALIAS: &str = "opendot-echo";
const PIN: &str = "known_hosts";
const KEY: &str = "login";
const TIMEOUT: Duration = Duration::from_secs(12);
const OUTPUT_LIMIT: usize = 4096;
const ERROR_LIMIT: usize = 8192;
const OWN_FAILURE: i32 = 255;

struct Finished {
    code: i32,
    out: Vec<u8>,
    err: Vec<u8>,
}

enum Heard {
    Ran(String),
    WrongKey,
    NotReached,
    Unknown,
}

pub struct SshReach {
    program: PathBuf,
    timeout: Duration,
    limit: usize,
}

impl Default for SshReach {
    fn default() -> Self {
        Self::with(PathBuf::from(PROGRAM), TIMEOUT, OUTPUT_LIMIT)
    }
}

fn unusable_key() -> Stop {
    Stop::new("E_KEYS", "The login key for the Echo cannot be used.")
}

fn no_program() -> Stop {
    Stop::new(
        "E_LINK",
        "The program that asks the Echo cannot be started.",
    )
}

fn valid_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        })
}

fn pin_line(host_key: &[u8]) -> Outcome<String> {
    let text = std::str::from_utf8(host_key).map_err(|_| unusable_key())?;
    let line = text.strip_suffix('\n').unwrap_or(text);
    let body = line.strip_prefix("ssh-ed25519 ").ok_or_else(unusable_key)?;
    let sound = body.len() == 68
        && body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'));
    if !sound {
        return Err(unusable_key());
    }
    Ok(format!("{ALIAS} {line}\n"))
}

struct Workplace(PathBuf);

impl Workplace {
    fn new(pin: &str, key: &[u8]) -> Outcome<Workplace> {
        let path = std::env::temp_dir().join(format!("opendot-reach-{}", nonce()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| unusable_key())?;
        let made = Workplace(path);
        made.put(PIN, pin.as_bytes())?;
        made.put(KEY, key)?;
        Ok(made)
    }

    fn put(&self, name: &str, data: &[u8]) -> Outcome<()> {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.0.join(name))
            .and_then(|mut file| file.write_all(data))
            .map_err(|_| unusable_key())
    }
}

impl Drop for Workplace {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join(PIN));
        let _ = fs::remove_file(self.0.join(KEY));
        let _ = fs::remove_dir(&self.0);
    }
}

fn arguments(name: &str, command: &str) -> Vec<String> {
    let mut out: Vec<String> = ["-F", "/dev/null", "-nT", "-i", KEY]
        .map(str::to_owned)
        .to_vec();
    for option in [
        "BatchMode=yes".to_owned(),
        "ConnectTimeout=5".to_owned(),
        "PreferredAuthentications=publickey".to_owned(),
        "IdentitiesOnly=yes".to_owned(),
        "IdentityAgent=none".to_owned(),
        "ClearAllForwardings=yes".to_owned(),
        "StrictHostKeyChecking=yes".to_owned(),
        "UpdateHostKeys=no".to_owned(),
        "GlobalKnownHostsFile=/dev/null".to_owned(),
        format!("UserKnownHostsFile={PIN}"),
        "HostKeyAlgorithms=ssh-ed25519".to_owned(),
        format!("HostKeyAlias={ALIAS}"),
    ] {
        out.push("-o".to_owned());
        out.push(option);
    }
    out.push(format!("root@{name}"));
    out.push(command.to_owned());
    out
}

fn take(source: &mut impl Read, into: &mut Vec<u8>, keep: usize) -> bool {
    let mut block = [0u8; 4096];
    match source.read(&mut block) {
        Ok(0) | Err(_) => false,
        Ok(count) => {
            let room = keep.saturating_sub(into.len());
            into.extend_from_slice(&block[..count.min(room)]);
            true
        }
    }
}

fn collect(child: &mut Child, timeout: Duration, limit: usize) -> Option<Finished> {
    let deadline = Instant::now() + timeout;
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let (mut out_open, mut err_open) = (true, true);
    while out_open || err_open {
        let left = deadline.checked_duration_since(Instant::now())?;
        let mut waiting = [
            libc::pollfd {
                fd: if out_open { stdout.as_raw_fd() } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if err_open { stderr.as_raw_fd() } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let millis = i32::try_from(left.as_millis()).unwrap_or(i32::MAX).max(1);
        if unsafe { libc::poll(waiting.as_mut_ptr(), 2, millis) } < 0 {
            continue;
        }
        if waiting[0].revents != 0 {
            out_open = take(&mut stdout, &mut out, limit + 1);
            if out.len() > limit {
                return None;
            }
        }
        if waiting[1].revents != 0 {
            err_open = take(&mut stderr, &mut err, ERROR_LIMIT);
        }
    }
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some(Finished {
                code: status.code()?,
                out,
                err,
            });
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn judge(finished: Finished) -> Heard {
    if finished.code == 0 {
        return match String::from_utf8(finished.out) {
            Ok(text) => Heard::Ran(text),
            Err(_) => Heard::Unknown,
        };
    }
    if finished.code != OWN_FAILURE || !finished.out.is_empty() {
        return Heard::Unknown;
    }
    let errors = String::from_utf8_lossy(&finished.err);
    let mut lines = errors.lines().map(|line| line.trim_end_matches('\r'));
    if lines.clone().any(|line| {
        line == "Host key verification failed."
            || line.starts_with("Unable to negotiate with ")
                && line.contains("no matching host key type found")
    }) {
        return Heard::WrongKey;
    }
    if lines.any(|line| {
        line.starts_with("ssh: Could not resolve hostname ")
            || line.starts_with("ssh: connect to host ")
    }) {
        return Heard::NotReached;
    }
    Heard::Unknown
}

fn single_line(text: &str) -> Option<String> {
    let line = text.strip_suffix('\n').unwrap_or(text);
    let line = line.strip_suffix('\r').unwrap_or(line);
    (!line.is_empty() && !line.contains(['\n', '\r'])).then(|| line.to_owned())
}

impl SshReach {
    pub fn with(program: PathBuf, timeout: Duration, limit: usize) -> Self {
        Self {
            program,
            timeout,
            limit,
        }
    }

    fn ask(&self, place: &Workplace, args: &[String]) -> Outcome<Heard> {
        let mut child = Command::new(&self.program)
            .args(args)
            .current_dir(&place.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|_| no_program())?;
        let finished = collect(&mut child, self.timeout, self.limit);
        if !matches!(child.try_wait(), Ok(Some(_))) {
            if let Ok(group) = i32::try_from(child.id()) {
                unsafe { libc::killpg(group, libc::SIGKILL) };
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        Ok(finished.map_or(Heard::Unknown, judge))
    }

    fn each(
        &self,
        login: &Login,
        command: &str,
        mut heard: impl FnMut(Heard) -> Option<Answer>,
    ) -> Outcome<Option<Answer>> {
        if login.names.is_empty() || !login.names.iter().all(|name| valid_name(name)) {
            return Err(Stop::new("E_ARGS", "The name of the Echo is not usable."));
        }
        if login.key.is_empty() {
            return Err(unusable_key());
        }
        let place = Workplace::new(&pin_line(&login.host_key)?, &login.key)?;
        for name in &login.names {
            let answer = heard(self.ask(&place, &arguments(name, command))?);
            if answer.is_some() {
                return Ok(answer);
            }
        }
        Ok(None)
    }
}

impl Reach for SshReach {
    fn report(&self, login: &Login, command: &str) -> Outcome<Answer> {
        let mut wrong = false;
        let answer = self.each(login, command, |heard| match heard {
            Heard::Ran(text) => single_line(&text).map(Answer::Line),
            Heard::WrongKey => {
                wrong = true;
                None
            }
            Heard::NotReached | Heard::Unknown => None,
        })?;
        Ok(answer.unwrap_or(if wrong {
            Answer::WrongKey
        } else {
            Answer::Silent
        }))
    }

    fn send(&self, login: &Login, command: &str) -> Outcome<Answer> {
        let mut wrong = false;
        let answer = self.each(login, command, |heard| match heard {
            Heard::Ran(_) => Some(Answer::Line(String::new())),
            Heard::WrongKey => {
                wrong = true;
                None
            }
            Heard::NotReached => None,
            Heard::Unknown => Some(Answer::Silent),
        })?;
        Ok(answer.unwrap_or(if wrong {
            Answer::WrongKey
        } else {
            Answer::Silent
        }))
    }
}
