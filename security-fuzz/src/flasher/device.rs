use super::texts::base64;
use crate::source::Source;
use opendot_flasher::api::Port;
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::od1::{Mtd, Od1, Tuning};
use opendot_flasher::core::store::BytesSource;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BOOT: &str = "01234567-89ab-cdef-0123-456789abcdef";
const CODES: [&str; 8] = [
    "E_NOFILE",
    "E_OFFSET",
    "E_HASH",
    "E_TIMEOUT",
    "E_LINK",
    "E_BUSY",
    "E_LINE",
    "",
];
const BENT: [&str; 16] = [
    "",
    "-1",
    "18446744073709551615",
    "18446744073709551616",
    "4294967297",
    "1099511627776",
    "0x40",
    "abc",
    "+7",
    "0",
    "OK",
    "ERR",
    "LOG",
    "ECC",
    "DATA",
    "done",
];
const FILES: [&str; 5] = ["a", "b", "log", "dir/c", "reboot_arg"];
const STRAY: [&[&str]; 2] = [&["OK"], &["OK", "idle", "-", "0"]];
const TOOL: &[u8] = b"restart helper";
const LOG: &[u8] = b"one\ntwo\n";

#[derive(Clone)]
enum Reply {
    Marked(Vec<String>),
    Raw(String),
}

struct Put {
    file: String,
    mark: String,
    length: usize,
    sum: String,
    body: String,
}

