use crate::crc::crc32;
use crate::slot::Slot;

pub const MAGIC: u32 = 0x5242_444f;
pub const VERSION: u16 = 1;
pub const LENGTH: u16 = 64;
pub const RECORD_LEN: usize = 64;
pub const CRC_OFFSET: usize = 60;
pub const LEB_SIZE: usize = 4096;
pub const PAD_BYTE: u8 = 0xff;

pub const FLAG_SLOT_A_BOOTABLE: u8 = 0x01;
pub const FLAG_SLOT_B_BOOTABLE: u8 = 0x02;
pub const FLAG_FALLBACK_ALLOWED: u8 = 0x04;

pub const MAX_FAIL_MIN: u8 = 1;
pub const MAX_FAIL_MAX: u8 = 7;
pub const MAX_FAIL_DEFAULT: u8 = 3;

pub const SEQ_FIRST: u32 = 1;
pub const SEQ_LAST: u32 = 0xffff_fffe;

pub type BuildId = [u8; 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    TooShort,
    Magic,
    Version,
    Length,
    Crc,
    Seq,
    ActiveSlot,
    ActiveNotBootable,
    MaxFail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordError {
    Seq,
    ActiveNotBootable,
    MaxFail,
    UnknownFlags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub seq: u32,
    pub active: Slot,
    pub flags: u8,
    pub max_fail: u8,
    pub commit_time: u64,
    pub build_id: [BuildId; 2],
}

fn get_le16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn get_le32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn get_le64(buf: &[u8], off: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&buf[off..off + 8]);
    u64::from_le_bytes(b)
}

fn sane(seq: u32, active: u8, flags: u8, max_fail: u8) -> Result<Slot, ParseError> {
    if seq == 0 || seq == 0xffff_ffff {
        return Err(ParseError::Seq);
    }
    let slot = Slot::from_index(active).ok_or(ParseError::ActiveSlot)?;
    if flags & slot.bootable_flag() == 0 {
        return Err(ParseError::ActiveNotBootable);
    }
    if !(MAX_FAIL_MIN..=MAX_FAIL_MAX).contains(&max_fail) {
        return Err(ParseError::MaxFail);
    }
    Ok(slot)
}

pub fn parse(buf: &[u8]) -> Result<Record, ParseError> {
    if buf.len() < RECORD_LEN {
        return Err(ParseError::TooShort);
    }
    if get_le32(buf, 0) != MAGIC {
        return Err(ParseError::Magic);
    }
    if get_le16(buf, 4) != VERSION {
        return Err(ParseError::Version);
    }
    if get_le16(buf, 6) != LENGTH {
        return Err(ParseError::Length);
    }
    if get_le32(buf, CRC_OFFSET) != crc32(&buf[..CRC_OFFSET]) {
        return Err(ParseError::Crc);
    }
    let seq = get_le32(buf, 8);
    let flags = buf[13];
    let max_fail = buf[14];
    let active = sane(seq, buf[12], flags, max_fail)?;
    let mut build_id = [[0u8; 8]; 2];
    build_id[0].copy_from_slice(&buf[24..32]);
    build_id[1].copy_from_slice(&buf[32..40]);
    Ok(Record {
        seq,
        active,
        flags,
        max_fail,
        commit_time: get_le64(buf, 16),
        build_id,
    })
}

impl Record {
    pub fn is_bootable(&self, slot: Slot) -> bool {
        self.flags & slot.bootable_flag() != 0
    }

    pub fn fallback_allowed(&self) -> bool {
        self.flags & FLAG_FALLBACK_ALLOWED != 0
    }

