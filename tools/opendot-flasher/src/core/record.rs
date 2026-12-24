use crate::api::Outcome;
use crate::core::bytes::{crc32, hex, le16, le32, le64, padded, sha, unhex};
use crate::core::plan::{RecordSpec, Slot, Which};
use crate::core::stop::plain;

const MAGIC: u32 = 0x5242_444f;
pub const NO_BUILD: &str = "0000000000000000";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotRecord {
    pub seq: u32,
    pub active: Slot,
    pub flags: u8,
    pub max_fail: u8,
    pub build_a: String,
    pub build_b: String,
}

pub struct Builds {
    pub old_a: String,
    pub old_b: String,
    pub new_a: String,
    pub new_b: String,
}

pub fn encode_record(record: &SlotRecord, commit_time: u64) -> Outcome<Vec<u8>> {
    if record.seq < 1 || record.seq > 0xffff_fffe {
        return Err(plain("bad sequence"));
    }
    let build_a = unhex(&record.build_a)?;
    let build_b = unhex(&record.build_b)?;
    if build_a.len() != 8 || build_b.len() != 8 {
        return Err(plain("bad build"));
    }
    let mut out = vec![0u8; 64];
    out[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    out[4..6].copy_from_slice(&1u16.to_le_bytes());
    out[6..8].copy_from_slice(&64u16.to_le_bytes());
    out[8..12].copy_from_slice(&record.seq.to_le_bytes());
    out[12] = if record.active == Slot::A { 0 } else { 1 };
    out[13] = record.flags;
    out[14] = record.max_fail;
    out[16..24].copy_from_slice(&commit_time.to_le_bytes());
    out[24..32].copy_from_slice(&build_a);
    out[32..40].copy_from_slice(&build_b);
    let sum = crc32(&out[..60]);
    out[60..64].copy_from_slice(&sum.to_le_bytes());
    Ok(out)
}

pub fn decode_record(data: &[u8]) -> Option<SlotRecord> {
    if data.len() < 64 {
        return None;
    }
    if le32(data, 0) != MAGIC || le16(data, 4) != 1 || le16(data, 6) != 64 {
        return None;
    }
    if le32(data, 60) != crc32(&data[..60]) {
        return None;
    }
    let seq = le32(data, 8);
    let active = data[12];
    let flags = data[13];
    let max_fail = data[14];
    if seq == 0 || seq == 0xffff_ffff || active > 1 || (flags >> active) & 1 == 0 {
        return None;
    }
    if !(1..=7).contains(&max_fail) {
        return None;
    }
    Some(SlotRecord {
        seq,
        active: if active == 0 { Slot::A } else { Slot::B },
        flags,
        max_fail,
        build_a: hex(&data[24..32]),
        build_b: hex(&data[32..40]),
    })
}

pub fn record_image(record: &SlotRecord, leb: usize) -> Outcome<Vec<u8>> {
    let mut one = padded(leb);
    one[..64].copy_from_slice(&encode_record(record, 0)?);
    let mut out = Vec::with_capacity(leb * 2);
    out.extend_from_slice(&one);
    out.extend_from_slice(&one);
    Ok(out)
}

pub fn read_record(image: &[u8], leb: usize) -> Option<SlotRecord> {
    if image.len() < leb + 64 {
        return None;
    }
    let first = &image[..64];
    let second = &image[leb..leb + 64];
    if first == second {
        decode_record(first)
    } else {
        None
    }
}

pub fn squashfs_length(head: &[u8]) -> Outcome<usize> {
    if head.len() < 96 || &head[0..4] != b"hsqs" {
        return Err(plain("not a SquashFS image"));
    }
    let used = le64(head, 40);
    if !(96..=0x4000_0000).contains(&used) {
        return Err(plain("bad SquashFS length"));
    }
    Ok((used as usize).div_ceil(4096) * 4096)
}

pub fn build_id(system: &[u8]) -> Outcome<String> {
    let used = squashfs_length(system)?;
    if used > system.len() {
        return Err(plain("the SquashFS image is cut off"));
    }
    if system[used..].iter().any(|byte| *byte != 0xff) {
        return Err(plain("data follows the SquashFS image"));
    }
    Ok(sha(&system[..used])[..16].to_owned())
}

pub fn plan_record(spec: &RecordSpec, present: u32, builds: &Builds) -> SlotRecord {
    let pick = |which: Option<Which>, old: &str, new: &str| match which {
        Some(Which::Old) => old.to_owned(),
        Some(Which::New) => new.to_owned(),
        None => NO_BUILD.to_owned(),
    };
    SlotRecord {
        seq: present.saturating_add(spec.offset),
        active: spec.active,
        flags: 4 | u8::from(spec.a.is_some()) | (u8::from(spec.b.is_some()) << 1),
        max_fail: 3,
        build_a: pick(spec.a, &builds.old_a, &builds.new_a),
        build_b: pick(spec.b, &builds.old_b, &builds.new_b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN: [u8; 64] = [
        0x4f, 0x44, 0x42, 0x52, 0x01, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x00, 0x01, 0x07, 0x03,
        0x00, 0x00, 0xe4, 0x66, 0x67, 0x00, 0x00, 0x00, 0x00, 0x67, 0x45, 0x23, 0x01, 0x00, 0x00,
        0x00, 0x00, 0xef, 0xcd, 0xab, 0x89, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0xf1, 0x82, 0x69, 0x16,
    ];

    fn golden() -> SlotRecord {
        SlotRecord {
            seq: 7,
            active: Slot::B,
            flags: 7,
            max_fail: 3,
            build_a: "6745230100000000".to_owned(),
            build_b: "efcdab8900000000".to_owned(),
        }
    }

    #[test]
    fn matches_the_boot_control_vector() {
        let mut want = GOLDEN.to_vec();
        want[16..24].copy_from_slice(&0x6766_e400u64.to_le_bytes());
        let sum = crc32(&want[..60]);
        want[60..64].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(sum, 0x1669_82f1);
        assert_eq!(
            encode_record(&golden(), 0x6766_e400).unwrap(),
            GOLDEN.to_vec()
        );
        assert_eq!(decode_record(&GOLDEN), Some(golden()));
        assert_eq!(want, GOLDEN.to_vec());
    }

    #[test]
    fn every_bit_flip_is_rejected() {
        for bit in 0..64 * 8 {
            let mut buf = GOLDEN;
            buf[bit / 8] ^= 1 << (bit % 8);
            assert!(decode_record(&buf).is_none(), "bit {bit}");
        }
    }

    #[test]
    fn short_and_erased_buffers_are_rejected() {
        assert!(decode_record(&GOLDEN[..63]).is_none());
        assert!(decode_record(&[0xff; 258048]).is_none());
        assert!(decode_record(&[0; 258048]).is_none());
    }

    #[test]
    fn encode_refuses_bad_sequences() {
        let mut r = golden();
        r.seq = 0;
        assert!(encode_record(&r, 0).is_err());
        r.seq = 0xffff_ffff;
        assert!(encode_record(&r, 0).is_err());
    }

    #[test]
    fn encode_refuses_builds_of_another_length() {
        for build in [
            "",
            "00",
            "67452301000000",
            "674523010000000000",
            "6745230100000g00",
        ] {
            let mut r = golden();
            r.build_a = build.to_owned();
            assert!(encode_record(&r, 0).is_err());
            let mut r = golden();
            r.build_b = build.to_owned();
            assert!(record_image(&r, 4096).is_err());
        }
    }

    #[test]
    fn a_sequence_past_the_end_is_refused_not_wrapped() {
        let spec = RecordSpec {
            offset: 3,
            active: Slot::A,
            a: Some(Which::Old),
            b: None,
        };
        let builds = Builds {
            old_a: "6745230100000000".to_owned(),
            old_b: NO_BUILD.to_owned(),
            new_a: NO_BUILD.to_owned(),
            new_b: NO_BUILD.to_owned(),
        };
        let last = plan_record(&spec, 0xffff_fffb, &builds);
        assert_eq!(last.seq, 0xffff_fffe);
        assert!(encode_record(&last, 0).is_ok());
        let past = plan_record(&spec, 0xffff_fffe, &builds);
        assert_eq!(past.seq, 0xffff_ffff);
        assert!(encode_record(&past, 0).is_err());
    }

    #[test]
    fn image_has_two_equal_padded_copies() {
        let leb = 258048;
        let image = record_image(&golden(), leb).unwrap();
        assert_eq!(image.len(), 2 * leb);
        assert!(image[64..leb].iter().all(|b| *b == 0xff));
        assert_eq!(image[..leb], image[leb..]);
        assert_eq!(read_record(&image, leb), Some(golden()));
        let mut torn = image.clone();
        torn[leb + 20] ^= 1;
        assert_eq!(read_record(&torn, leb), None);
    }

    #[test]
    fn squashfs_length_rounds_up() {
        let mut head = vec![0u8; 96];
        head[0..4].copy_from_slice(b"hsqs");
        head[40..48].copy_from_slice(&5000u64.to_le_bytes());
        assert_eq!(squashfs_length(&head).unwrap(), 8192);
        head[40..48].copy_from_slice(&50u64.to_le_bytes());
        assert!(squashfs_length(&head).is_err());
        assert!(squashfs_length(&[0; 96]).is_err());
    }

    #[test]
    fn build_id_checks_the_tail() {
        let mut image = vec![0xffu8; 12288];
        image[0..4].copy_from_slice(b"hsqs");
        image[4..40].fill(1);
        image[40..48].copy_from_slice(&5000u64.to_le_bytes());
        image[48..96].fill(2);
        image[5000..8192].fill(0);
        let id = build_id(&image).unwrap();
        assert_eq!(id.len(), 16);
        image[10000] = 0;
        assert!(build_id(&image).is_err());
        assert!(build_id(&image[..4096]).is_err());
    }
}
