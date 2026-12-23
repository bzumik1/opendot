use std::fmt;

use crate::{CLEAN_SAMPLES, MICS_SAMPLES, REFERENCE_SAMPLES};

pub const MAGIC: [u8; 4] = *b"ODMI";
pub const VERSION: u8 = 1;
pub const HEADER_BYTES: usize = 24;
pub const MICS_BYTES: usize = MICS_SAMPLES * 4;
pub const REFERENCE_BYTES: usize = REFERENCE_SAMPLES * 4;
pub const CLEAN_BYTES: usize = CLEAN_SAMPLES * 2;

const CHECKED_BYTES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    AudioPcm,
    RefPcm,
    MuteReset,
    Ping,
    Pong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    Magic,
    Version(u8),
    Reserved,
    Kind(u8),
    Unexpected(Kind),
    Length(u32),
    Sequence(u64),
    Checksum,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Magic => write!(f, "bad magic"),
            Self::Version(version) => write!(f, "protocol version {version}"),
            Self::Reserved => write!(f, "reserved bits set"),
            Self::Kind(kind) => write!(f, "unknown frame type {kind}"),
            Self::Unexpected(kind) => write!(f, "unexpected {kind:?} frame"),
            Self::Length(length) => write!(f, "payload length {length}"),
            Self::Sequence(sequence) => write!(f, "sequence number {sequence}"),
            Self::Checksum => write!(f, "bad checksum"),
        }
    }
}

impl std::error::Error for FrameError {}

impl Kind {
    pub const fn code(self) -> u8 {
        match self {
            Self::AudioPcm => 1,
            Self::RefPcm => 2,
            Self::MuteReset => 3,
            Self::Ping => 4,
            Self::Pong => 5,
        }
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::AudioPcm),
            2 => Some(Self::RefPcm),
            3 => Some(Self::MuteReset),
            4 => Some(Self::Ping),
            5 => Some(Self::Pong),
            _ => None,
        }
    }

    pub const fn reply_bytes(self) -> Option<usize> {
        match self {
            Self::AudioPcm => Some(CLEAN_BYTES),
            Self::MuteReset | Self::Pong => Some(0),
            Self::RefPcm | Self::Ping => None,
        }
    }
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut rest: &mut [u32] = &mut table;
    let mut byte = 0u32;
    while let [entry, tail @ ..] = rest {
        let mut value = byte;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                0xEDB8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
            bit += 1;
        }
        *entry = value;
        byte += 1;
        rest = tail;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

pub fn crc32(parts: [&[u8]; 2]) -> u32 {
    !parts.into_iter().flatten().fold(u32::MAX, |crc, byte| {
        let [low, ..] = crc.to_le_bytes();
        CRC_TABLE
            .get(usize::from(low ^ byte))
            .map_or(crc, |entry| entry ^ (crc >> 8))
    })
}

pub fn header(kind: Kind, sequence: u64, payload: &[u8]) -> Option<[u8; HEADER_BYTES]> {
    let length = u32::try_from(payload.len()).ok()?.to_le_bytes();
    let mut bytes = [0; HEADER_BYTES];
    let (checked, crc) = bytes.split_at_mut(CHECKED_BYTES);
    let fields = MAGIC
        .into_iter()
        .chain([VERSION, kind.code(), 0, 0])
        .chain(length)
        .chain(sequence.to_le_bytes());
    for (byte, value) in checked.iter_mut().zip(fields) {
        *byte = value;
    }
    crc.copy_from_slice(&crc32([checked, payload]).to_le_bytes());
    Some(bytes)
}

pub fn check_reply_header(
    bytes: &[u8; HEADER_BYTES],
    expected: Kind,
    sequence: u64,
) -> Result<usize, FrameError> {
    let [
        m0,
        m1,
        m2,
        m3,
        version,
        code,
        r0,
        r1,
        l0,
        l1,
        l2,
        l3,
        s0,
        s1,
        s2,
        s3,
        s4,
        s5,
        s6,
        s7,
        ..,
    ] = *bytes;
    if [m0, m1, m2, m3] != MAGIC {
        return Err(FrameError::Magic);
    }
    if version != VERSION {
        return Err(FrameError::Version(version));
    }
    if [r0, r1] != [0, 0] {
        return Err(FrameError::Reserved);
    }
    let kind = Kind::from_code(code).ok_or(FrameError::Kind(code))?;
    let received = u32::from_le_bytes([l0, l1, l2, l3]);
    let length = kind.reply_bytes().ok_or(FrameError::Unexpected(kind))?;
    if kind != expected {
        return Err(FrameError::Unexpected(kind));
    }
    if usize::try_from(received) != Ok(length) {
        return Err(FrameError::Length(received));
    }
    let received = u64::from_le_bytes([s0, s1, s2, s3, s4, s5, s6, s7]);
    if received != sequence {
        return Err(FrameError::Sequence(received));
    }
    Ok(length)
}

pub fn check_payload(bytes: &[u8; HEADER_BYTES], payload: &[u8]) -> Result<(), FrameError> {
    let (checked, crc) = bytes.split_at(CHECKED_BYTES);
    if crc == crc32([checked, payload]).to_le_bytes() {
        Ok(())
    } else {
        Err(FrameError::Checksum)
    }
}
