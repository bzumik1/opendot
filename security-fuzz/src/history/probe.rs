use super::*;
use crate::source::Source;

pub fn record(data: &[u8]) {
    if let Some(record) = Record::decode(data) {
        assert!(record.faults.len() <= FAULTS);
        assert_eq!(record.encode().as_deref(), Some(data));
    }
    let mut source = Source::new(data);
    let boot = source.text(&["0", "a", "-", "0123456789ab", "f"]);
    let count = source.below(FAULTS + 3);
    let record = Record {
        boot: boot.chars().filter(|c| !c.is_control()).collect(),
        held: source.bool(),
        faults: (0..count).map(|_| source.number()).collect(),
    };
    let Some(mut bytes) = record.encode() else {
        return;
    };
    let kept = Record::decode(&bytes);
    if record.faults.len() <= FAULTS {
        assert_eq!(kept.as_ref(), Some(&record));
    } else {
        assert_eq!(kept, None);
    }
    let at = source.below(SIZE);
    bytes[at] ^= source.byte().max(1);
    assert_eq!(Record::decode(&bytes), None, "a changed byte was not seen");
}
