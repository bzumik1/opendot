use std::fs;
use std::io::{self, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use bootctl::identity::{BuildIdentity, SystemId, hex, unhex};
use bootctl::slot::Slot;
use otactl::link::read_line;

use crate::device::{Device, Failure};

const MALFORMED: &str = "malformed";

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

fn act(device: &mut Device, line: &str) -> Result<String, Failure> {
    let fields: Vec<&str> = line.split(' ').collect();
    let slot = |s: &str| Slot::from_letter(s).ok_or(MALFORMED);
    Ok(match fields[..] {
        ["statement", nonce] => hex(&device.statement(unhex(nonce).ok_or(MALFORMED)?)?),
        ["confirm", signature] => {
            let signature: [u8; 64] = unhex(signature).ok_or(MALFORMED)?;
            device.confirm(&signature)?;
            String::new()
        }
        ["install", from, s, fit, bytes, sha] => {
            let from = unhex(from).ok_or(MALFORMED)?;
            let seq = device.install(&from, slot(s)?, &build(fit, bytes, sha)?)?;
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

fn answer(device: &mut Device, fault: &Path, mut stream: UnixStream) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let line = read_line(&stream)?;
    let loss = loss(fault, line.split(' ').next().unwrap_or(""));
    if loss == Loss::Request {
        return Ok(());
    }
    let text = match act(device, &line) {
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
                if let Err(e) = answer(&mut device, &fault, stream) {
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