struct Desk {
    script: Vec<u8>,
    at: usize,
    tool: String,
    limit: usize,
    page: usize,
    files: BTreeMap<String, Vec<u8>>,
    out: VecDeque<u8>,
    held: Vec<u8>,
    put: Option<Put>,
    tainted: bool,
    last: Vec<Vec<String>>,
    job: Option<u32>,
    stray: Option<&'static [&'static str]>,
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let body = text.trim_end_matches('=');
    let mut out = Vec::new();
    let (mut bits, mut count) = (0u32, 0);
    for byte in body.bytes() {
        let value = TABLE.iter().position(|known| *known == byte)?;
        bits = bits << 6 | value as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

fn marked(words: &[&str]) -> Reply {
    Reply::Marked(words.iter().map(|word| (*word).to_owned()).collect())
}

fn refused(code: &str) -> Vec<Reply> {
    vec![marked(&["ERR", code, "refused"])]
}

impl Desk {
    fn byte(&mut self) -> u8 {
        let byte = self.script.get(self.at).copied().unwrap_or(255);
        self.at += 1;
        byte
    }

    fn sized(&self, file: &str) -> Vec<Reply> {
        match self.files.get(file) {
            Some(data) => vec![marked(&["OK", &data.len().to_string(), &sha(data)])],
            None => refused("E_NOFILE"),
        }
    }

    fn answer(&mut self, mark: &str, words: &[&str]) -> Vec<Reply> {
        let number = |at: usize| -> usize {
            words
                .get(at)
                .and_then(|word| word.parse::<u64>().ok())
                .map_or(usize::MAX, |value| value.min(1 << 40) as usize)
        };
        match words[0] {
            "hello" => {
                let job = if self.job.is_some() {
                    "running"
                } else {
                    "none"
                };
                vec![Reply::Marked(vec![
                    "OK".to_owned(),
                    format!("boot={BOOT}"),
                    "mem=4096".to_owned(),
                    format!("flash={}", self.tool),
                    "attached=1".to_owned(),
                    "rolling=none".to_owned(),
                    format!("job={job}"),
                ])]
            }
            "mtd" => vec![
                marked(&["MTD", "2", "300", "30", "3", "2", "0x400", "third"]),
                marked(&["MTD", "0", "100", "10", "1", "0", "0x400", "first"]),
                marked(&["MTD", "1", "200", "20", "2", "1", "0x400", "second"]),
                marked(&["OK"]),
            ],
            "stat" => match self.files.get(words[1]) {
                Some(data) => {
                    let part = &data[..data.len().min(number(2))];
                    vec![marked(&["OK", &data.len().to_string(), &sha(part)])]
                }
                None => refused("E_NOFILE"),
            },
            "rm" => {
                self.files.remove(words[1]);
                vec![marked(&["OK"])]
            }
            "put" => {
                let have = self.files.get(words[1]).map_or(0, Vec::len);
                if number(2) != have {
                    return vec![marked(&["ERR", "E_OFFSET", "have", &have.to_string()])];
                }
                self.put = Some(Put {
                    file: words[1].to_owned(),
                    mark: mark.to_owned(),
                    length: number(3),
                    sum: words[4].to_owned(),
                    body: String::new(),
                });
                vec![marked(&["READY"])]
            }
            "get" => {
                let Some(data) = self.files.get(words[1]) else {
                    return refused("E_NOFILE");
                };
                let start = number(2).min(data.len());
                let part = &data[start..data.len().min(start.saturating_add(number(3)))];
                let mut out = vec![marked(&["DATA", words[3], &sha(part)])];
                let text = base64(part);
                out.extend(text.as_bytes().chunks(60).map(|line| {
                    Reply::Raw(String::from_utf8(line.to_vec()).expect("base64 is ascii"))
                }));
                out.push(marked(&["OK"]));
                out
            }
            "nand" => {
                let mut out: Vec<Reply> = ["0x1000", "0x3000"]
                    .iter()
                    .take(number(3).div_ceil(self.page))
                    .map(|at| marked(&["ECC", at]))
                    .collect();
                out.push(marked(&["OK", words[3], &sha(b"nand")]));
                out
            }
            "poll" => match (self.stray.take(), self.job) {
                (Some(words), _) => vec![marked(words)],
                (None, None) => vec![marked(&["OK", "none", "-", "0"])],
                (None, Some(0)) => {
                    self.job = Some(1);
                    vec![
                        marked(&["LOG", "line", "one"]),
                        marked(&["OK", "running", "-", "5"]),
                    ]
                }
                (None, Some(_)) => vec![
                    marked(&["LOG", "line", "two"]),
                    marked(&["OK", "done", "0", "8"]),
                ],
            },
            "log" => {
                self.files.insert("log".to_owned(), LOG.to_vec());
                self.sized("log")
            }
            "reap" => {
                self.job = None;
                vec![marked(&["OK"])]
            }
            "flash" => {
                self.job = Some(0);
                vec![marked(&["OK"])]
            }
            "presave" => vec![marked(&["OK", "10", &sha(b"presave"), "1", "-"])],
            "helper" => {
                self.files.insert("reboot_arg".to_owned(), TOOL.to_vec());
                self.sized("reboot_arg")
            }
            "reboot" => vec![marked(&["OK"])],
            other => panic!("the host sent an unknown command {other}"),
        }
    }

    fn emit(&mut self, mark: &str, mut replies: Vec<Reply>) {
        let choice = self.byte();
        let mut noise = false;
        let first = replies
            .iter()
            .position(|reply| matches!(reply, Reply::Marked(_)));
        if choice < 96 {
            let pick = usize::from(self.byte());
            match (choice % 8, first) {
                (0, _) | (_, None) => replies = refused(CODES[pick % CODES.len()]),
                (2, _) => replies.clear(),
                (5, _) => noise = true,
                (4, _) if replies.iter().any(|reply| matches!(reply, Reply::Raw(_))) => {
                    let lines: Vec<usize> = (0..replies.len())
                        .filter(|at| matches!(replies[*at], Reply::Raw(_)))
                        .collect();
                    if let Reply::Raw(text) = &mut replies[lines[pick % lines.len()]] {
                        if pick & 128 == 0 {
                            text.replace_range(..1, "!");
                        } else {
                            text.pop();
                        }
                    }
                }
                (6, Some(first)) => {
                    let copy = replies[first].clone();
                    replies.insert(pick % (replies.len() + 1), copy);
                }
                (kind, Some(first)) => {
                    if let Reply::Marked(words) = &mut replies[first] {
                        if kind == 3 {
                            words.truncate(pick % (words.len() + 1));
                        } else {
                            let at = (pick >> 4) % words.len();
                            words[at] = BENT[pick & 15].to_owned();
                        }
                    }
                }
            }
            self.tainted |= !noise;
        }
        let end = if self.byte() & 1 == 0 { "\n" } else { "\r\n" };
        let mut text = String::new();
        let mut lead = "";
        if noise {
            text.push_str("[   12.500000] usb 1-1: new high-speed USB device\n");
            lead = "~ # ";
        }
        self.last.clear();
        for reply in &replies {
            match reply {
                Reply::Marked(words) => {
                    let joined = words.join(" ");
                    self.last
                        .push(joined.split(' ').map(str::to_owned).collect());
                    text.push_str(&format!("{lead}OD1 {mark} {joined}{end}"));
                }
                Reply::Raw(line) => text.push_str(&format!("{line}{end}")),
            }
        }
        if self.last.first().map(|words| words[0].as_str()) != Some("READY") {
            self.put = None;
        }
        self.out.extend(text.bytes());
    }

    fn typed(&mut self, line: &str) {
        if let Some(put) = &mut self.put {
            if let Some(part) = line.strip_prefix(':') {
                assert!(
                    part.len() <= 508,
                    "a data line of {} characters",
                    part.len()
                );
                put.body.push_str(part);
                return;
            }
            assert_eq!(line, ".", "the host left a transfer open");
            let put = self.put.take().expect("checked above");
            let data = unbase64(&put.body).expect("the host sent damaged data");
            assert_eq!(data.len(), put.length);
            assert_eq!(sha(&data), put.sum);
            let file = self.files.entry(put.file).or_default();
            file.extend_from_slice(&data);
            let size = file.len().to_string();
            self.emit(&put.mark, vec![marked(&["OK", &size])]);
            return;
        }
        assert!(line.len() < self.limit, "a line of {} bytes", line.len());
        assert!(line.bytes().all(|byte| (0x20..=0x7e).contains(&byte)));
        let rest = line
            .strip_prefix("sh /run/od1/od1.sh ")
            .unwrap_or_else(|| panic!("an unexpected shell line {line}"));
        let (mark, rest) = rest.split_once(' ').expect("a line without a mark");
        assert!(mark.len() == 16 && mark.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let (sum, joined) = rest.split_once(' ').expect("a line without words");
        assert_eq!(sum, &sha(joined.as_bytes())[..8]);
        let words: Vec<&str> = joined.split(' ').collect();
        assert!(words.iter().all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_./-".contains(&byte))
        }));
        let replies = self.answer(mark, &words);
        self.emit(mark, replies);
    }
}

