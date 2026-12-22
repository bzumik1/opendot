use super::*;
use crate::{scratch::Scratch, source::Source};

const FIELDS: [(&str, &str); 22] = [
    ("ubi/ubi0/mtd_num", "7"),
    ("mtd/mtd7/name", "ubi0"),
    ("mtd/mtd7/type", "nand"),
    ("mtd/mtd7/size", "531365888"),
    ("mtd/mtd7/erasesize", "262144"),
    ("mtd/mtd7/writesize", "4096"),
    ("ubi/ubi0/eraseblock_size", ""),
    ("ubi/ubi0/min_io_size", "4096"),
    ("ubi/ubi0/volumes_count", "17"),
    ("ubi/ubi0_11/name", "cache"),
    ("ubi/ubi0_11/type", "dynamic"),
    ("ubi/ubi0_11/reserved_ebs", ""),
    ("ubi/ubi0_11/usable_eb_size", ""),
    ("ubi/ubi0_11/data_bytes", ""),
    ("ubi/ubi0_11/alignment", "1"),
    ("ubi/ubi0_11/upd_marker", "0"),
    ("ubi/ubi0_11/corrupted", "0"),
    ("ubi/ubi0_11/dev", "240:12"),
    ("ubi/ubi0/ro_mode", "0"),
    ("ubi/ubi0/offset", "0"),
    ("mtd/mtd7/flags", "0x0"),
    ("mtd/mtd7/offset", "3407872"),
];

const WORDS: [&str; 12] = [
    "0", "1", "7", "12", ":", "240", "+", " ", "\n", "4294967296", "-", "cache",
];

fn content(at: usize) -> String {
    let (path, value) = FIELDS[at];
    if !value.is_empty() {
        return value.to_owned();
    }
    match path.rsplit('/').next() {
        Some("reserved_ebs") => VOLUME_LEBS.to_string(),
        Some("data_bytes") => (VOLUME_LEBS * VOLUME_LEB_BYTES).to_string(),
        _ => VOLUME_LEB_BYTES.to_string(),
    }
}

pub fn identity(data: &[u8]) {
    let mut source = Source::new(data);
    let digits = source.text(&WORDS);
    let strict = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    let expected = digits.parse::<u32>().ok().filter(|_| strict);
    assert_eq!(number(&digits), expected);

    let scratch = Scratch::new().unwrap();
    for folder in ["ubi/ubi0", "ubi/ubi0_11", "mtd/mtd7"] {
        fs::create_dir_all(scratch.path().join(folder)).unwrap();
    }
    let changed = source.bool().then(|| source.below(FIELDS.len()));
    let mut fields: Vec<String> = (0..FIELDS.len()).map(content).collect();
    if let Some(at) = changed {
        fields[at] = source.text(&WORDS);
    }
    for ((path, _), text) in FIELDS.iter().zip(&fields) {
        fs::write(scratch.path().join(path), format!("{text}\n")).unwrap();
    }
    let found = identify(&scratch.path().join("ubi"), &scratch.path().join("mtd"));
    let same = changed.is_none_or(|at| at >= 19 || fields[at] == content(at));
    match found {
        Ok(target) => {
            assert_eq!(target.minor, 12);
            assert_eq!(target.read_only, fields[18] == "1");
            assert_eq!(fields[17].split(':').next().unwrap().parse(), Ok(target.major));
            assert!(same || matches!(changed, Some(0 | 17 | 18)));
            assert_eq!(fields[0].parse(), Ok(7));
        }
        Err(_) => assert!(!same),
    }
}
