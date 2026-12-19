#![forbid(unsafe_code)]

pub use real::*;

pub mod identity {
    use core::fmt::Write as _;

    pub use real::identity::*;

    pub fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    }

    pub fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
        let digit = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        if text.len() != 2 * N {
            return None;
        }
        let mut out = [0; N];
        for (to, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
            *to = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        Some(out)
    }
}