struct Wire(Arc<Mutex<Desk>>);

impl Port for Wire {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if data == [3, 10] {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let mut desk = self.0.lock().expect("the desk is whole");
        desk.held.extend_from_slice(data);
        while let Some(end) = desk.held.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = desk.held.drain(..=end).collect();
            let line = String::from_utf8(line[..end].to_vec()).expect("the host typed text");
            desk.typed(&line);
        }
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], _limit: Duration) -> io::Result<usize> {
        let mut desk = self.0.lock().expect("the desk is whole");
        let most = 1 + usize::from(desk.byte()) * 37;
        let count = desk.out.len().min(buffer.len()).min(most);
        for slot in &mut buffer[..count] {
            *slot = desk.out.pop_front().expect("counted above");
        }
        Ok(count)
    }
}

fn number(word: Option<&String>) -> Result<u64, String> {
    word.and_then(|word| word.parse().ok())
        .ok_or_else(|| "E_HASH".to_owned())
}

fn word(words: &[String], at: usize) -> String {
    words.get(at).cloned().unwrap_or_default()
}

fn failed(words: &[String]) -> Option<String> {
    (words[0] == "ERR").then(|| words.get(1).cloned().unwrap_or("E_UNKNOWN".to_owned()))
}

fn single(last: &[Vec<String>]) -> Result<&Vec<String>, String> {
    let first = last.first().ok_or("E_TIMEOUT")?;
    failed(first).map_or(Ok(first), Err)
}

type Read = (u64, String, Vec<u64>);

fn nand(last: &[Vec<String>], pages: u64) -> Result<Read, String> {
    let mut ecc = Vec::new();
    for words in last {
        if let Some(code) = failed(words) {
            return Err(code);
        }
        if words[0] != "ECC" {
            return Ok((number(words.get(1))?, word(words, 2), ecc));
        }
        if ecc.len() as u64 >= pages {
            return Err("E_HASH".to_owned());
        }
        let digits = words.get(1).and_then(|word| word.strip_prefix("0x"));
        ecc.push(
            digits
                .and_then(|digits| u64::from_str_radix(digits, 16).ok())
                .ok_or("E_HASH")?,
        );
    }
    Err("E_TIMEOUT".to_owned())
}

