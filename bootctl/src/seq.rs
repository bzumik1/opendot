use crate::record::{SEQ_FIRST, SEQ_LAST};

pub fn is_newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

pub fn next(seq: u32) -> u32 {
    if (SEQ_FIRST..SEQ_LAST).contains(&seq) {
        seq + 1
    } else {
        SEQ_FIRST
    }
}

pub fn select(seq0: Option<u32>, seq1: Option<u32>) -> Option<usize> {
    match (seq0, seq1) {
        (Some(a), Some(b)) => Some(if is_newer(b, a) { 1 } else { 0 }),
        (Some(_), None) => Some(0),
        (None, Some(_)) => Some(1),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_skips_reserved_values() {
        assert_eq!(next(1), 2);
        assert_eq!(next(0x7fff_ffff), 0x8000_0000);
        assert_eq!(next(0xffff_fffd), 0xffff_fffe);
        assert_eq!(next(0xffff_fffe), 1);
        assert_eq!(next(0), 1);
        assert_eq!(next(0xffff_ffff), 1);
    }

    #[test]
    fn next_is_always_newer_for_valid_seq() {
        for s in [
            1u32,
            2,
            0x7fff_fffe,
            0x7fff_ffff,
            0x8000_0000,
            0xffff_fffd,
            0xffff_fffe,
        ] {
            assert!(is_newer(next(s), s), "{s:#x}");
            assert!(!is_newer(s, next(s)), "{s:#x}");
        }
    }

    #[test]
    fn select_ties_and_wrap() {
        assert_eq!(select(Some(5), Some(5)), Some(0));
        assert_eq!(select(Some(5), Some(6)), Some(1));
        assert_eq!(select(Some(6), Some(5)), Some(0));
        assert_eq!(select(Some(0xffff_fffe), Some(1)), Some(1));
        assert_eq!(select(Some(1), Some(0xffff_fffe)), Some(0));
        assert_eq!(select(Some(1), Some(0x8000_0001)), Some(0));
        assert_eq!(select(Some(0x8000_0001), Some(1)), Some(0));
        assert_eq!(select(None, Some(3)), Some(1));
        assert_eq!(select(None, None), None);
    }
}
