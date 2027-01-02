use crate::api::{Outcome, Port, Stop};
use crate::core::bytes::{nonce, sha};
use crate::core::plan::Plan;
use crate::core::stop::link_lost;
use crate::core::store::{READ_LIMIT, Source, prefix_digest};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::collections::VecDeque;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const HELPER: &str = include_str!("../../../../web-flasher/shared/od1.sh");
const DATA_CHARS: usize = 508;
const INFO_LINES: usize = 64;
const NOISE_LINES: usize = 65536;
const NOISE_BYTES: usize = 1048576;
const JOB_STATES: [&str; 4] = ["none", "running", "done", "lost"];

#[derive(Clone, Debug)]
pub struct Hello {
    pub boot: String,
    pub memory: u64,
    pub flash: String,
    pub attached: bool,
    pub rolling: Option<String>,
    pub job: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mtd {
    pub index: u32,
    pub size: u64,
    pub erase: u64,
    pub write: u64,
    pub oob: u64,
    pub flags: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct JobResult {
    pub code: Option<i32>,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Tuning {
    pub root: String,
    pub idle: Duration,
    pub poll: Duration,
    pub stall: Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            root: String::new(),
            idle: Duration::from_secs(30),
            poll: Duration::from_millis(500),
            stall: Duration::from_secs(900),
        }
    }
}

pub struct NandRead {
    pub size: u64,
    pub sha256: String,
    pub ecc: Vec<u64>,
}

pub struct Presaved {
    pub size: u64,
    pub sha256: String,
    pub ota: bool,
    pub mac: Option<String>,
}

pub struct Od1 {
    port: Box<dyn Port>,
    tuning: Tuning,
    plan: Arc<Plan>,
    lines: VecDeque<String>,
    partial: Vec<u8>,
    lost: bool,
    dir: String,
}

struct Pending {
    mark: String,
    name: String,
    idle: Option<Duration>,
}

fn decimal(text: &str) -> Option<u64> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

fn damaged() -> Stop {
    Stop::new("E_HASH", "The Echo sent a damaged answer.")
}

fn silent() -> Stop {
    Stop::new("E_TIMEOUT", "The Echo did not answer in time.")
}

fn stalled() -> Stop {
    Stop::new(
        "E_TIMEOUT",
        "The Echo has reported no progress for a long time.",
    )
}

fn number(word: Option<&String>) -> Outcome<u64> {
    word.and_then(|word| word.parse().ok()).ok_or_else(damaged)
}

fn hex_offset(word: Option<&String>) -> Outcome<u64> {
    word.and_then(|word| word.strip_prefix("0x"))
        .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        .ok_or_else(damaged)
}

fn latin(raw: &[u8]) -> String {
    if raw.is_ascii() {
        return String::from_utf8_lossy(raw).into_owned();
    }
    raw.iter().map(|b| *b as char).collect()
}

impl Od1 {
    pub fn new(port: Box<dyn Port>, plan: Arc<Plan>, tuning: Tuning) -> Od1 {
        let dir = format!("{}/run/od1", tuning.root);
        Od1 {
            port,
            tuning,
            plan,
            lines: VecDeque::new(),
            partial: Vec::new(),
            lost: false,
            dir,
        }
    }

    pub fn is_lost(&self) -> bool {
        self.lost
    }

    fn take(&mut self, data: &[u8]) {
        for piece in data.split_inclusive(|b| *b == b'\r' || *b == b'\n') {
            let (body, ended) = match piece.last() {
                Some(b'\r' | b'\n') => (&piece[..piece.len() - 1], true),
                _ => (piece, false),
            };
            self.partial.extend_from_slice(body);
            if ended && !self.partial.is_empty() {
                self.lines.push_back(latin(&self.partial));
                self.partial.clear();
            }
        }
        if self.partial.len() > 4096 {
            let cut = self.partial.len() - 4096;
            self.partial.drain(..cut);
        }
    }

