use super::scan::{Scan, hex, wide};
use crate::source::Source;
use bootctl::{
    Slot,
    confirm::{Signature, SigningKey},
    uboot_ota::{Guard, Held, Statement, Status, Witness, WitnessError},
};
use ed25519_dalek::Signer;
use std::time::{Duration, Instant};

const STATEMENT: &[u8] = b"opendot uboot statement 1\0";
const CONFIRMATION: &[u8] = b"opendot uboot confirmation 1\0";
const REASONS: [&str; 8] = [
    "write-failed",
    "no-record",
    "a",
    "abcdefghijklmnopqrstuvwxyz-abcde",
    "abcdefghijklmnopqrstuvwxyz-abcdef",
    "",
    "Upper",
    "two words",
];
const LABELS: [&str; 6] = ["2026.10-7", "v", "", "a b", "é", "x\ty"];

fn device() -> SigningKey {
    SigningKey::from_bytes(&[0x61; 32])
}

fn controller() -> SigningKey {
    SigningKey::from_bytes(&[0x62; 32])
}

fn slot(source: &mut Source<'_>) -> Slot {
    if source.bool() { Slot::B } else { Slot::A }
}

fn guard(source: &mut Source<'_>) -> Guard {
    let kind = source.byte();
    let slot = slot(source);
    let erased = kind & 8 != 0;
    match kind % 8 {
        0 => Guard::None(REASONS[usize::from(kind >> 4) % REASONS.len()].to_owned()),
        1 => Guard::Stable { slot, erased },
        2 => Guard::Armed(slot),
        3 => Guard::Trial(slot),
        4 => Guard::Failed(slot),
        5 => Guard::Unproven(slot),
        6 => Guard::Repaired { slot, erased },
        _ => Guard::None(String::from_utf8_lossy(source.block()).into_owned()),
    }
}

fn held(source: &mut Source<'_>) -> Held {
    let kind = source.byte();
    match kind % 6 {
        0 => Held::Nothing,
        1 => Held::Unreadable,
        2 => Held::Foreign(wide(source.block())),
        3 => Held::Broken(wide(source.block())),
        _ => Held::Loader {
            sha256: wide(source.block()),
            id: wide(source.block()),
            sequence: source.number() as u32,
            label: match kind >> 4 {
                15 => String::from_utf8_lossy(source.block()).into_owned(),
                index => LABELS[usize::from(index) % LABELS.len()].to_owned(),
            },
        },
    }
}

fn status(source: &mut Source<'_>) -> Status {
    let bits = source.byte();
    Status {
        guard: guard(source),
        os_committed: bits & 1 != 0,
        running: (bits & 2 != 0).then(|| wide(source.block())),
        record: wide(source.block()),
        reserves: [4, 8, 16].map(|bit| (bits & bit != 0).then(|| wide(source.block()))),
        a: held(source),
        b: held(source),
    }
}

fn sound_guard(guard: &Guard) -> bool {
    match guard {
        Guard::None(reason) => {
            (1..=32).contains(&reason.len())
                && reason
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'z' | b'-'))
        }
        _ => true,
    }
}

fn sound_held(held: &Held) -> bool {
    match held {
        Held::Loader { label, .. } => !label.contains([' ', '\n']),
        _ => true,
    }
}

fn sound(status: &Status) -> bool {
    sound_guard(&status.guard) && sound_held(&status.a) && sound_held(&status.b)
}

fn guard_read(text: &str) -> Option<Guard> {
    let mut scan = Scan(text);
    let kind = scan.either(&[
        "none ",
        "stable ",
        "repaired ",
        "armed ",
        "trial ",
        "failed ",
        "unproven ",
    ])?;
    if kind == 0 {
        let guard = Guard::None(scan.0.to_owned());
        return sound_guard(&guard).then_some(guard);
    }
    let slot = [Slot::A, Slot::B][scan.either(&["a", "b"])?];
    let erased = kind < 3 && scan.word(" erased").is_some();
    scan.done().then_some(match kind {
        1 => Guard::Stable { slot, erased },
        2 => Guard::Repaired { slot, erased },
        3 => Guard::Armed(slot),
        4 => Guard::Trial(slot),
        5 => Guard::Failed(slot),
        _ => Guard::Unproven(slot),
    })
}

fn held_read(scan: &mut Scan<'_>) -> Option<Held> {
    let held = match scan.either(&["nothing", "unreadable", "foreign ", "broken ", "loader "])? {
        0 => Held::Nothing,
        1 => Held::Unreadable,
        2 => Held::Foreign(scan.hex()?),
        3 => Held::Broken(scan.hex()?),
        _ => {
            let sha256 = scan.hex()?;
            scan.word(" ")?;
            let id = scan.hex()?;
            scan.word(" ")?;
            let sequence = scan.number()?;
            scan.word(" ")?;
            let label = scan.until(&[' ', '\n']).to_owned();
            Held::Loader {
                sha256,
                id,
                sequence,
                label,
            }
        }
    };
    scan.word("\n")?;
    Some(held)
}

