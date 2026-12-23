use std::fmt;

use crate::slot::Slot;

pub const RECORD_AT: usize = 0x360;
pub const RECORD_LEN: usize = 8;
pub const READ_LEN: usize = RECORD_AT + RECORD_LEN;
pub const MAGIC: u32 = 0x4242_4100;
pub const VERSION: u8 = 1;
pub const RESERVES: usize = 3;

pub const TOP: u8 = 15;
pub const SECOND: u8 = 14;
pub const TRIAL_TRIES: u8 = 1;
const DEFAULT_TRIES: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub priority: u8,
    pub tries: u8,
    pub successful: bool,
}

impl Entry {
    pub const fn from_byte(byte: u8) -> Entry {
        Entry {
            priority: byte & 0x0f,
            tries: (byte >> 4) & 0x07,
            successful: byte & 0x80 != 0,
        }
    }

    pub const fn to_byte(self) -> u8 {
        (self.priority & 0x0f) | ((self.tries & 0x07) << 4) | ((self.successful as u8) << 7)
    }
}

pub const COMMITTED_TOP: Entry = Entry {
    priority: TOP,
    tries: 0,
    successful: true,
};
pub const COMMITTED_SECOND: Entry = Entry {
    priority: SECOND,
    tries: 0,
    successful: true,
};
pub const TRIAL_TOP: Entry = Entry {
    priority: TOP,
    tries: TRIAL_TRIES,
    successful: false,
};
pub const REJECTED_SECOND: Entry = Entry {
    priority: SECOND,
    tries: 0,
    successful: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bl2Record {
    pub version: u8,
    pub a: Entry,
    pub b: Entry,
    pub recovery_tries: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordFault {
    Short,
    Magic(u32),
    Version(u8),
    EqualPriorities,
}

impl fmt::Display for RecordFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordFault::Short => f.write_str("short"),
            RecordFault::Magic(magic) => write!(f, "magic {magic:#010x}"),
            RecordFault::Version(version) => write!(f, "version {version}"),
            RecordFault::EqualPriorities => f.write_str("equal-priorities"),
        }
    }
}

impl std::error::Error for RecordFault {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Stable { top: Slot },
    Armed { trial: Slot },
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Arm { trial: Slot },
    Commit { trial: Slot },
    Repair { top: Slot },
}

impl Bl2Record {
    pub fn decode(raw: &[u8]) -> Result<Bl2Record, RecordFault> {
        let raw: &[u8; RECORD_LEN] = raw
            .get(RECORD_AT..READ_LEN)
            .and_then(|r| r.try_into().ok())
            .ok_or(RecordFault::Short)?;
        let magic = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        if magic != MAGIC {
            return Err(RecordFault::Magic(magic));
        }
        Ok(Bl2Record {
            version: raw[4],
            a: Entry::from_byte(raw[5]),
            b: Entry::from_byte(raw[6]),
            recovery_tries: raw[7],
        })
    }

    pub fn encode(&self) -> [u8; RECORD_LEN] {
        let m = MAGIC.to_le_bytes();
        [
            m[0],
            m[1],
            m[2],
            m[3],
            self.version,
            self.a.to_byte(),
            self.b.to_byte(),
            self.recovery_tries,
        ]
    }

    pub const fn synthesized() -> Bl2Record {
        Bl2Record {
            version: VERSION,
            a: Entry {
                priority: TOP,
                tries: DEFAULT_TRIES,
                successful: false,
            },
            b: Entry {
                priority: SECOND,
                tries: DEFAULT_TRIES,
                successful: false,
            },
            recovery_tries: 0,
        }
    }

    pub fn entry(&self, slot: Slot) -> Entry {
        match slot {
            Slot::A => self.a,
            Slot::B => self.b,
        }
    }

    fn entry_mut(&mut self, slot: Slot) -> &mut Entry {
        match slot {
            Slot::A => &mut self.a,
            Slot::B => &mut self.b,
        }
    }

    pub fn top(&self) -> Slot {
        if self.a.priority > self.b.priority {
            Slot::A
        } else {
            Slot::B
        }
    }

    pub fn strict(raw: &[u8]) -> Result<Bl2Record, RecordFault> {
        let record = Bl2Record::decode(raw)?;
        if record.version != VERSION {
            return Err(RecordFault::Version(record.version));
        }
        if record.a.priority == record.b.priority {
            return Err(RecordFault::EqualPriorities);
        }
        Ok(record)
    }