    fn line(&mut self, idle: Option<Duration>) -> Outcome<String> {
        let idle = idle.unwrap_or(self.tuning.idle);
        let mut buffer = vec![0u8; 16384];
        let mut received = 0;
        loop {
            if let Some(next) = self.lines.pop_front() {
                return Ok(next);
            }
            if self.lost {
                return Err(link_lost());
            }
            if received > NOISE_BYTES {
                return Err(silent());
            }
            match self.port.receive(&mut buffer, idle) {
                Err(_) => {
                    self.lost = true;
                    return Err(link_lost());
                }
                Ok(0) => return Err(silent()),
                Ok(count) => {
                    received += count;
                    self.take(&buffer[..count]);
                }
            }
        }
    }

    fn send(&mut self, data: &[u8]) -> Outcome<()> {
        if self.lost {
            return Err(link_lost());
        }
        if self.port.send(data).is_err() {
            self.lost = true;
            return Err(link_lost());
        }
        Ok(())
    }

    fn type_line(&mut self, command: &str) -> Outcome<()> {
        let limit = self.plan.limits.line_bytes;
        if command.len() >= limit || command.bytes().any(|b| !(0x20..=0x7e).contains(&b)) {
            return Err(Stop::new(
                "E_LINE",
                format!(
                    "A command line for the Echo has {} bytes, the limit is {limit}.",
                    command.len() + 1
                ),
            ));
        }
        self.send(format!("{command}\n").as_bytes())
    }

    fn until(&mut self, marker: &str, idle: Option<Duration>) -> Outcome<String> {
        for _ in 0..=NOISE_LINES {
            let line = self.line(idle)?;
            if let Some(at) = line.find(marker) {
                return Ok(line[at + marker.len()..].to_owned());
            }
        }
        Err(silent())
    }