pub fn reference(text: &str) -> Option<Status> {
    let mut scan = Scan(text);
    scan.word("guard ")?;
    let guard = guard_read(scan.until(&['\n']))?;
    scan.word("\nos ")?;
    let os_committed = scan.either(&["committed", "uncommitted"])? == 0;
    scan.word("\nrunning ")?;
    let running = match scan.word("none") {
        Some(()) => None,
        None => Some(scan.hex()?),
    };
    scan.word("\nmisc ")?;
    let record = scan.hex()?;
    let mut reserves = [None; 3];
    for (index, reserve) in reserves.iter_mut().enumerate() {
        scan.word(if index == 0 { "\nreserves " } else { " " })?;
        if scan.word("unreadable").is_none() {
            *reserve = Some(scan.hex()?);
        }
    }
    scan.word("\na ")?;
    let a = held_read(&mut scan)?;
    scan.word("b ")?;
    let b = held_read(&mut scan)?;
    scan.done().then_some(Status {
        guard,
        os_committed,
        running,
        record,
        reserves,
        a,
        b,
    })
}

fn spelled(status: &Status) -> String {
    let reserves = status
        .reserves
        .map(|reserve| reserve.map_or("unreadable".to_owned(), |raw| hex(&raw)));
    let held = |held: &Held| match held {
        Held::Nothing => "nothing".to_owned(),
        Held::Unreadable => "unreadable".to_owned(),
        Held::Foreign(sha256) => format!("foreign {}", hex(sha256)),
        Held::Broken(sha256) => format!("broken {}", hex(sha256)),
        Held::Loader {
            sha256,
            id,
            sequence,
            label,
        } => format!("loader {} {} {sequence} {label}", hex(sha256), hex(id)),
    };
    format!(
        "guard {}\nos {}\nrunning {}\nmisc {}\nreserves {}\na {}\nb {}\n",
        status.guard,
        ["uncommitted", "committed"][usize::from(status.os_committed)],
        status.running.map_or("none".to_owned(), |id| hex(&id)),
        hex(&status.record),
        reserves.join(" "),
        held(&status.a),
        held(&status.b),
    )
}

fn alike(text: &str) -> Option<Status> {
    let found = Status::parse(text);
    assert_eq!(found, reference(text), "{text:?}");
    if let Some(status) = &found {
        assert_eq!(status.text(), text);
        assert_eq!(spelled(status), text);
        assert!(sound(status));
    }
    let line = text
        .lines()
        .next()
        .unwrap_or("")
        .strip_prefix("guard ")
        .unwrap_or(text);
    let guard = Guard::parse(line);
    assert_eq!(guard, guard_read(line), "{line:?}");
    if let Some(guard) = guard {
        assert_eq!(guard.to_string(), line);
        let waits = matches!(
            guard,
            Guard::Armed(_) | Guard::Trial(_) | Guard::Unproven(_)
        ) || guard == Guard::None("write-failed".to_owned());
        assert_eq!(guard.undecided(), waits);
    }
    found
}

