use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::thread::sleep;
use std::time::Duration;

use mic_ipc::CLEAN_SAMPLES;
use mic_ipc::frame::{HEADER_BYTES, Kind, header};

fn flip(bytes: &mut [u8], index: usize) {
    if let Some(byte) = bytes.get_mut(index) {
        *byte ^= 0x40;
    }
}

fn faulty(kind: Kind, sequence: u64, payload: &[u8], fault: &str) -> io::Result<Vec<u8>> {
    let build = |kind, sequence, payload: &[u8]| {
        let mut bytes = header(kind, sequence, payload)
            .ok_or(io::ErrorKind::InvalidInput)?
            .to_vec();
        bytes.extend_from_slice(payload);
        io::Result::Ok(bytes)
    };
    let mut bytes = build(kind, sequence, payload)?;
    match fault {
        "magic" => flip(&mut bytes, 0),
        "version" => flip(&mut bytes, 4),
        "kind" => flip(&mut bytes, 5),
        "reserved" => flip(&mut bytes, 6),
        "checksum" => flip(&mut bytes, 20),
        "corrupt" => {
            let last = bytes.len().saturating_sub(1);
            flip(&mut bytes, last);
        }
        "oversized" => {
            for index in 8..12 {
                if let Some(byte) = bytes.get_mut(index) {
                    *byte = 0xFF;
                }
            }
        }
        "long" => bytes = build(kind, sequence, &[payload, &[0; 2]].concat())?,
        "sequence" => bytes = build(kind, sequence.wrapping_add(1), payload)?,
        "swapped" => {
            let other = if kind == Kind::Pong {
                Kind::MuteReset
            } else {
                Kind::Pong
            };
            bytes = build(other, sequence, &[])?;
        }
        "truncated" => bytes.truncate(HEADER_BYTES / 2),
        "extra" => bytes.extend_from_slice(&[0x55; 700]),
        _ => {}
    }
    Ok(bytes)
}

fn main() -> io::Result<ExitCode> {
    let mut args = std::env::args().skip(1);
    let phase = args.next().unwrap_or_default();
    let fault = args.next().unwrap_or_default();
    let mut stream = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    loop {
        let mut head = [0; HEADER_BYTES];
        stream.read_exact(&mut head)?;
        let [_, _, _, _, _, code, _, _, l0, l1, l2, l3, sequence @ ..] = head;
        let mut body = vec![0; u32::from_le_bytes([l0, l1, l2, l3]) as usize];
        stream.read_exact(&mut body)?;
        let sequence = sequence
            .first_chunk::<8>()
            .map_or(0, |bytes| u64::from_le_bytes(*bytes));
        let (now, reply, payload) = match Kind::from_code(code) {
            Some(Kind::Ping) => ("start", Kind::Pong, Vec::new()),
            Some(Kind::MuteReset) => ("reset", Kind::MuteReset, Vec::new()),
            Some(Kind::AudioPcm) => ("audio", Kind::AudioPcm, [0x21, 0x43].repeat(CLEAN_SAMPLES)),
            _ => {
                if phase == "reference" {
                    return Ok(ExitCode::from(3));
                }
                continue;
            }
        };
        let fault = if phase == now { fault.as_str() } else { "" };
        match fault {
            "silent" => continue,
            "exit" => return Ok(ExitCode::from(77)),
            "dribble" => {
                for byte in faulty(reply, sequence, &payload, "")? {
                    stream.write_all(&[byte])?;
                    sleep(Duration::from_millis(5));
                }
            }
            _ => stream.write_all(&faulty(reply, sequence, &payload, fault)?)?,
        }
        if fault == "truncated" {
            return Ok(ExitCode::SUCCESS);
        }
    }
}
