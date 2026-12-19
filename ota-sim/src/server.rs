use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use bootctl::identity::{BuildIdentity, SystemId, hex, unhex};
use bootctl::slot::Slot;
use otactl::approved::{MAX_LIST_BYTES, Package};
use otactl::link::{READY, next_line, read_line};

use crate::device::{Device, Failure, Transfer};
use crate::volumes::Part;

const MALFORMED: &str = "malformed";
const PATIENCE: Duration = Duration::from_secs(5);
const SLICE: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, PartialEq)]
enum Loss {
    Nothing,
    Request,
    Reply,
}

fn loss(path: &Path, op: &str) -> Loss {
    let Ok(text) = fs::read_to_string(path) else {
        return Loss::Nothing;
    };
    let fields: Vec<&str> = text.split_whitespace().collect();
    let [kind, on, count] = fields[..] else {
        return Loss::Nothing;
    };
    let count: u32 = count.parse().unwrap_or(0);
    if count == 0 || (on != op && on != "any") {
        return Loss::Nothing;
    }
    if fs::write(path, format!("{kind} {on} {}", count - 1)).is_err() {
        return Loss::Nothing;
    }
    match kind {
        "lose-request" => Loss::Request,
        "lose-reply" => Loss::Reply,
        _ => Loss::Nothing,
    }
}

fn build(fit: &str, bytes: &str, sha256: &str) -> Result<BuildIdentity, Failure> {
    Ok(BuildIdentity {
        fit_sha256: unhex(fit).ok_or(MALFORMED)?,
        system: SystemId {
            bytes: bytes.parse()?,
            sha256: unhex(sha256).ok_or(MALFORMED)?,
        },
    })
}

struct Incoming<'a> {
    from: BufReader<UnixStream>,
    to: UnixStream,
    listener: &'a UnixListener,
    fault: &'a Path,
}

fn part_fault(path: &Path, kind: &str, part: &str) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    let fields: Vec<&str> = text.split_whitespace().collect();
    match fields[..] {
        [k, p, at] if k == kind && p == part => at.parse().ok(),
        _ => None,
    }
}

impl Incoming<'_> {
    fn turn_others_away(&self) {
        while let Ok((mut other, _)) = self.listener.accept() {
            let _gone = other
                .set_nonblocking(false)
                .and_then(|()| other.set_read_timeout(Some(SLICE)))
                .and_then(|()| read_line(&other))
                .and_then(|_| other.write_all(b"refused busy\n"));
        }
    }

    fn stall(&self, part: &str, at: u64) {
        if part_fault(self.fault, "stall", part) != Some(at) {
            return;
        }
        let _seen = fs::write(self.fault.with_file_name("stalled"), format!("{part} {at}"));
        while part_fault(self.fault, "stall", part) == Some(at) {
            self.turn_others_away();
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Transfer for Incoming<'_> {
    fn ready(&mut self) -> io::Result<()> {
        self.to.write_all(format!("{READY}\n").as_bytes())
    }

    fn allowed(&mut self, part: Part, at: u64, most: usize) -> io::Result<usize> {
        self.turn_others_away();
        self.stall(part.name(), at);
        let until = part_fault(self.fault, "stall", part.name())
            .and_then(|stop| stop.checked_sub(at))
            .filter(|left| *left > 0)
            .and_then(|left| usize::try_from(left).ok());
        Ok(until.map_or(most, |left| left.min(most)))
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let end = Instant::now() + PATIENCE;
        loop {
            match self.from.read(buffer) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < end => {
                    self.turn_others_away();
                }
                result => return result,
            }
        }
    }

    fn damage(&mut self, part: Part, at: u64, data: &mut [u8]) {
        let hit = part_fault(self.fault, "corrupt", part.name())
            .and_then(|n| n.checked_sub(at))
            .and_then(|n| usize::try_from(n).ok());
        if let Some(byte) = hit.and_then(|n| data.get_mut(n)) {
            *byte ^= 1;
        }
    }

    fn reached(&mut self, point: &str) {
        self.stall(point, 0);
    }
}