    pub fn validate(&self) -> Result<(), RecordError> {
        if self.flags & !(FLAG_SLOT_A_BOOTABLE | FLAG_SLOT_B_BOOTABLE | FLAG_FALLBACK_ALLOWED) != 0
        {
            return Err(RecordError::UnknownFlags);
        }
        match sane(self.seq, self.active.index(), self.flags, self.max_fail) {
            Ok(_) => Ok(()),
            Err(ParseError::Seq) => Err(RecordError::Seq),
            Err(ParseError::ActiveNotBootable) => Err(RecordError::ActiveNotBootable),
            Err(_) => Err(RecordError::MaxFail),
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, RecordError> {
        self.validate()?;
        let mut buf = vec![PAD_BYTE; LEB_SIZE];
        buf[..RECORD_LEN].fill(0);
        buf[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        buf[4..6].copy_from_slice(&VERSION.to_le_bytes());
        buf[6..8].copy_from_slice(&LENGTH.to_le_bytes());
        buf[8..12].copy_from_slice(&self.seq.to_le_bytes());
        buf[12] = self.active.index();
        buf[13] = self.flags;
        buf[14] = self.max_fail;
        buf[16..24].copy_from_slice(&self.commit_time.to_le_bytes());
        buf[24..32].copy_from_slice(&self.build_id[0]);
        buf[32..40].copy_from_slice(&self.build_id[1]);
        let crc = crc32(&buf[..CRC_OFFSET]);
        buf[CRC_OFFSET..RECORD_LEN].copy_from_slice(&crc.to_le_bytes());
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub const GOLDEN: [u8; 64] = [
        0x4f, 0x44, 0x42, 0x52, 0x01, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x00, 0x01, 0x07, 0x03,
        0x00, 0x00, 0xe4, 0x66, 0x67, 0x00, 0x00, 0x00, 0x00, 0x67, 0x45, 0x23, 0x01, 0x00, 0x00,
        0x00, 0x00, 0xef, 0xcd, 0xab, 0x89, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0xf1, 0x82, 0x69, 0x16,
    ];

    fn golden_record() -> Record {
        Record {
            seq: 7,
            active: Slot::B,
            flags: 0x07,
            max_fail: 3,
            commit_time: 0x6766_e400,
            build_id: [
                [0x67, 0x45, 0x23, 0x01, 0, 0, 0, 0],
                [0xef, 0xcd, 0xab, 0x89, 0, 0, 0, 0],
            ],
        }
    }

    #[test]
    fn golden_matches_c_test_vector() {
        let enc = golden_record().encode().unwrap();
        assert_eq!(&enc[..64], &GOLDEN[..]);
        assert!(enc[64..].iter().all(|&b| b == PAD_BYTE));
        assert_eq!(crc32(&GOLDEN[..60]), 0x1669_82f1);
        assert_eq!(parse(&GOLDEN).unwrap(), golden_record());
    }

    #[test]
    fn every_single_bit_flip_is_rejected() {
        for bit in 0..(64 * 8) {
            let mut buf = GOLDEN;
            buf[bit / 8] ^= 1 << (bit % 8);
            assert!(parse(&buf).is_err(), "bit {bit}");
        }
    }

    #[test]
    fn short_and_erased_buffers_are_rejected() {
        assert_eq!(parse(&GOLDEN[..63]), Err(ParseError::TooShort));
        assert_eq!(parse(&[0xff; LEB_SIZE]), Err(ParseError::Magic));
        assert_eq!(parse(&[0x00; LEB_SIZE]), Err(ParseError::Magic));
    }

    #[test]
    fn encode_refuses_records_uboot_would_reject() {
        let mut r = golden_record();
        r.seq = 0;
        assert_eq!(r.encode(), Err(RecordError::Seq));
        r.seq = 0xffff_ffff;
        assert_eq!(r.encode(), Err(RecordError::Seq));
        let mut r = golden_record();
        r.flags = FLAG_SLOT_A_BOOTABLE;
        assert_eq!(r.encode(), Err(RecordError::ActiveNotBootable));
        let mut r = golden_record();
        r.max_fail = 0;
        assert_eq!(r.encode(), Err(RecordError::MaxFail));
        r.max_fail = 8;
        assert_eq!(r.encode(), Err(RecordError::MaxFail));
        let mut r = golden_record();
        r.flags |= 0x08;
        assert_eq!(r.encode(), Err(RecordError::UnknownFlags));
    }

    #[test]
    fn reserved_bytes_are_covered_by_crc_but_not_interpreted() {
        let mut buf = GOLDEN;
        buf[15] = 0x5a;
        buf[45] = 0xa5;
        let crc = crc32(&buf[..60]);
        buf[60..64].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(parse(&buf).unwrap(), golden_record());
    }
}