    pub fn phase(&self) -> Phase {
        if self.a.priority == self.b.priority {
            return Phase::Other;
        }
        let top = self.top();
        if self.entry(top).successful {
            return Phase::Stable { top };
        }
        if self.entry(top) == TRIAL_TOP && self.entry(top.other()) == COMMITTED_SECOND {
            return Phase::Armed { trial: top };
        }
        Phase::Other
    }

    #[must_use]
    pub fn after(&self, change: Change) -> Bl2Record {
        let (top, first, second) = match change {
            Change::Arm { trial } => (trial, TRIAL_TOP, COMMITTED_SECOND),
            Change::Commit { trial } => (trial, COMMITTED_TOP, COMMITTED_SECOND),
            Change::Repair { top } => (top, COMMITTED_TOP, REJECTED_SECOND),
        };
        let mut next = *self;
        *next.entry_mut(top) = first;
        *next.entry_mut(top.other()) = second;
        next
    }
}

pub fn patched(leb: &[u8], record: &Bl2Record) -> Result<Vec<u8>, RecordFault> {
    Bl2Record::strict(leb)?;
    if record.a.priority == record.b.priority {
        return Err(RecordFault::EqualPriorities);
    }
    if record.version != VERSION {
        return Err(RecordFault::Version(record.version));
    }
    let mut next = leb.to_vec();
    next[RECORD_AT..READ_LEN].copy_from_slice(&record.encode());
    Ok(next)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub selected: Option<Slot>,
    pub booted: Slot,
    pub from_reserve: Option<usize>,
    pub writes: Option<Bl2Record>,
}

type Region<'a> = Option<&'a [u8]>;