fn list(bytes: &str, transfer: &mut Incoming) -> Result<Vec<u8>, Failure> {
    let bytes: usize = bytes.parse().map_err(|_| MALFORMED)?;
    if bytes > MAX_LIST_BYTES {
        return Err("approval-too-long".into());
    }
    let mut list = vec![0; bytes + 1];
    let mut at = 0;
    loop {
        match transfer.read(&mut list[at..]) {
            Ok(0) if at == bytes => {
                list.truncate(bytes);
                return Ok(list);
            }
            Ok(n) if n > 0 && at + n <= bytes => at += n,
            Ok(0) | Err(_) => return Err("approval-interrupted".into()),
            Ok(_) => return Err("approval-too-long".into()),
        }
    }
}

fn act(device: &mut Device, line: &str, transfer: &mut Incoming) -> Result<String, Failure> {
    let fields: Vec<&str> = line.split(' ').collect();
    let slot = |s: &str| Slot::from_letter(s).ok_or(MALFORMED);
    Ok(match fields[..] {
        ["statement", nonce] => hex(&device.statement(unhex(nonce).ok_or(MALFORMED)?)?),
        ["confirm", signature] => {
            let signature: [u8; 64] = unhex(signature).ok_or(MALFORMED)?;
            device.confirm(&signature)?;
            String::new()
        }
        ["approve", bytes] => {
            let list = list(bytes, transfer)?;
            device.approve(&list, transfer)?.to_string()
        }
        ["install", from, s, ref package @ ..] => {
            let from = unhex(from).ok_or(MALFORMED)?;
            let package = Package::from_fields(package).map_err(|_| MALFORMED)?;
            let seq = device.install(&from, slot(s)?, &package, transfer)?;
            seq.to_string()
        }
        ["retained", from, s, fit, bytes, sha] => {
            let from = unhex(from).ok_or(MALFORMED)?;
            let seq = device.retained(&from, slot(s)?, &build(fit, bytes, sha)?)?;
            seq.to_string()
        }
        ["try", from, s, seq, fit, bytes, sha] => {
            let from = unhex(from).ok_or(MALFORMED)?;
            device.try_slot(&from, slot(s)?, seq.parse()?, &build(fit, bytes, sha)?)?;
            String::new()
        }
        ["reboot", from] => {
            device.reboot(&unhex(from).ok_or(MALFORMED)?)?;
            String::new()
        }
        _ => return Err(MALFORMED.into()),
    })
}

fn answer(
    device: &mut Device,
    listener: &UnixListener,
    fault: &Path,
    mut stream: UnixStream,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(PATIENCE))?;
    stream.set_read_timeout(Some(PATIENCE))?;
    let mut transfer = Incoming {
        from: BufReader::new(stream.try_clone()?),
        to: stream.try_clone()?,
        listener,
        fault,
    };
    let line = next_line(&mut transfer.from)?;
    let loss = loss(fault, line.split(' ').next().unwrap_or(""));
    if loss == Loss::Request {
        return Ok(());
    }
    stream.set_read_timeout(Some(SLICE))?;
    let text = match act(device, &line, &mut transfer) {
        Ok(t) => format!("ok {t}\n"),
        Err(e) => format!("refused {e}\n"),
    };
    if loss == Loss::Reply {
        return Ok(());
    }
    stream.write_all(text.as_bytes())
}

pub fn socket(dir: &Path) -> PathBuf {
    dir.join("socket")
}

pub fn run(mut device: Device, dir: &Path) -> Result<(), Failure> {
    let path = socket(dir);
    if path.exists() {
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    let fault = dir.join("fault");
    loop {
        device.tick()?;
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(e) = answer(&mut device, &listener, &fault, stream) {
                    eprintln!("opendot-ota-sim: {e}");
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e.into()),
        }
    }
}
