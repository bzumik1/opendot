use crate::api::Outcome;
use crate::core::stop::plain;
use sha2::{Digest, Sha256};

pub type Hasher = Sha256;

pub fn hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}

pub fn unhex(text: &str) -> Outcome<Vec<u8>> {
    let raw = text.as_bytes();
    if !raw.len().is_multiple_of(2) || raw.iter().any(|b| !matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(plain("not lowercase hex"));
    }
    let digit = |b: u8| if b <= b'9' { b - b'0' } else { b - b'a' + 10 };
    Ok(raw
        .chunks(2)
        .map(|pair| digit(pair[0]) << 4 | digit(pair[1]))
        .collect())
}

pub fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn sha(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

pub fn hasher() -> Hasher {
    Sha256::new()
}

pub fn finish(hasher: Hasher) -> String {
    hex(&hasher.finalize())
}

pub fn random(length: usize) -> Vec<u8> {
    let mut out = vec![0u8; length];
    getrandom::fill(&mut out).expect("the system random source failed");
    out
}

pub fn nonce() -> String {
    hex(&random(8))
}

pub fn padded(length: usize) -> Vec<u8> {
    vec![0xff; length]
}

const fn table() -> [u32; 256] {
    let mut out = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        out[n] = c;
        n += 1;
    }
    out
}

static TABLE: [u32; 256] = table();

pub fn crc_raw(data: &[u8]) -> u32 {
    crc_update(0xffff_ffff, data)
}

pub fn crc_update(mut c: u32, data: &[u8]) -> u32 {
    for byte in data {
        c = TABLE[((c ^ *byte as u32) & 0xff) as usize] ^ (c >> 8);
    }
    c
}

pub fn crc32(data: &[u8]) -> u32 {
    crc_raw(data) ^ 0xffff_ffff
}

pub fn le16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
}

pub fn le32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

pub fn le64(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

pub fn be32(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
}

pub fn clean(value: &str, limit: usize) -> String {
    value
        .chars()
        .filter(|c| {
            !matches!(*c as u32,
                0x00..=0x1f | 0x7f..=0x9f | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x2069 | 0xfeff)
        })
        .take(limit)
        .collect()
}

pub fn text(data: &[u8]) -> Outcome<String> {
    String::from_utf8(data.to_vec()).map_err(|_| plain("a file is not valid text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn hex_round_trip_and_refusals() {
        assert_eq!(unhex("00ff10").unwrap(), vec![0, 255, 16]);
        assert!(unhex("00FF").is_err());
        assert!(unhex("abc").is_err());
        assert_eq!(hex(&[1, 0xab]), "01ab");
    }

    #[test]
    fn clean_removes_control_and_marks() {
        assert_eq!(clean("a\u{0}b\u{202e}c\u{7f}d", 200), "abcd");
        assert_eq!(clean("abcdef", 3), "abc");
    }
}