fn effective(
    misc: Region<'_>,
    reserves: [Region<'_>; RESERVES],
) -> (Option<Bl2Record>, Option<usize>) {
    let main = misc.and_then(|raw| Bl2Record::decode(raw).ok());
    if let Some(record) = main
        && record.entry(record.top()).successful
    {
        return (main, None);
    }
    for (index, reserve) in reserves.into_iter().enumerate() {
        let Some(raw) = reserve else { continue };
        match Bl2Record::decode(raw) {
            Ok(record) => return (Some(record), Some(index)),
            Err(_) => break,
        }
    }
    (main, None)
}

pub fn select(misc: Region<'_>, reserves: [Region<'_>; RESERVES]) -> Selection {
    let (found, from_reserve) = effective(misc, reserves);
    let mut dirty = found.is_none();
    let mut record = found.unwrap_or(Bl2Record::synthesized());
    let done = |selected: Option<Slot>, writes| Selection {
        selected,
        booted: selected.unwrap_or(Slot::A),
        from_reserve,
        writes,
    };
    if record.a.priority == record.b.priority {
        let writes = (record.a.priority != 0).then(Bl2Record::synthesized);
        return done(None, writes);
    }
    let mut slot = record.top();
    let mut selected = Some(slot);
    if !record.entry(slot).successful {
        dirty = true;
        let entry = record.entry_mut(slot);
        if entry.tries > 0 {
            entry.tries -= 1;
        } else {
            entry.priority = 0;
            entry.successful = false;
            slot = slot.other();
            selected = (record.entry(slot).priority != 0).then_some(slot);
        }
    }
    done(selected, dirty.then_some(record))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leb(a: u8, b: u8) -> Vec<u8> {
        let mut raw: Vec<u8> = (0..4096u32).map(|i| (i * 7 + 3) as u8).collect();
        raw[RECORD_AT..READ_LEN].copy_from_slice(&[0x00, 0x41, 0x42, 0x42, 1, a, b, 0]);
        raw
    }

    fn page(record: Option<Bl2Record>) -> Vec<u8> {
        let mut raw = vec![0xff; 4096];
        if let Some(record) = record {
            raw[..READ_LEN].fill(0);
            raw[RECORD_AT..READ_LEN].copy_from_slice(&record.encode());
        }
        raw
    }

    fn blank() -> [Vec<u8>; RESERVES] {
        [page(None), page(None), page(None)]
    }

    fn boot(misc: &[u8], reserves: &mut [Vec<u8>; RESERVES]) -> Slot {
        let picked = select(
            Some(misc),
            [Some(&reserves[0]), Some(&reserves[1]), Some(&reserves[2])],
        );
        if let Some(record) = picked.writes {
            reserves[0] = page(Some(record));
        }
        picked.booted
    }

    #[test]
    fn the_entry_byte_round_trips() {
        for byte in 0..=u8::MAX {
            assert_eq!(Entry::from_byte(byte).to_byte(), byte);
        }
        assert_eq!(COMMITTED_TOP.to_byte(), 0x8f);
        assert_eq!(COMMITTED_SECOND.to_byte(), 0x8e);
        assert_eq!(TRIAL_TOP.to_byte(), 0x1f);
        assert_eq!(REJECTED_SECOND.to_byte(), 0x0e);
        assert_eq!(Entry::from_byte(0x3e), Bl2Record::synthesized().b);
    }

    #[test]
    fn the_backup_record_is_stable_on_a_and_never_dirty() {
        let misc = leb(0x8f, 0x3e);
        let record = Bl2Record::strict(&misc).unwrap();
        assert_eq!(record.phase(), Phase::Stable { top: Slot::A });
        assert_eq!(&misc[RECORD_AT..READ_LEN], &record.encode());
        let mut reserves = blank();
        for _ in 0..5 {
            assert_eq!(boot(&misc, &mut reserves), Slot::A);
        }
        assert_eq!(reserves, blank());
    }

    #[test]
    fn a_trial_gets_one_boot_and_then_falls_back_for_good() {
        for trial in [Slot::A, Slot::B] {
            let start = match trial {
                Slot::A => leb(0x0e, 0x8f),
                Slot::B => leb(0x8f, 0x0e),
            };
            let record = Bl2Record::strict(&start).unwrap();
            let armed = patched(&start, &record.after(Change::Arm { trial })).unwrap();
            assert_eq!(
                Bl2Record::strict(&armed).unwrap().phase(),
                Phase::Armed { trial }
            );
            let mut reserves = blank();
            assert_eq!(boot(&armed, &mut reserves), trial);
            for _ in 0..10 {
                assert_eq!(boot(&armed, &mut reserves), trial.other());
            }
        }
    }

    #[test]
    fn a_stale_reserve_starts_an_untested_slot_as_successful() {
        let start = leb(0x8f, 0x3e);
        let record = Bl2Record::strict(&start).unwrap();
        let to_b = record.after(Change::Arm { trial: Slot::B });
        let mut reserves = blank();
        assert_eq!(
            boot(&patched(&start, &to_b).unwrap(), &mut reserves),
            Slot::B
        );
        let on_b = to_b.after(Change::Commit { trial: Slot::B });
        let to_a = patched(&start, &on_b.after(Change::Arm { trial: Slot::A })).unwrap();

        let mut stale = reserves.clone();
        for _ in 0..10 {
            assert_eq!(boot(&to_a, &mut stale), Slot::A);
        }

        let mut erased = blank();
        assert_eq!(boot(&to_a, &mut erased), Slot::A);
        assert_eq!(boot(&to_a, &mut erased), Slot::B);
    }

    #[test]
    fn a_successful_top_hides_every_reserve() {
        let misc = leb(0x8f, 0x8e);
        for a in 0..=u8::MAX {
            let mut record = Bl2Record::synthesized();
            record.a = Entry::from_byte(a);
            record.b = COMMITTED_TOP;
            let reserve = page(Some(record));
            let picked = select(
                Some(&misc),
                [Some(&reserve), Some(&reserve), Some(&reserve)],
            );
            assert_eq!(picked.selected, Some(Slot::A));
            assert_eq!((picked.from_reserve, picked.writes), (None, None));
        }
    }

    #[test]
    fn reserves_are_read_in_order_and_a_readable_blank_ends_the_search() {
        let misc = leb(0x8e, 0x1f);
        let mut used = Bl2Record::strict(&misc).unwrap();
        used.b.tries = 0;
        let used = page(Some(used));
        let empty = page(None);
        let pick = |r| {
            let s = select(Some(&misc), r);
            (s.booted, s.from_reserve)
        };
        assert_eq!(pick([Some(&used), None, None]), (Slot::A, Some(0)));
        assert_eq!(pick([None, Some(&used), None]), (Slot::A, Some(1)));
        assert_eq!(pick([None, None, Some(&used)]), (Slot::A, Some(2)));
        assert_eq!(pick([Some(&empty), Some(&used), None]), (Slot::B, None));
        assert_eq!(pick([None, Some(&empty), Some(&used)]), (Slot::B, None));
        assert_eq!(pick([None, None, None]), (Slot::B, None));
    }

    #[test]
    fn a_record_without_magic_becomes_the_default_and_starts_a() {
        for misc in [
            None,
            Some(vec![0xff; 4096]),
            Some(vec![0; 4096]),
            Some(vec![0; 4]),
        ] {
            let picked = select(misc.as_deref(), [None; RESERVES]);
            assert_eq!(picked.selected, Some(Slot::A));
            let mut left = Bl2Record::synthesized();
            left.a.tries = 2;
            assert_eq!(picked.writes, Some(left));
        }
    }

    #[test]
    fn the_default_ends_on_a_after_every_try_is_used() {
        let misc = vec![0xff; 4096];
        let mut reserves = blank();
        let order: Vec<Slot> = (0..12).map(|_| boot(&misc, &mut reserves)).collect();
        assert_eq!(order[..3], [Slot::A; 3]);
        assert_eq!(order[3..7], [Slot::B; 4]);
        assert_eq!(order[7..], [Slot::A; 5]);
    }

    #[test]
    fn equal_priorities_always_start_a_and_can_never_be_written() {
        for priority in 0..16u8 {
            for rest in 0..16u8 {
                let misc = leb(priority | (rest << 4), priority);
                let picked = select(Some(&misc), [None; RESERVES]);
                assert_eq!((picked.selected, picked.booted), (None, Slot::A));
                assert_eq!(picked.writes.is_some(), priority != 0);
                assert_eq!(Bl2Record::strict(&misc), Err(RecordFault::EqualPriorities));
                let record = Bl2Record::decode(&misc).unwrap();
                assert_eq!(record.phase(), Phase::Other);
                assert_eq!(
                    patched(&leb(0x8f, 0x8e), &record),
                    Err(RecordFault::EqualPriorities)
                );
            }
        }
    }

    #[test]
    fn every_change_of_every_record_keeps_all_other_bytes() {
        let slots = [Slot::A, Slot::B];
        for a in 0..=u8::MAX {
            for b in 0..=u8::MAX {
                let raw = leb(a, b);
                let Ok(record) = Bl2Record::strict(&raw) else {
                    continue;
                };
                for change in slots.iter().flat_map(|&s| {
                    [
                        Change::Arm { trial: s },
                        Change::Commit { trial: s },
                        Change::Repair { top: s },
                    ]
                }) {
                    let next = record.after(change);
                    let written = patched(&raw, &next).unwrap();
                    assert_ne!(next.a.priority, next.b.priority);
                    assert_eq!(written.len(), raw.len());
                    assert_eq!(written[..RECORD_AT + 5], raw[..RECORD_AT + 5]);
                    assert_eq!(written[RECORD_AT + 7..], raw[RECORD_AT + 7..]);
                    let (phase, kept) = match change {
                        Change::Arm { trial } => (Phase::Armed { trial }, trial.other()),
                        Change::Commit { trial } => (Phase::Stable { top: trial }, trial),
                        Change::Repair { top } => (Phase::Stable { top }, top),
                    };
                    assert_eq!(next.phase(), phase);
                    assert!(next.entry(kept).successful);
                }
            }
        }
    }

    #[test]
    fn every_reachable_pair_of_records_follows_the_rule_of_the_boot_loader() {
        for a in 0..=u8::MAX {
            for b in 0..=u8::MAX {
                let misc = leb(a, b);
                let picked = select(Some(&misc), [None; RESERVES]);
                let (ea, eb) = (Entry::from_byte(a), Entry::from_byte(b));
                if ea.priority == eb.priority {
                    continue;
                }
                let (top, first, second) = if ea.priority > eb.priority {
                    (Slot::A, ea, eb)
                } else {
                    (Slot::B, eb, ea)
                };
                let starts = first.successful || first.tries > 0;
                let expected = if starts {
                    Some(top)
                } else if second.priority > 0 {
                    Some(top.other())
                } else {
                    None
                };
                assert_eq!(picked.selected, expected, "{a:#04x} {b:#04x}");
                assert_eq!(picked.writes.is_some(), !first.successful);
                if let Some(written) = picked.writes {
                    let e = written.entry(top);
                    if first.tries > 0 {
                        assert_eq!(e.tries, first.tries - 1);
                        assert_eq!(e.priority, first.priority);
                    } else {
                        assert_eq!(e.priority, 0);
                    }
                    assert_eq!(written.entry(top.other()), second);
                }
            }
        }
    }

    #[test]
    fn faults_are_named() {
        assert_eq!(
            Bl2Record::strict(&[0; READ_LEN - 1]),
            Err(RecordFault::Short)
        );
        assert_eq!(
            Bl2Record::strict(&[0; READ_LEN]),
            Err(RecordFault::Magic(0))
        );
        let mut raw = leb(0x8f, 0x8e);
        raw[RECORD_AT + 4] = 2;
        assert_eq!(Bl2Record::strict(&raw), Err(RecordFault::Version(2)));
        assert_eq!(RecordFault::Magic(MAGIC).to_string(), "magic 0x42424100");
    }
}
