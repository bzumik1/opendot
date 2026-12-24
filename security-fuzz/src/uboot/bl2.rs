use crate::source::Source;
use bootctl::{
    Slot,
    bl2::{Bl2Record, Change, Entry, Phase, RecordFault, Selection, patched, select},
};

const AT: usize = 0x360;
const MAGIC: [u8; 4] = [0x00, 0x41, 0x42, 0x42];

#[derive(Clone, PartialEq, Eq)]
enum Region {
    Missing,
    Held(Vec<u8>),
}

impl Region {
    fn raw(&self) -> Option<&[u8]> {
        match self {
            Region::Missing => None,
            Region::Held(raw) => Some(raw),
        }
    }
}

fn page(record: [u8; 8], length: usize, fill: u8) -> Vec<u8> {
    let mut raw = vec![fill; length];
    if let Some(place) = raw.get_mut(AT..AT + 8) {
        place.copy_from_slice(&record);
    }
    raw
}

fn region(source: &mut Source<'_>) -> Region {
    let kind = source.byte();
    let mut record = [0; 8];
    record[..4].copy_from_slice(&MAGIC);
    record[4] = 1;
    record[5] = source.byte();
    record[6] = source.byte();
    match kind % 8 {
        0 => Region::Missing,
        1 => Region::Held(vec![0xff; 4096]),
        2 => Region::Held(page(
            record,
            [0, 1, AT, AT + 7][usize::from(kind >> 3) % 4],
            0,
        )),
        3 => {
            record[usize::from(kind >> 3) % 4] ^= 1 << (kind >> 5);
            Region::Held(page(record, 4096, 0))
        }
        4 => {
            record[4] = source.byte();
            record[7] = source.byte();
            Region::Held(page(record, AT + 8, 0x5a))
        }
        _ => Region::Held(page(record, 4096, 0)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Seen {
    version: u8,
    entries: [(u8, u8, bool); 2],
    recovery: u8,
}

fn seen(raw: Option<&[u8]>) -> Option<Seen> {
    let record = raw?.get(AT..AT + 8)?;
    let entry = |byte: u8| (byte % 16, (byte / 16) % 8, byte >= 128);
    (record[..4] == MAGIC).then(|| Seen {
        version: record[4],
        entries: [entry(record[5]), entry(record[6])],
        recovery: record[7],
    })
}

fn told(record: &Bl2Record) -> Seen {
    let entry = |entry: Entry| (entry.priority, entry.tries, entry.successful);
    Seen {
        version: record.version,
        entries: [entry(record.a), entry(record.b)],
        recovery: record.recovery_tries,
    }
}

fn top(seen: &Seen) -> usize {
    usize::from(seen.entries[0].0 <= seen.entries[1].0)
}

struct Chosen {
    selected: Option<usize>,
    reserve: Option<usize>,
    writes: Option<Seen>,
}

fn model(misc: &Region, reserves: &[Region; 3]) -> Chosen {
    let main = seen(misc.raw());
    let mut reserve = None;
    let mut found = main;
    if !main.is_some_and(|main| main.entries[top(&main)].2) {
        let first = reserves.iter().position(|region| region.raw().is_some());
        if let Some(index) = first
            && let Some(record) = seen(reserves[index].raw())
        {
            found = Some(record);
            reserve = Some(index);
        }
    }
    let fresh = Seen {
        version: 1,
        entries: [(15, 3, false), (14, 3, false)],
        recovery: 0,
    };
    let mut record = found.unwrap_or(fresh);
    if record.entries[0].0 == record.entries[1].0 {
        return Chosen {
            selected: None,
            reserve,
            writes: (record.entries[0].0 != 0).then_some(fresh),
        };
    }
    let first = top(&record);
    let (priority, tries, successful) = record.entries[first];
    if successful {
        return Chosen {
            selected: Some(first),
            reserve,
            writes: found.is_none().then_some(record),
        };
    }
    if tries > 0 {
        record.entries[first] = (priority, tries - 1, false);
        return Chosen {
            selected: Some(first),
            reserve,
            writes: Some(record),
        };
    }
    record.entries[first] = (0, 0, false);
    Chosen {
        selected: (record.entries[1 - first].0 != 0).then_some(1 - first),
        reserve,
        writes: Some(record),
    }
}

fn slot(index: usize) -> Slot {
    [Slot::A, Slot::B][index]
}

fn picked(misc: &Region, reserves: &[Region; 3]) -> Selection {
    let found = select(misc.raw(), [0, 1, 2].map(|index| reserves[index].raw()));
    let wanted = model(misc, reserves);
    assert_eq!(found.selected, wanted.selected.map(slot));
    assert_eq!(found.booted, slot(wanted.selected.unwrap_or(0)));
    assert_eq!(found.from_reserve, wanted.reserve);
    assert_eq!(found.writes.as_ref().map(told), wanted.writes);
    if let (Some(selected), Some(record)) = (found.selected, &found.writes) {
        assert_ne!(record.entry(selected).priority, 0);
    }
    found
}

fn written(record: &Bl2Record) -> Region {
    let mut raw = vec![0xff; 4096];
    raw[..AT + 8].fill(0);
    raw[AT..AT + 8].copy_from_slice(&record.encode());
    Region::Held(raw)
}

fn boots(misc: &Region, mut reserves: [Region; 3]) -> Vec<Slot> {
    let mut booted = Vec::new();
    for _ in 0..24 {
        let found = picked(misc, &reserves);
        booted.push(found.booted);
        match found.writes {
            Some(record) if written(&record) != reserves[0] => reserves[0] = written(&record),
            _ => return booted,
        }
    }
    panic!("the boot record never settles");
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let byte = source.byte();
    let entry = Entry::from_byte(byte);
    assert_eq!(entry.to_byte(), byte);
    assert!(entry.priority < 16 && entry.tries < 8);
    let misc = region(&mut source);
    let reserves = [(); 3].map(|()| region(&mut source));
    for region in std::iter::once(&misc).chain(&reserves) {
        let raw = region.raw();
        let decoded = raw.map(Bl2Record::decode);
        match (seen(raw), decoded) {
            (Some(wanted), Some(Ok(record))) => {
                let raw = raw.unwrap();
                assert_eq!(told(&record), wanted);
                assert_eq!(record.encode(), raw[AT..AT + 8]);
                let strict = Bl2Record::strict(raw);
                let sound = wanted.version == 1 && wanted.entries[0].0 != wanted.entries[1].0;
                assert_eq!(strict.is_ok(), sound);
                assert!(strict.is_ok_and(|strict| strict == record) || !sound);
                assert_eq!(record.top(), slot(top(&wanted)));
                let first = top(&wanted);
                let entries = (wanted.entries[first], wanted.entries[1 - first]);
                let phase = match entries {
                    ((upper, _, _), (lower, _, _)) if upper == lower => Phase::Other,
                    ((_, _, true), _) => Phase::Stable { top: slot(first) },
                    ((15, 1, false), (14, 0, true)) => Phase::Armed { trial: slot(first) },
                    _ => Phase::Other,
                };
                assert_eq!(record.phase(), phase);
            }
            (None, Some(Err(RecordFault::Short))) => assert!(raw.unwrap().len() < AT + 8),
            (None, Some(Err(RecordFault::Magic(_)))) => assert!(raw.unwrap().len() >= AT + 8),
            (None, None) => {}
            (wanted, found) => panic!("{found:?} is not {wanted:?}"),
        }
    }
    let settled = boots(&misc, reserves.clone());
    let changes = settled.windows(2).filter(|pair| pair[0] != pair[1]).count();
    assert!(changes <= 2, "the boot slot changes {changes} times");
    let Some(raw) = misc.raw() else { return };
    let next = Bl2Record {
        version: if source.bool() { 1 } else { source.byte() },
        a: Entry::from_byte(source.byte()),
        b: Entry::from_byte(source.byte()),
        recovery_tries: source.byte(),
    };
    let allowed =
        Bl2Record::strict(raw).is_ok() && next.version == 1 && next.a.priority != next.b.priority;
    match patched(raw, &next) {
        Ok(leb) => {
            assert!(allowed);
            assert_eq!(leb.len(), raw.len());
            assert_eq!(leb[..AT], raw[..AT]);
            assert_eq!(leb[AT + 8..], raw[AT + 8..]);
            assert_eq!(Bl2Record::strict(&leb), Ok(next));
        }
        Err(_) => assert!(!allowed),
    }
    let Ok(record) = Bl2Record::strict(raw) else {
        return;
    };
    let trial = slot(usize::from(source.bool()));
    let blank = || [(); 3].map(|()| Region::Held(vec![0xff; 4096]));
    let held = |record: &Bl2Record| Region::Held(patched(raw, record).expect("a strict record"));
    let armed = record.after(Change::Arm { trial });
    assert_eq!(armed.phase(), Phase::Armed { trial });
    assert_eq!(
        boots(&held(&armed), blank()),
        [trial, trial.other(), trial.other()]
    );
    let committed = armed.after(Change::Commit { trial });
    assert_eq!(committed.phase(), Phase::Stable { top: trial });
    assert_eq!(boots(&held(&committed), blank()), [trial]);
    let repaired = armed.after(Change::Repair { top: trial.other() });
    assert_eq!(repaired.phase(), Phase::Stable { top: trial.other() });
    assert_eq!(boots(&held(&repaired), blank()), [trial.other()]);
    for after in [armed, committed, repaired] {
        assert_eq!(after.version, record.version);
        assert_eq!(after.recovery_tries, record.recovery_tries);
    }
}
