use crate::api::{Outcome, Port, Stop};
use crate::core::bytes::sha;
use crate::core::fdt::{anti_rollback, is_fit};
use crate::core::stop::link_lost;
use std::thread::sleep;
use std::time::{Duration, Instant};

const ADDRESS: u32 = 0x0020_0000;
const JUMP: u8 = 0xd5;
const JUMP_ARGUMENT: [u8; 4] = [0xff; 4];
const SEND_IMAGE: u8 = 0xd7;
const MAX_IMAGE: usize = 2 * 1024 * 1024;
const CHUNK: usize = 8192;
const ROLLBACK_VERSION: u32 = 2;
const ATTEMPTS: usize = 6;
const RECEIVE_LIMIT: usize = 4096;
const BYTE_WAIT: Duration = Duration::from_millis(500);
const STATUS_WAIT: Duration = Duration::from_secs(1);
const CHECKSUM_WAIT: Duration = Duration::from_secs(3);
const SETTLE: Duration = Duration::from_millis(50);

const CLOSED: &str = "The download window of the Echo closed or it did not take a command. The image was not started. Unplug the cable, plug it in again and retry.";

fn refuse(text: impl Into<String>) -> Stop {
    Stop::new("E_BL2", text)
}

pub struct RamImage {
    data: Vec<u8>,
}

impl RamImage {
    pub fn new(data: Vec<u8>, sha256: &str) -> Outcome<RamImage> {
        if data.is_empty() || data.len() > MAX_IMAGE {
            return Err(refuse(
                "The image was refused: it is empty or larger than 2 MiB.",
            ));
        }
        if sha(&data) != sha256 {
            return Err(refuse(
                "The image was refused: it is not the expected file (SHA-256 differs).",
            ));
        }
        if !is_fit(&data) {
            return Err(refuse("The image was refused: it is not a FIT."));
        }
        let versions = anti_rollback(&data).map_err(|stop| {
            refuse(format!(
                "The image was refused: its FIT is damaged ({}).",
                stop.text
            ))
        })?;
        if versions.is_empty() || versions.iter().any(|v| *v != ROLLBACK_VERSION) {
            return Err(refuse(format!(
                "The image was refused: it must carry anti-rollback version {ROLLBACK_VERSION} and no other."
            )));
        }
        Ok(RamImage { data })
    }
}

fn checksum(data: &[u8]) -> [u8; 2] {
    data.chunks(2)
        .fold(0u16, |value, pair| {
            value ^ u16::from_le_bytes([pair[0], pair.get(1).copied().unwrap_or(0)])
        })
        .to_be_bytes()
}

fn write(port: &mut dyn Port, data: &[u8]) -> Outcome<()> {
    port.send(data).map_err(|_| link_lost())
}

enum Reply {
    Right,
    Wrong,
    Silent,
}

fn next(port: &mut dyn Port, deadline: Instant) -> Outcome<Option<u8>> {
    let mut byte = [0u8; 1];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        if port.receive(&mut byte, left).map_err(|_| link_lost())? != 0 {
            return Ok(Some(byte[0]));
        }
    }
}

fn find(port: &mut dyn Port, wanted: u8, limit: Duration) -> Outcome<bool> {
    let deadline = Instant::now() + limit;
    for _ in 0..RECEIVE_LIMIT {
        match next(port, deadline)? {
            Some(byte) if byte == wanted => return Ok(true),
            Some(_) => {}
            None => break,
        }
    }
    Ok(false)
}

fn reply(port: &mut dyn Port, wanted: &[u8], limit: Duration) -> Outcome<Reply> {
    let deadline = Instant::now() + limit;
    for expected in wanted {
        match next(port, deadline)? {
            Some(byte) if byte == *expected => {}
            Some(_) => return Ok(Reply::Wrong),
            None => return Ok(Reply::Silent),
        }
    }
    Ok(Reply::Right)
}

fn require(port: &mut dyn Port, wanted: &[u8], limit: Duration, otherwise: &str) -> Outcome<()> {
    if matches!(reply(port, wanted, limit)?, Reply::Right) {
        Ok(())
    } else {
        Err(refuse(otherwise))
    }
}

fn exchange(port: &mut dyn Port, data: &[u8], answer: &[u8]) -> Outcome<()> {
    write(port, data)?;
    require(port, answer, BYTE_WAIT, CLOSED)
}

fn drain(port: &mut dyn Port) -> Outcome<()> {
    let mut byte = [0u8; 1];
    for _ in 0..RECEIVE_LIMIT {
        if port
            .receive(&mut byte, Duration::from_millis(1))
            .map_err(|_| link_lost())?
            == 0
        {
            break;
        }
    }
    Ok(())
}

fn greet(port: &mut dyn Port) -> Outcome<()> {
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            drain(port)?;
            sleep(SETTLE);
        }
        write(port, &[0xa0])?;
        if find(port, 0x5f, BYTE_WAIT)? {
            return Ok(());
        }
    }
    Err(refuse(
        "The download window of the Echo closed before it answered. Nothing was sent. Unplug the cable, plug it in again and retry.",
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Started {
    Confirmed,
    Unknown,
}

pub fn send(
    port: &mut dyn Port,
    image: &RamImage,
    tell: &mut dyn FnMut(u64, u64),
) -> Outcome<Started> {
    let data = &image.data;
    greet(port)?;
    for byte in [0x0a, 0x50, 0x05] {
        exchange(port, &[byte], &[!byte])?;
    }
    exchange(port, &[SEND_IMAGE], &[SEND_IMAGE])?;
    for value in [ADDRESS, data.len() as u32, 0] {
        let bytes = value.to_be_bytes();
        exchange(port, &bytes, &bytes)?;
    }
    require(
        port,
        &[0, 0],
        STATUS_WAIT,
        "The Echo refused the image before it was sent. Nothing was started.",
    )?;
    let total = data.len() as u64;
    let mut done = 0;
    for chunk in data.chunks(CHUNK) {
        write(port, chunk)?;
        done += chunk.len() as u64;
        tell(done, total);
    }
    require(
        port,
        &checksum(data),
        CHECKSUM_WAIT,
        "The Echo did not confirm that the image arrived undamaged. It was not started.",
    )?;
    require(
        port,
        &[0, 0],
        STATUS_WAIT,
        "The Echo refused the image after it was sent. It was not started.",
    )?;
    exchange(port, &[JUMP], &[JUMP])?;
    write(port, &JUMP_ARGUMENT)?;
    let wanted = [&JUMP_ARGUMENT[..], &[0, 0]].concat();
    match reply(port, &wanted, STATUS_WAIT) {
        Ok(Reply::Right) => Ok(Started::Confirmed),
        Ok(Reply::Silent) | Err(_) => Ok(Started::Unknown),
        Ok(Reply::Wrong) => Err(refuse(
            "The Echo did not accept the order to start the image. The image was refused or the window closed.",
        )),
    }
}