fn step(source: &mut Source, od: &mut Od1, desk: &Arc<Mutex<Desk>>) {
    let look = || desk.lock().expect("the desk is whole");
    let clean = !look().tainted && !od.is_lost();
    let file = source.pick(&FILES);
    let before = look().files.get(file).cloned();
    let busy = look().job.is_some();
    let kind = source.byte() % 12;
    match kind {
        0 => {
            let found = od.hello();
            let honest = clean && !look().tainted;
            match found {
                Ok(hello) => {
                    assert_eq!(hello.boot.len(), 36);
                    assert!(["none", "running", "done", "lost"].contains(&hello.job.as_str()));
                    if honest {
                        assert_eq!(hello.boot, BOOT);
                        assert_eq!(hello.memory, 4096);
                        assert_eq!(hello.flash, look().tool);
                        assert!(hello.attached && hello.rolling.is_none());
                        assert_eq!(hello.job == "running", busy);
                    }
                }
                Err(stop) => assert!(!honest, "an honest hello was refused: {}", stop.code),
            }
        }
        1 => {
            let found = od.mtds();
            let honest = clean && !look().tainted;
            match found {
                Ok(list) => {
                    assert!(list.windows(2).all(|pair| pair[0].index <= pair[1].index));
                    if honest {
                        let wanted: Vec<Mtd> = ["first", "second", "third"]
                            .iter()
                            .zip(0u32..)
                            .map(|(name, index)| Mtd {
                                index,
                                size: u64::from(index + 1) * 100,
                                erase: u64::from(index + 1) * 10,
                                write: u64::from(index + 1),
                                oob: u64::from(index),
                                flags: "0x400".to_owned(),
                                name: (*name).to_owned(),
                            })
                            .collect();
                        assert_eq!(list, wanted);
                    }
                }
                Err(stop) => assert!(!honest, "an honest list was refused: {}", stop.code),
            }
        }
        2 => {
            let length = source.bool().then(|| source.number());
            let found = od.stat(file, length).map_err(|stop| stop.code);
            if clean {
                let wanted = match single(&look().last) {
                    Err(code) if code == "E_NOFILE" => Ok(None),
                    Err(code) => Err(code),
                    Ok(words) => number(words.get(1)).map(|size| Some((size, word(words, 2)))),
                };
                assert_eq!(found, wanted);
            }
            if clean && !look().tainted {
                let wanted = before.map(|data| {
                    let part =
                        length.map_or(data.len(), |most| most.min(data.len() as u64) as usize);
                    (data.len() as u64, sha(&data[..part]))
                });
                assert_eq!(found, Ok(wanted));
            }
        }
        3 => {
            let content = source.block().to_vec();
            let mut seen = Vec::new();
            let found = od.put(file, &BytesSource(content.clone()), &mut |at| seen.push(at));
            assert!(seen.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(seen.last().is_none_or(|at| *at <= content.len() as u64));
            if let Ok(sum) = &found {
                assert_eq!(sum, &sha(&content));
            }
            if clean && !look().tainted {
                let kept = !content.is_empty() || before.as_deref() == Some(&[]);
                assert_eq!(found.is_ok(), kept, "an honest copy");
                assert_eq!(look().files.get(file), kept.then_some(&content));
            }
        }
        4 => {
            let truth = before.unwrap_or_default();
            let exact = source.bool();
            let (size, sum) = if exact {
                (truth.len() as u64, sha(&truth))
            } else if source.bool() {
                (source.number(), sha(&truth))
            } else {
                (truth.len() as u64, sha(source.block()))
            };
            let mut seen = Vec::new();
            let found = od.get(file, size, &sum, &mut |at| seen.push(at));
            assert!(seen.windows(2).all(|pair| pair[0] < pair[1]));
            if let Ok(out) = &found {
                assert_eq!(out.len() as u64, size);
                assert_eq!(sha(out), sum);
            }
            if exact && clean && !look().tainted {
                assert_eq!(found.map_err(|stop| stop.code), Ok(truth));
            }
        }
        5 => {
            let (mtd, offset, length) = (source.u32(), source.number(), source.number());
            let found = od
                .nand(mtd, offset, length)
                .map(|read| (read.size, read.sha256, read.ecc))
                .map_err(|stop| stop.code);
            let pages = length.div_ceil(look().page as u64);
            if clean {
                assert_eq!(found, nand(&look().last, pages));
            }
            if clean && !look().tainted {
                let most = pages.min(2) as usize;
                let ecc = [0x1000, 0x3000][..most].to_vec();
                assert_eq!(found, Ok((length, sha(b"nand"), ecc)));
            }
        }
        6 => {
            let found = od.remove(file);
            if clean && !look().tainted {
                assert!(found.is_ok() && !look().files.contains_key(file));
            }
        }
        7 => {
            let found = od
                .presave()
                .map(|saved| (saved.size, saved.sha256, saved.ota, saved.mac))
                .map_err(|stop| stop.code);
            if clean {
                let wanted = single(&look().last).and_then(|words| {
                    let mac = words.get(4).map(String::as_str);
                    Ok((
                        number(words.get(1))?,
                        word(words, 2),
                        words.get(3).map(String::as_str) == Some("1"),
                        (mac != Some("-")).then(|| mac.unwrap_or("").to_owned()),
                    ))
                });
                assert_eq!(found, wanted);
            }
            if clean && !look().tainted {
                assert_eq!(found, Ok((10, sha(b"presave"), true, None)));
            }
        }
        8 => {
            let found = od.helper().map_err(|stop| stop.code);
            if clean && !look().tainted {
                assert_eq!(found, Ok(TOOL.to_vec()));
            }
        }
        9 | 10 => {
            let order = source.byte();
            let sound = order >= 32;
            let stray = (32..64).contains(&order);
            look().stray = stray.then(|| STRAY[usize::from(order % 2)]);
            let mut lines = Vec::new();
            let found = if kind == 9 {
                let last = if sound { "files/a" } else { "a b" };
                let args = ["write".to_owned(), "boot_a".to_owned(), last.to_owned()];
                od.flash(&args, &mut |line| lines.push(line.to_owned()))
                    .map(Some)
            } else {
                od.drain(&mut |line| lines.push(line.to_owned()))
            };
            let found = found
                .map(|job| job.map(|job| (job.code, job.lines)))
                .map_err(|stop| stop.code);
            if clean && !look().tainted {
                let done = Ok(Some((Some(0), vec!["one".to_owned(), "two".to_owned()])));
                let wanted = match (kind, busy, sound) {
                    (9, true, _) => Err("E_BUSY".to_owned()),
                    (9, false, false) => Err("E_ARGS".to_owned()),
                    _ if stray => Err("E_HASH".to_owned()),
                    (10, false, _) => Ok(None),
                    _ => done,
                };
                assert_eq!(found, wanted);
                if found.is_ok() {
                    assert!(look().job.is_none());
                }
            }
        }
        _ => {
            let found = od.reboot();
            if clean && !look().tainted {
                assert!(found.is_ok());
            }
        }
    }
}

pub fn od1(data: &[u8]) {
    let mut source = Source::new(data);
    let script = source.block().to_vec();
    let mut plan = super::plan().clone();
    plan.limits.retries = 1;
    plan.limits.put_chunk = 64;
    plan.limits.get_chunk = 48;
    let mut files = BTreeMap::new();
    if source.bool() {
        files.insert("a".to_owned(), source.block().to_vec());
    }
    let desk = Arc::new(Mutex::new(Desk {
        script,
        at: 0,
        tool: plan.flash_tools[0].clone(),
        limit: plan.limits.line_bytes,
        page: plan.limits.page,
        files,
        out: VecDeque::new(),
        held: Vec::new(),
        put: None,
        tainted: false,
        last: Vec::new(),
        job: None,
        stray: None,
    }));
    let tuning = Tuning {
        root: String::new(),
        idle: Duration::from_secs(1),
        poll: Duration::ZERO,
        ..Tuning::default()
    };
    let mut od = Od1::new(Box::new(Wire(desk.clone())), Arc::new(plan), tuning);
    for _ in 0..=source.below(6) {
        step(&mut source, &mut od, &desk);
    }
}
