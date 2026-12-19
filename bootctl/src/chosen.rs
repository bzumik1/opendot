use crate::slot::Slot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootReason {
    Normal,
    Trial,
    Key,
    TrialFailed,
    TrialLoadFailed,
    Fallback,
    FallbackLoadFailed,
    Manual,
    BothFailing,
    NoRecord,
}

impl BootReason {
    pub const ALL: [BootReason; 10] = [
        BootReason::Normal,
        BootReason::Trial,
        BootReason::Key,
        BootReason::TrialFailed,
        BootReason::TrialLoadFailed,
        BootReason::Fallback,
        BootReason::FallbackLoadFailed,
        BootReason::Manual,
        BootReason::BothFailing,
        BootReason::NoRecord,
    ];

    pub fn name(self) -> &'static str {
        match self {
            BootReason::Normal => "normal",
            BootReason::Trial => "trial",
            BootReason::Key => "key",
            BootReason::TrialFailed => "trial-failed",
            BootReason::TrialLoadFailed => "trial-load-failed",
            BootReason::Fallback => "fallback",
            BootReason::FallbackLoadFailed => "fallback-load-failed",
            BootReason::Manual => "manual",
            BootReason::BothFailing => "both-failing",
            BootReason::NoRecord => "no-record",
        }
    }

    pub fn from_name(name: &str) -> Option<BootReason> {
        BootReason::ALL.into_iter().find(|r| r.name() == name)
    }

    pub fn is_trial(self) -> bool {
        matches!(self, BootReason::Trial | BootReason::Key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChosenError {
    NotOpenDotUboot,
    Missing(&'static str),
    Malformed(&'static str),
    Inconsistent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootInfo {
    pub slot: Slot,
    pub reason: BootReason,
    pub trial: bool,
    pub fail_count: u32,
    pub record_seq: u32,
}

fn string_prop<'a>(raw: &'a [u8], name: &'static str) -> Result<&'a str, ChosenError> {
    let body = raw.strip_suffix(&[0]).ok_or(ChosenError::Malformed(name))?;
    if body.contains(&0) {
        return Err(ChosenError::Malformed(name));
    }
    core::str::from_utf8(body).map_err(|_| ChosenError::Malformed(name))
}

fn u32_prop(raw: &[u8], name: &'static str) -> Result<u32, ChosenError> {
    let cell: [u8; 4] = raw.try_into().map_err(|_| ChosenError::Malformed(name))?;
    Ok(u32::from_be_bytes(cell))
}

impl BootInfo {
    pub fn from_chosen<'a, F>(get: F) -> Result<BootInfo, ChosenError>
    where
        F: Fn(&str) -> Option<&'a [u8]>,
    {
        const SLOT: &str = "opendot,slot";
        const REASON: &str = "opendot,boot-reason";
        const TRIAL: &str = "opendot,trial";
        const FAIL: &str = "opendot,fail-count";
        const SEQ: &str = "opendot,record-seq";

        let slot = get(SLOT).ok_or(ChosenError::NotOpenDotUboot)?;
        let slot =
            Slot::from_letter(string_prop(slot, SLOT)?).ok_or(ChosenError::Malformed(SLOT))?;
        let reason = string_prop(get(REASON).ok_or(ChosenError::Missing(REASON))?, REASON)?;
        let reason = BootReason::from_name(reason).ok_or(ChosenError::Malformed(REASON))?;
        let trial = match u32_prop(get(TRIAL).ok_or(ChosenError::Missing(TRIAL))?, TRIAL)? {
            0 => false,
            1 => true,
            _ => return Err(ChosenError::Malformed(TRIAL)),
        };
        let fail_count = u32_prop(get(FAIL).ok_or(ChosenError::Missing(FAIL))?, FAIL)?;
        if fail_count > u32::from(crate::uboot::FAIL_COUNT_MAX) {
            return Err(ChosenError::Malformed(FAIL));
        }
        let record_seq = u32_prop(get(SEQ).ok_or(ChosenError::Missing(SEQ))?, SEQ)?;
        if trial != reason.is_trial() {
            return Err(ChosenError::Inconsistent);
        }
        if reason == BootReason::NoRecord && record_seq != 0 {
            return Err(ChosenError::Inconsistent);
        }
        Ok(BootInfo {
            slot,
            reason,
            trial,
            fail_count,
            record_seq,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn props(slot: &str, reason: &str, trial: u32, fc: u32, seq: u32) -> BTreeMap<String, Vec<u8>> {
        let mut m = BTreeMap::new();
        m.insert("opendot,slot".into(), format!("{slot}\0").into_bytes());
        m.insert(
            "opendot,boot-reason".into(),
            format!("{reason}\0").into_bytes(),
        );
        m.insert("opendot,trial".into(), trial.to_be_bytes().to_vec());
        m.insert("opendot,fail-count".into(), fc.to_be_bytes().to_vec());
        m.insert("opendot,record-seq".into(), seq.to_be_bytes().to_vec());
        m
    }

    fn parse(m: &BTreeMap<String, Vec<u8>>) -> Result<BootInfo, ChosenError> {
        BootInfo::from_chosen(|k| m.get(k).map(|v| v.as_slice()))
    }

    #[test]
    fn parses_a_fallback_boot() {
        let info = parse(&props("b", "fallback", 0, 3, 6)).unwrap();
        assert_eq!(info.slot, Slot::B);
        assert_eq!(info.reason, BootReason::Fallback);
        assert!(!info.trial);
        assert_eq!(info.fail_count, 3);
        assert_eq!(info.record_seq, 6);
    }

    #[test]
    fn stock_loader_has_no_chosen() {
        assert_eq!(parse(&BTreeMap::new()), Err(ChosenError::NotOpenDotUboot));
    }

    #[test]
    fn malformed_and_inconsistent_properties_fail_closed() {
        let mut m = props("a", "trial", 1, 0, 5);
        m.insert("opendot,trial".into(), vec![0, 0, 0, 2]);
        assert_eq!(parse(&m), Err(ChosenError::Malformed("opendot,trial")));
        let mut m = props("a", "trial", 1, 0, 5);
        m.insert("opendot,trial".into(), vec![0, 0, 1]);
        assert_eq!(parse(&m), Err(ChosenError::Malformed("opendot,trial")));
        let mut m = props("a", "normal", 0, 0, 5);
        m.insert("opendot,slot".into(), b"a".to_vec());
        assert_eq!(parse(&m), Err(ChosenError::Malformed("opendot,slot")));
        assert_eq!(
            parse(&props("c", "normal", 0, 0, 5)),
            Err(ChosenError::Malformed("opendot,slot"))
        );
        assert_eq!(
            parse(&props("a", "trial", 0, 0, 5)),
            Err(ChosenError::Inconsistent)
        );
        assert_eq!(
            parse(&props("a", "normal", 1, 0, 5)),
            Err(ChosenError::Inconsistent)
        );
        assert_eq!(
            parse(&props("a", "no-record", 0, 0, 5)),
            Err(ChosenError::Inconsistent)
        );
        assert!(parse(&props("a", "trial-failed", 0, 0, 0)).is_ok());
        assert_eq!(
            parse(&props("a", "diagnostics", 0, 0, 5)),
            Err(ChosenError::Malformed("opendot,boot-reason"))
        );
        assert_eq!(
            parse(&props("a", "normal", 0, 16, 5)),
            Err(ChosenError::Malformed("opendot,fail-count"))
        );
        let mut m = props("a", "normal", 0, 0, 5);
        m.remove("opendot,record-seq");
        assert_eq!(parse(&m), Err(ChosenError::Missing("opendot,record-seq")));
    }
}