fn changed(text: &str, source: &mut Source<'_>) -> String {
    let mut raw = text.as_bytes().to_vec();
    let at = usize::from(source.u16()) % (raw.len() + 1);
    match source.byte() % 8 {
        0 => raw.insert(at, b' '),
        1 => raw.insert(at, b'\n'),
        2 => raw.truncate(at),
        3 => raw.insert(at, b'0'),
        4 => {
            if let Some(byte) = raw.get_mut(at) {
                *byte = byte.to_ascii_uppercase();
            }
        }
        5 => raw.extend_from_slice(b"c nothing\n"),
        6 => {
            if let Some(byte) = raw.get_mut(at) {
                *byte = source.byte();
            }
        }
        _ => raw.insert(at, b'+'),
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn statement_read(text: &str) -> Option<Statement> {
    let mut scan = Scan(text);
    scan.word("opendot-uboot-statement 1\nboot ")?;
    let boot_id = scan.hex()?;
    scan.word("\ncontroller ")?;
    let controller_nonce = scan.hex()?;
    scan.word("\ndevice ")?;
    let device_nonce = scan.hex()?;
    scan.word("\n")?;
    Some(Statement {
        boot_id,
        controller_nonce,
        device_nonce,
        status: reference(scan.0)?,
    })
}

fn stated(source: &mut Source<'_>, status: Status, mode: u8) {
    let statement = Statement {
        boot_id: wide(source.block()),
        controller_nonce: wide(source.block()),
        device_nonce: wide(source.block()),
        status,
    };
    let mut text = statement.text();
    assert_eq!(
        text,
        format!(
            "opendot-uboot-statement 1\nboot {}\ncontroller {}\ndevice {}\n{}",
            hex(&statement.boot_id),
            hex(&statement.controller_nonce),
            hex(&statement.device_nonce),
            spelled(&statement.status)
        )
    );
    let fault = (mode >> 2) % 8;
    if fault == 6 {
        text = changed(&text, source);
    }
    let key = if fault == 1 { controller() } else { device() };
    let context = if fault == 2 { CONFIRMATION } else { STATEMENT };
    let mut signature = key.sign(&[context, text.as_bytes()].concat()).to_bytes();
    if fault == 3 {
        signature[usize::from(mode) % 64] ^= 1 << (mode % 7);
    }
    let mut nonce = statement.controller_nonce;
    if fault == 4 {
        nonce[usize::from(mode) % 32] ^= 1;
    }
    let mut signed = [&signature[..], text.as_bytes()].concat();
    if fault == 5 {
        signed.truncate(64 + text.len() - 1 - usize::from(source.byte()) % text.len());
    }
    let wanted = (matches!(fault, 0 | 6 | 7) && signed.len() <= 2048)
        .then(|| statement_read(&text))
        .flatten()
        .filter(|read| read.controller_nonce == nonce);
    if statement.text() == text && signed.len() <= 2048 && matches!(fault, 0 | 6 | 7) {
        assert_eq!(
            wanted.as_ref(),
            sound(&statement.status).then_some(&statement)
        );
    }
    let found = Statement::open(&device().verifying_key(), &nonce, &signed);
    assert_eq!(found, wanted, "{text:?}");
    if let Some(found) = found {
        let confirmation = found.confirm(&controller());
        let message = [CONFIRMATION, text.as_bytes()].concat();
        controller()
            .verifying_key()
            .verify_strict(&message, &Signature::from_bytes(&confirmation))
            .expect("the confirmation is signed for its context");
    }
}

fn witnessed(source: &mut Source<'_>, status: Status) {
    let mut witness = Witness::new(device(), controller().verifying_key());
    let start = Instant::now();
    let mut pending: Option<(Statement, u64)> = None;
    let nonce = wide(source.block());
    for _ in 0..usize::from(source.byte() % 8) {
        let step = source.byte();
        let now = u64::from(source.byte()) + if step & 0x80 == 0 { 0 } else { 60 };
        let moment = start + Duration::from_secs(now);
        let mut other = status.clone();
        other.os_committed ^= step & 0x40 != 0;
        match step % 4 {
            0 => {
                let signed = witness
                    .statement(wide(&[step]), nonce, status.clone(), moment)
                    .expect("the device has randomness");
                let opened = Statement::open(&device().verifying_key(), &nonce, &signed)
                    .expect("the witness signs its statement");
                assert_eq!(opened.status, status);
                if let Some((before, _)) = &pending {
                    assert_ne!(before.device_nonce, opened.device_nonce);
                }
                pending = Some((opened, now));
            }
            kind => {
                let signature = match (&pending, kind) {
                    (Some((statement, _)), 1) => statement.confirm(&controller()),
                    (Some((statement, _)), 2) => statement.confirm(&device()),
                    (Some((statement, _)), _) => {
                        let mut stale = statement.clone();
                        stale.device_nonce[0] ^= 1;
                        stale.confirm(&controller())
                    }
                    (None, _) => [step; 64],
                };
                let wanted = match &pending {
                    None => Err(WitnessError::NothingPending),
                    Some((_, since)) if now >= since + 60 => Err(WitnessError::Expired),
                    Some(_) if kind != 1 => Err(WitnessError::BadSignature),
                    Some(_) if other != status => Err(WitnessError::Changed),
                    Some(_) => Ok(()),
                };
                if !matches!(wanted, Err(WitnessError::BadSignature)) {
                    pending = None;
                }
                let found = witness.accept(&signature, &other, moment);
                assert_eq!(found.map(|_| ()), wanted);
            }
        }
    }
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let mode = source.byte();
    match mode % 4 {
        0 => {
            let status = status(&mut source);
            let text = spelled(&status);
            assert_eq!(status.text(), text);
            assert_eq!(alike(&text), sound(&status).then_some(status));
            alike(&changed(&text, &mut source));
        }
        1 => {
            alike(&String::from_utf8_lossy(source.rest()));
        }
        2 => {
            let status = status(&mut source);
            stated(&mut source, status, mode);
        }
        _ => {
            let mut status = status(&mut source);
            let long = |held: &Held| matches!(held, Held::Loader { label, .. } if label.len() > 32);
            if !sound(&status) || long(&status.a) || long(&status.b) {
                status.guard = Guard::Stable {
                    slot: Slot::A,
                    erased: false,
                };
                status.a = Held::Nothing;
                status.b = Held::Unreadable;
            }
            witnessed(&mut source, status);
        }
    }
}