    pub fn sync(&mut self) -> Outcome<()> {
        let mut attempt = 0;
        loop {
            let mark = nonce();
            self.send(&[3, 10])?;
            sleep(Duration::from_millis(100));
            self.type_line(&format!("echo OD1B''{mark}"))?;
            match self.until(&format!("OD1B{mark}"), Some(Duration::from_secs(3))) {
                Ok(_) => return Ok(()),
                Err(error) if error.code == "E_TIMEOUT" => {
                    if attempt >= self.plan.limits.retries {
                        return Err(Stop::new(
                            "E_SHELL",
                            "The Echo does not answer on this port. Is the flasher running and is it the right port?",
                        ));
                    }
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn ack(&mut self, command: &str) -> Outcome<String> {
        let mark = nonce();
        self.type_line(&format!("{command}; echo OD1C''{mark}.$?"))?;
        self.until(&format!("OD1C{mark}."), None)
    }

    pub fn probe(&mut self) -> Outcome<()> {
        self.sync()?;
        let mark = nonce();
        self.type_line(&format!(
            "echo OD1P''{mark}.$(command -v nanddump >/dev/null 2>&1 && t=$(command -v opendot-flash) && busybox sha256sum < \"$t\" | busybox cut -c1-64)"
        ))?;
        let reply = self.until(&format!("OD1P{mark}."), None)?;
        let known = reply
            .get(..64)
            .is_some_and(|sum| self.plan.flash_tools.iter().any(|tool| tool == sum));
        if !known {
            return Err(Stop::new(
                "E_TOOL",
                "What answers on the cable is not the installer system that this program knows.",
            ));
        }
        Ok(())
    }

    pub fn log_holds(&mut self, text: &str) -> Outcome<bool> {
        if !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b','))
        {
            return Err(Stop::new(
                "E_ARGS",
                "A command holds an unexpected character.",
            ));
        }
        for _ in 0..=self.plan.limits.retries {
            let mark = nonce();
            self.type_line(&format!(
                "echo OD1W''{mark}.$(busybox dmesg 2>/dev/null | busybox grep -c '{text}')"
            ))?;
            let reply = self.until(&format!("OD1W{mark}."), None)?;
            if let Some(count) = decimal(reply.trim()) {
                return Ok(count > 0);
            }
        }
        Err(damaged())
    }

    pub fn start(&mut self) -> Outcome<Hello> {
        self.sync()?;
        self.ack("busybox stty sane -echo; busybox stty echo")?;
        let wanted = sha(HELPER.as_bytes());
        let file = format!("{}/od1.sh", self.dir);
        let mut attempt = 0;
        loop {
            let mark = nonce();
            self.type_line(&format!(
                "echo OD1S''{mark}.$(busybox sha256sum < {file} 2>/dev/null | busybox cut -c1-64)"
            ))?;
            if self
                .until(&format!("OD1S{mark}."), None)?
                .starts_with(&wanted)
            {
                break;
            }
            if attempt >= self.plan.limits.retries {
                return Err(Stop::new(
                    "E_HASH",
                    "The helper could not be copied to the Echo without errors.",
                ));
            }
            attempt += 1;
            self.ack(&format!("mkdir -p {} && : > {file}.b64", self.dir))?;
            let body = STANDARD.encode(HELPER.as_bytes());
            for part in body.as_bytes().chunks(360) {
                let part = std::str::from_utf8(part).expect("base64 is ascii");
                self.ack(&format!("printf %s {part} >> {file}.b64"))?;
            }
            self.ack(&format!(
                "busybox base64 -d {file}.b64 > {file}; rm -f {file}.b64"
            ))?;
        }
        let hello = self.hello()?;
        if !self.plan.flash_tools.contains(&hello.flash) {
            return Err(Stop::new(
                "E_TOOL",
                "The flasher on the Echo has another version of opendot-flash than this program knows.",
            ));
        }
        Ok(hello)
    }

    fn request(&mut self, words: &[String], idle: Option<Duration>) -> Outcome<Pending> {
        let mark = nonce();
        if words.iter().any(|word| {
            word.is_empty()
                || !word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-'))
        }) {
            return Err(Stop::new(
                "E_ARGS",
                "A command holds an unexpected character.",
            ));
        }
        let joined = words.join(" ");
        self.type_line(&format!(
            "sh {}/od1.sh {mark} {} {joined}",
            self.dir,
            &sha(joined.as_bytes())[..8]
        ))?;
        Ok(Pending {
            mark,
            name: words[0].clone(),
            idle,
        })
    }

    fn next(&mut self, pending: &Pending) -> Outcome<Vec<String>> {
        let rest = self.until(&format!("OD1 {} ", pending.mark), pending.idle)?;
        let reply: Vec<String> = rest.split(' ').map(str::to_owned).collect();
        if reply[0] == "ERR" {
            let code = reply
                .get(1)
                .cloned()
                .unwrap_or_else(|| "E_UNKNOWN".to_owned());
            return Err(Stop::new(
                &code,
                format!(
                    "The Echo refused \"{}\": {}",
                    pending.name,
                    reply[1..].join(" ")
                ),
            ));
        }
        Ok(reply)
    }

    fn ask(&mut self, words: &[&str], idle: Option<Duration>) -> Outcome<Vec<String>> {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        let pending = self.request(&words, idle)?;
        self.next(&pending)
    }

    fn retry<T>(&mut self, mut work: impl FnMut(&mut Od1) -> Outcome<T>) -> Outcome<T> {
        let mut attempt = 1;
        loop {
            match work(self) {
                Ok(value) => return Ok(value),
                Err(error) => {
                    let again = matches!(error.code.as_str(), "E_HASH" | "E_LINE" | "E_TIMEOUT");
                    if attempt >= self.plan.limits.retries || !again {
                        return Err(error);
                    }
                    self.sync()?;
                }
            }
            attempt += 1;
        }
    }

    pub fn hello(&mut self) -> Outcome<Hello> {
        self.retry(|od| {
            let reply = od.ask(&["hello"], None)?;
            let get = |name: &str| -> Outcome<String> {
                reply[1..]
                    .iter()
                    .filter_map(|word| word.split_once('='))
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_owned())
                    .ok_or_else(damaged)
            };
            let boot = get("boot")?;
            let job = get("job")?;
            let boot_ok = boot.len() == 36
                && boot
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'));
            if !boot_ok || !JOB_STATES.contains(&job.as_str()) {
                return Err(damaged());
            }
            let rolling = get("rolling")?;
            Ok(Hello {
                boot,
                memory: get("mem")?.parse().unwrap_or(0),
                flash: get("flash")?,
                attached: get("attached")? == "1",
                rolling: if rolling == "none" {
                    None
                } else {
                    Some(rolling.replace('+', " "))
                },
                job,
            })
        })
    }

    pub fn mtds(&mut self) -> Outcome<Vec<Mtd>> {
        self.retry(|od| {
            let pending = od.request(&["mtd".to_owned()], None)?;
            let mut out = Vec::new();
            loop {
                let reply = od.next(&pending)?;
                if reply[0] == "OK" {
                    break;
                }
                if out.len() >= INFO_LINES {
                    return Err(damaged());
                }
                out.push(Mtd {
                    index: u32::try_from(number(reply.get(1))?).map_err(|_| damaged())?,
                    size: number(reply.get(2))?,
                    erase: number(reply.get(3))?,
                    write: number(reply.get(4))?,
                    oob: number(reply.get(5))?,
                    flags: reply.get(6).cloned().unwrap_or_default(),
                    name: reply.get(7).cloned().unwrap_or_default(),
                });
            }
            out.sort_by_key(|mtd| mtd.index);
            Ok(out)
        })
    }

    pub fn stat(&mut self, file: &str, length: Option<u64>) -> Outcome<Option<(u64, String)>> {
        let result = self.retry(|od| {
            let length = length.map(|value| value.to_string());
            let mut words = vec!["stat", file];
            if let Some(length) = &length {
                words.push(length);
            }
            let reply = od.ask(&words, Some(Duration::from_secs(120)))?;
            Ok((
                number(reply.get(1))?,
                reply.get(2).cloned().unwrap_or_default(),
            ))
        });
        match result {
            Ok(found) => Ok(Some(found)),
            Err(error) if error.code == "E_NOFILE" => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn remove(&mut self, file: &str) -> Outcome<()> {
        self.retry(|od| od.ask(&["rm", file], None).map(|_| ()))
    }

    fn put_chunk(&mut self, file: &str, offset: u64, data: &[u8]) -> Outcome<()> {
        let words = [
            "put".to_owned(),
            file.to_owned(),
            offset.to_string(),
            data.len().to_string(),
            sha(data),
        ];
        let pending = self.request(&words, None)?;
        if self.next(&pending)?[0] != "READY" {
            return Err(damaged());
        }
        let body = STANDARD.encode(data);
        let mut block = String::new();
        for part in body.as_bytes().chunks(DATA_CHARS) {
            block.push(':');
            block.push_str(std::str::from_utf8(part).expect("base64 is ascii"));
            block.push('\n');
            if block.len() > 16000 {
                self.send(block.as_bytes())?;
                block.clear();
            }
        }
        block.push_str(".\n");
        self.send(block.as_bytes())?;
        let reply = self.next(&pending)?;
        if number(reply.get(1))? != offset + data.len() as u64 {
            return Err(damaged());
        }
        Ok(())
    }

    pub fn put(
        &mut self,
        file: &str,
        source: &dyn Source,
        progress: &mut dyn FnMut(u64),
    ) -> Outcome<String> {
        let size = source.size();
        let whole = prefix_digest(source, size)?;
        let chunk = self.plan.limits.put_chunk as u64;
        for round in 1.. {
            let mut at = match self.stat(file, None)? {
                None => 0,
                Some((present, sum))
                    if present <= size && sum == prefix_digest(source, present)? =>
                {
                    present
                }
                Some(_) => {
                    self.remove(file)?;
                    0
                }
            };
            while at < size {
                let offset = at;
                let data = source.read(offset, chunk.min(size - offset) as usize)?;
                let end = offset + data.len() as u64;
                at = self.retry(|od| {
                    match od.put_chunk(file, offset, &data) {
                        Ok(()) => {}
                        Err(error) => {
                            let have = if error.code == "E_OFFSET" {
                                error
                                    .text
                                    .rsplit(' ')
                                    .next()
                                    .and_then(|w| w.parse::<u64>().ok())
                            } else {
                                None
                            };
                            if have != Some(end) {
                                return Err(error);
                            }
                        }
                    }
                    Ok(end)
                })?;
                progress(at);
            }
            if self.stat(file, None)?.map(|(_, sum)| sum) == Some(whole.clone()) {
                return Ok(whole);
            }
            if round >= self.plan.limits.retries {
                return Err(Stop::new(
                    "E_HASH",
                    "A file could not be copied to the Echo without errors.",
                ));
            }
            self.remove(file)?;
        }
        unreachable!()
    }

    pub fn get(
        &mut self,
        file: &str,
        size: u64,
        sha256: &str,
        progress: &mut dyn FnMut(u64),
    ) -> Outcome<Vec<u8>> {
        let chunk = self.plan.limits.get_chunk as u64;
        if size > READ_LIMIT {
            return Err(Stop::new(
                "E_SIZE",
                "The file on the Echo is larger than the program can save.",
            ));
        }
        for round in 1.. {
            let mut out = Vec::new();
            while (out.len() as u64) < size {
                let offset = out.len() as u64;
                let length = chunk.min(size - offset);
                let data = self.retry(|od| {
                    let words = [
                        "get".to_owned(),
                        file.to_owned(),
                        offset.to_string(),
                        length.to_string(),
                    ];
                    let pending = od.request(&words, Some(Duration::from_secs(60)))?;
                    let head = od.next(&pending)?;
                    if head[0] != "DATA" {
                        return Err(damaged());
                    }
                    let sum = head.get(2).cloned().unwrap_or_default();
                    let broken = || Stop::new("E_HASH", "Data from the Echo was damaged.");
                    let end = format!("OD1 {} ", pending.mark);
                    let mut body = String::new();
                    loop {
                        let line = od.line(None)?;
                        if line.contains(&end) {
                            break;
                        }
                        let trimmed = line.trim_end_matches('=');
                        let good = !trimmed.is_empty()
                            && line.len() - trimmed.len() <= 2
                            && trimmed
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
                        if !good {
                            return Err(broken());
                        }
                        body.push_str(&line);
                        if body.len() as u64 > length.div_ceil(3) * 4 {
                            return Err(broken());
                        }
                    }
                    let decoded = STANDARD.decode(body.as_bytes()).map_err(|_| broken())?;
                    if decoded.len() as u64 != length || sha(&decoded) != sum {
                        return Err(broken());
                    }
                    Ok(decoded)
                })?;
                out.extend_from_slice(&data);
                progress(out.len() as u64);
            }
            if sha(&out) == sha256 {
                return Ok(out);
            }
            if round >= self.plan.limits.retries {
                return Err(Stop::new(
                    "E_HASH",
                    "A file could not be read from the Echo without errors.",
                ));
            }
        }
        unreachable!()
    }

    pub fn nand(&mut self, mtd: u32, offset: u64, length: u64) -> Outcome<NandRead> {
        self.retry(|od| {
            let words = [
                "nand".to_owned(),
                mtd.to_string(),
                offset.to_string(),
                length.to_string(),
            ];
            let pending = od.request(&words, Some(Duration::from_secs(120)))?;
            let pages = length.div_ceil(od.plan.limits.page as u64);
            let mut ecc = Vec::new();
            loop {
                let reply = od.next(&pending)?;
                if reply[0] == "ECC" {
                    if ecc.len() as u64 >= pages {
                        return Err(damaged());
                    }
                    ecc.push(hex_offset(reply.get(1))?);
                } else {
                    return Ok(NandRead {
                        size: number(reply.get(1))?,
                        sha256: reply.get(2).cloned().unwrap_or_default(),
                        ecc,
                    });
                }
            }
        })
    }

    pub fn drain(&mut self, on_line: &mut dyn FnMut(&str)) -> Outcome<Option<JobResult>> {
        let code;
        let mut seen = (String::new(), String::new());
        let mut since = Instant::now();
        loop {
            let (state, finished, size, last) = self.retry(|od| {
                let pending = od.request(&["poll".to_owned()], None)?;
                let mut last = String::new();
                let mut logged = 0;
                loop {
                    let reply = od.next(&pending)?;
                    if reply[0] == "LOG" {
                        if logged >= INFO_LINES {
                            return Err(damaged());
                        }
                        logged += 1;
                        last = reply[1..].join(" ");
                    } else {
                        let state = reply.get(1).cloned().unwrap_or_default();
                        if !JOB_STATES.contains(&state.as_str()) {
                            return Err(damaged());
                        }
                        return Ok((
                            state,
                            reply.get(2).cloned().unwrap_or_else(|| "-".to_owned()),
                            reply.get(3).cloned().unwrap_or_default(),
                            last,
                        ));
                    }
                }
            })?;
            if state == "none" {
                return Ok(None);
            }
            if !last.is_empty() {
                on_line(&last);
            }
            if state == "done" || state == "lost" {
                code = if state == "done" {
                    finished.parse::<i32>().ok()
                } else {
                    None
                };
                break;
            }
            if seen != (size.clone(), last.clone()) {
                seen = (size, last);
                since = Instant::now();
            } else if since.elapsed() >= self.tuning.stall {
                return Err(stalled());
            }
            sleep(self.tuning.poll);
        }
        let (size, sha256) = self.announced("log")?;
        let data = self.get("log", size, &sha256, &mut |_| {})?;
        self.retry(|od| od.ask(&["reap"], None))?;
        let lines = String::from_utf8_lossy(&data)
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        Ok(Some(JobResult { code, lines }))
    }

    pub fn flash(&mut self, args: &[String], on_line: &mut dyn FnMut(&str)) -> Outcome<JobResult> {
        if self.hello()?.job != "none" {
            return Err(Stop::new(
                "E_BUSY",
                "The Echo still works on the last command.",
            ));
        }
        let mut words = vec!["flash".to_owned()];
        words.extend_from_slice(args);
        let pending = self.request(&words, None)?;
        match self.next(&pending) {
            Ok(_) => {}
            Err(error) if error.code == "E_TIMEOUT" => self.sync()?,
            Err(error) => return Err(error),
        }
        self.drain(on_line)?
            .ok_or_else(|| Stop::new("E_NOJOB", "The Echo did not start the command."))
    }

    pub fn path(&self, file: &str) -> String {
        format!("{}/files/{file}", self.dir)
    }

    pub fn presave(&mut self) -> Outcome<Presaved> {
        self.retry(|od| {
            let reply = od.ask(&["presave"], Some(Duration::from_secs(60)))?;
            Ok(Presaved {
                size: number(reply.get(1))?,
                sha256: reply.get(2).cloned().unwrap_or_default(),
                ota: reply.get(3).map(String::as_str) == Some("1"),
                mac: match reply.get(4).map(String::as_str) {
                    Some("-") => None,
                    other => Some(other.unwrap_or("").to_owned()),
                },
            })
        })
    }

    pub fn helper(&mut self) -> Outcome<Vec<u8>> {
        let (size, sha256) = self.announced("helper")?;
        self.get("reboot_arg", size, &sha256, &mut |_| {})
    }

    fn announced(&mut self, command: &str) -> Outcome<(u64, String)> {
        self.retry(|od| {
            let reply = od.ask(&[command], None)?;
            Ok((
                number(reply.get(1))?,
                reply.get(2).cloned().unwrap_or_default(),
            ))
        })
    }

    pub fn reboot(&mut self) -> Outcome<()> {
        self.ask(&["reboot"], None).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    struct Silent;

    impl Port for Silent {
        fn send(&mut self, _data: &[u8]) -> io::Result<()> {
            panic!("nothing may be asked for a file of an impossible size");
        }

        fn receive(&mut self, _buffer: &mut [u8], _limit: Duration) -> io::Result<usize> {
            Ok(0)
        }
    }

    struct Canned {
        answers: VecDeque<Vec<String>>,
        out: VecDeque<u8>,
    }

    impl Port for Canned {
        fn send(&mut self, data: &[u8]) -> io::Result<()> {
            let text = String::from_utf8_lossy(data);
            let echo = text.strip_prefix("echo OD1B''");
            let command = text.strip_prefix("sh /run/od1/od1.sh ");
            let Some(mark) = echo.map(str::trim_end).or(command.map(|rest| &rest[..16])) else {
                return Ok(());
            };
            for line in &self.answers[0] {
                let line = match line.strip_prefix(':') {
                    Some(raw) => format!("{raw}\n"),
                    None => format!("OD1 {mark} {line}\n"),
                };
                self.out.extend(line.bytes());
            }
            if echo.is_some() {
                self.out.extend(format!("OD1B{mark}\n").bytes());
            } else if self.answers.len() > 1 {
                self.answers.pop_front();
            }
            Ok(())
        }

        fn receive(&mut self, buffer: &mut [u8], _limit: Duration) -> io::Result<usize> {
            let count = self.out.len().min(buffer.len());
            for (slot, byte) in buffer.iter_mut().zip(self.out.drain(..count)) {
                *slot = byte;
            }
            Ok(count)
        }
    }

    fn canned(head: &[&str], count: usize, line: &str, tail: &[&str]) -> Od1 {
        let mut answer: Vec<String> = head.iter().map(|line| (*line).to_owned()).collect();
        answer.extend(std::iter::repeat_n(line.to_owned(), count));
        answer.extend(tail.iter().map(|line| (*line).to_owned()));
        let mut plan = Plan::shipped();
        plan.limits.retries = 1;
        scripted(vec![answer], plan)
    }

    fn scripted(answers: Vec<Vec<String>>, plan: Plan) -> Od1 {
        let port = Canned {
            answers: answers.into(),
            out: VecDeque::new(),
        };
        Od1::new(Box::new(port), Arc::new(plan), Tuning::default())
    }

    #[test]
    fn no_more_than_64_mtd_lines() {
        let answer = |count| canned(&[], count, "MTD 0 100 10 1 0 0x400 ubi0", &["OK"]).mtds();
        assert_eq!(answer(64).unwrap().len(), 64);
        assert_eq!(answer(65).unwrap_err().code, "E_HASH");
    }

    #[test]
    fn no_more_ecc_lines_than_the_range_has_pages() {
        let page = Plan::shipped().limits.page as u64;
        let answer =
            |count| canned(&[], count, "ECC 0x00001000", &["OK 8 aa"]).nand(7, 0, 2 * page);
        assert_eq!(answer(2).unwrap().ecc, [4096, 4096]);
        assert_eq!(answer(3).err().unwrap().code, "E_HASH");
    }

    #[test]
    fn no_more_than_64_log_lines_before_the_state() {
        let answer = |count| canned(&[], count, "LOG busy", &["OK none - 0"]).drain(&mut |_| {});
        assert!(answer(64).unwrap().is_none());
        assert_eq!(answer(65).unwrap_err().code, "E_HASH");
    }

    #[test]
    fn a_job_state_outside_of_the_protocol_is_a_damaged_answer() {
        let retries = Plan::shipped().limits.retries;
        for bad in ["OK", "OK idle - 0"] {
            let answer = |count| {
                let mut answers = vec![vec![bad.to_owned()]; count];
                answers.push(vec!["OK none - 0".to_owned()]);
                scripted(answers, Plan::shipped()).drain(&mut |_| {})
            };
            assert!(answer(1).unwrap().is_none());
            assert_eq!(answer(retries).unwrap_err().code, "E_HASH");
        }
    }

    #[test]
    fn no_more_data_lines_than_the_asked_bytes_need() {
        let sum = sha(b"ABCDEF");
        let head = format!("DATA 6 {sum}");
        let whole =
            canned(&[&head, ":QUJD", ":REVG"], 0, "", &["OK"]).get("f", 6, &sum, &mut |_| {});
        assert_eq!(whole.unwrap(), b"ABCDEF");
        let endless = canned(&[&head], 1000, ":QUJD", &[]).get("f", 6, &sum, &mut |_| {});
        assert_eq!(endless.unwrap_err().code, "E_HASH");
    }

    #[test]
    fn lines_without_the_answer_end_the_wait() {
        let mtds = |count| canned(&[], count, ":noise", &["OK"]).mtds();
        assert!(mtds(NOISE_LINES).unwrap().is_empty());
        assert_eq!(mtds(NOISE_LINES + 1).unwrap_err().code, "E_TIMEOUT");
        let sync = |count| canned(&[], count, ":noise", &[]).sync();
        sync(NOISE_LINES).unwrap();
        assert_eq!(sync(NOISE_LINES + 1).unwrap_err().code, "E_SHELL");
    }

    #[test]
    fn bytes_without_an_end_of_line_end_the_wait() {
        let endless = |count| format!(":{}", "x".repeat(count));
        let mtds = |count| canned(&[&endless(count)], 0, "", &["OK"]).mtds();
        assert!(mtds(NOISE_BYTES).unwrap().is_empty());
        let over = NOISE_BYTES + 2 * 16384;
        assert_eq!(mtds(over).unwrap_err().code, "E_TIMEOUT");
        let sync = |count| canned(&[&endless(count)], 0, "", &[]).sync();
        sync(NOISE_BYTES).unwrap();
        assert_eq!(sync(over).unwrap_err().code, "E_SHELL");
    }

    #[test]
    fn an_ecc_offset_with_a_sign_is_refused() {
        let page = Plan::shipped().limits.page as u64;
        for offset in ["ECC 0x+1f", "ECC 0x-1f"] {
            let stop = canned(&[offset], 0, "", &["OK 8 aa"]).nand(7, 0, page);
            assert_eq!(stop.err().unwrap().code, "E_HASH");
        }
    }

    #[test]
    fn a_file_of_an_impossible_size_is_refused_before_any_memory_is_taken() {
        let mut od = Od1::new(
            Box::new(Silent),
            Arc::new(Plan::shipped()),
            Tuning::default(),
        );
        for size in [READ_LIMIT + 1, 1 << 40, u64::MAX] {
            let stop = od.get("log", size, "", &mut |_| {}).unwrap_err();
            assert_eq!(stop.code, "E_SIZE");
        }
    }

    #[test]
    fn a_file_that_is_too_large_to_save_is_not_asked_for_again() {
        let large = format!("OK {} aa", READ_LIMIT + 1);
        let once = |first: &str| {
            let answers = vec![vec![first.to_owned()], vec![large.clone()], Vec::new()];
            scripted(answers, Plan::shipped())
        };
        let stop = once("OK done 0 0").drain(&mut |_| {}).unwrap_err();
        assert_eq!(stop.code, "E_SIZE");
        let answers = vec![vec![large.clone()], vec![format!("OK 0 {}", sha(b""))]];
        let stop = scripted(answers, Plan::shipped()).helper().unwrap_err();
        assert_eq!(stop.code, "E_SIZE");
    }

    #[test]
    fn a_damaged_size_of_an_announced_file_is_asked_for_again() {
        let empty = format!("OK 0 {}", sha(b""));
        let script = |answers: &[&str]| {
            let answers = answers.iter().map(|line| vec![(*line).to_owned()]);
            scripted(answers.collect(), Plan::shipped())
        };
        let helper = script(&["OK 0x0 aa", &empty]).helper();
        assert!(helper.unwrap().is_empty());
        let log = script(&["OK done 0 0", "OK 0x0 aa", &empty, "OK"]).drain(&mut |_| {});
        assert!(log.unwrap().unwrap().lines.is_empty());
    }

    #[test]
    fn an_mtd_index_that_does_not_fit_is_a_damaged_answer() {
        let answer = |index: u64| {
            let line = format!("MTD {index} 100 10 1 0 0x400 ubi0");
            canned(&[&line], 0, "", &["OK"]).mtds()
        };
        assert_eq!(answer(u64::from(u32::MAX)).unwrap()[0].index, u32::MAX);
        assert_eq!(answer(u64::from(u32::MAX) + 1).unwrap_err().code, "E_HASH");
    }
}
