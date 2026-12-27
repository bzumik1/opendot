use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum First {
    A,
    B,
    Unclear,
}

const RECORD: usize = 0x360;
const MAGIC: [u8; 4] = [0x00, 0x41, 0x42, 0x42];

pub fn first_copy(misc: &[u8]) -> First {
    let Some(record) = misc.get(RECORD..RECORD + 8) else {
        return First::Unclear;
    };
    let (a, b) = (record[5], record[6]);
    let (top, entry) = if b & 15 > a & 15 {
        (First::B, b)
    } else {
        (First::A, a)
    };
    if record[..4] == MAGIC && entry & 15 > 0 && entry & 0x80 != 0 {
        top
    } else {
        First::Unclear
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn misc(a: u8, b: u8) -> Vec<u8> {
        let mut data = vec![0xff; 4096];
        data[RECORD..RECORD + 8].copy_from_slice(&[0, 0x41, 0x42, 0x42, 1, a, b, 0]);
        data
    }

    #[test]
    fn only_a_successful_top_copy_is_certain() {
        for (a, b, first) in [
            (0x8f, 0x8e, First::A),
            (0x8e, 0x8f, First::B),
            (0x8f, 0x8f, First::A),
            (0x8f, 0x0e, First::A),
            (0x8e, 0x1f, First::Unclear),
            (0x3f, 0x3e, First::Unclear),
            (0x80, 0x80, First::Unclear),
        ] {
            assert_eq!(first_copy(&misc(a, b)), first, "{a:02x} {b:02x}");
        }
    }

    #[test]
    fn no_record_is_unclear() {
        let mut other = misc(0x8f, 0x8e);
        other[RECORD] = 1;
        for data in [other, vec![0xff; 4096], Vec::new(), vec![0; RECORD + 7]] {
            assert_eq!(first_copy(&data), First::Unclear);
        }
    }
}
