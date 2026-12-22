use crate::{
    common::{self, device_key, identity, uuid},
    scratch::Scratch,
    source::Source,
};
use bootctl::{
    Slot,
    approved::{self, Approved, Builds, ListError, MAX_LIST_BYTES, Package},
    chosen::{BootInfo, BootReason},
    confirm::SigningKey,
    control::{Ledger, Outcome},
    crc::crc32,
    identity::{RunningSystem, SystemId, hex, unhex},
    install::Install,
    record::{self, CRC_OFFSET, RECORD_LEN, Record, SEQ_FIRST, SEQ_LAST},
    seq,
    slot_check::{MAX_REQUEST, SlotCheck},
    supervisor::{MAX_REPORT_AGE, Moment, SupervisorReport},
};
use ed25519_dalek::Signer;
use std::{
    fs,
    time::{Duration, Instant},
};

pub fn record(data: &[u8]) {
    let mut source = Source::new(data);
    let wanted = Record {
        seq: (source.number() as u32).clamp(SEQ_FIRST, SEQ_LAST),
        active: source.pick(&Slot::ALL),
        flags: source.byte() & 7,
        max_fail: source.byte() % 9,
        commit_time: source.number(),
        build_id: [source.array(), source.array()],
    };
    if let Ok(raw) = wanted.encode() {
        assert_eq!(record::parse(&raw), Ok(wanted));
        let at = source.below(RECORD_LEN);
        let flip = 1 << (source.byte() % 8);
        let mut damaged = raw;
        damaged[at] ^= flip;
        assert!(record::parse(&damaged).is_err(), "bit {flip} of byte {at}");
    }

    let mut header: [u8; RECORD_LEN] = source.array();
    if source.bool() {
        header[..8].copy_from_slice(b"ODBR\x01\0\x40\0");
        header[..4].copy_from_slice(&record::MAGIC.to_le_bytes());
        let crc = crc32(&header[..CRC_OFFSET]);
        header[CRC_OFFSET..].copy_from_slice(&crc.to_le_bytes());
    }
    let length = source.below(RECORD_LEN + 1);
    if length < RECORD_LEN {
        assert!(record::parse(&header[..length]).is_err());
    }
    if let Ok(read) = record::parse(&header) {
        assert!((SEQ_FIRST..=SEQ_LAST).contains(&read.seq));
        assert!(read.is_bootable(read.active) && (1..=7).contains(&read.max_fail));
        let tidy = header[13] & !7 == 0;
        assert_eq!(read.validate().is_ok(), tidy);
        if let Ok(raw) = read.encode() {
            assert_eq!(record::parse(&raw), Ok(read));
        }
    }

    let (a, b) = (source.number() as u32, source.number() as u32);
    if a.wrapping_sub(b) != 1 << 31 {
        assert_eq!(seq::is_newer(a, b), a != b && !seq::is_newer(b, a));
    }
    let next = seq::next(a);
    assert!((SEQ_FIRST..=SEQ_LAST).contains(&next));
    if (SEQ_FIRST..=SEQ_LAST).contains(&a) {
        assert!(seq::is_newer(next, a));
    }
}

fn number(text: &str) -> Option<u64> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let canonical = digits && (text == "0" || !text.starts_with('0'));
    text.parse().ok().filter(|_| canonical)
}

pub fn manifest(data: &[u8]) {
    let mut source = Source::new(data);
    let sha256 = hex(&[source.byte(); 32]);
    let text = if source.bool() {
        source.text(&[
            "format 1\n",
            "slot-policy uboot\n",
            "bytes ",
            "sha256 ",
            &sha256,
            "\n",
            "4096",
            " ",
            "+",
            "0",
        ])
    } else {
        String::from_utf8_lossy(source.rest()).into_owned()
    };
    if let Ok(system) = SystemId::from_manifest(&text) {
        let again = format!(
            "format 1\nslot-policy uboot\nbytes {}\nsha256 {}\n",
            system.bytes,
            hex(&system.sha256)
        );
        assert_eq!(again, text, "a manifest was read leniently");
    }
    let bytes = source.array::<16>();
    assert_eq!(unhex::<16>(&hex(&bytes)), Some(bytes));
    if let Some(bytes) = unhex::<4>(&text) {
        assert_eq!(hex(&bytes), text);
    }
}

pub fn chosen(data: &[u8]) {
    let mut source = Source::new(data);
    let reason = source.pick(&BootReason::ALL);
    let boot = BootInfo {
        slot: source.pick(&Slot::ALL),
        reason,
        trial: reason.is_trial(),
        fail_count: u32::from(source.byte() % 16),
        record_seq: if reason == BootReason::NoRecord {
            0
        } else {
            source.number() as u32
        },
    };
    let id = source.array();
    let mut build = identity(source.array());
    build.fit_sha256[0] |= 1;
    build.system.sha256[0] |= 1;
    let mut properties = common::chosen(&boot, &build.fit_sha256).to_vec();
    let mut boot_id = format!("{}\n", uuid(&id)).into_bytes();
    let mut stage1 = common::stage1(&boot, &id, &build.system).into_bytes();
    let whole = running(&properties, &boot_id, &stage1).expect("what U-Boot and stage 1 write");
    assert_eq!((whole.boot(), whole.boot_id()), (&boot, &id));
    assert_eq!(whole.build(), &build);

    for _ in 0..source.below(4) {
        let which = source.below(properties.len() + 2);
        if which == properties.len() {
            damage(&mut source, &mut boot_id);
        } else if which > properties.len() {
            damage(&mut source, &mut stage1);
        } else if source.byte().is_multiple_of(8) {
            properties.remove(which);
        } else {
            damage(&mut source, &mut properties[which].1);
        }
    }
    let Some(read) = running(&properties, &boot_id, &stage1) else {
        return;
    };
    let seen = read.boot();
    assert_eq!(seen.trial, seen.reason.is_trial());
    assert!(seen.fail_count <= 15 && read.build().is_complete());
    assert!(seen.reason != BootReason::NoRecord || seen.record_seq == 0);
    assert_eq!(
        common::stage1(seen, read.boot_id(), &read.build().system).as_bytes(),
        stage1
    );
    for (name, value) in common::chosen(seen, &read.build().fit_sha256) {
        let given = properties.iter().find(|(n, _)| *n == name);
        assert_eq!(given.map(|(_, v)| v), Some(&value), "{name}");
    }
}

fn running(properties: &[(&str, Vec<u8>)], boot_id: &[u8], stage1: &[u8]) -> Option<RunningSystem> {
    let get = |name: &str| {
        let found = properties.iter().find(|(n, _)| *n == name);
        found.map(|(_, value)| value.as_slice())
    };
    let boot_id = std::str::from_utf8(boot_id).ok()?;
    let stage1 = std::str::from_utf8(stage1).ok()?;
    RunningSystem::from_parts(get, boot_id, stage1).ok()
}

fn damage(source: &mut Source, bytes: &mut Vec<u8>) {
    let at = source.below(bytes.len() + 1);
    match source.byte() % 4 {
        0 => bytes.truncate(at),
        1 => {
            let block = source.block();
            bytes.splice(at..at, block.iter().copied());
        }
        2 if at < bytes.len() => bytes[at] = source.pick(b"\0\n +-0189afAFz\xff"),
        _ if at < bytes.len() => bytes[at] ^= source.byte(),
        _ => bytes.push(source.byte()),
    }
}

fn pad(source: &mut Source, bytes: &mut Vec<u8>) {
    let fields: Vec<_> = (1..bytes.len())
        .filter(|&at| bytes[at - 1] == b' ')
        .collect();
    if !fields.is_empty() {
        bytes.insert(source.pick(&fields), source.pick(b"0+"));
    }
}

fn list(source: &mut Source) -> (Builds, String) {
    let mut builds = Builds::default();
    for n in 0..1 + source.below(4) {
        let build = identity([n as u8 + 1; 8]);
        let package = Package {
            fit_bytes: 1 + source.u16() as u32,
            identity: build,
        };
        let line = format!("v{n} {package}");
        builds
            .add(&line.split(' ').collect::<Vec<_>>())
            .expect("a valid build");
    }
    let body = approved::body(source.number().max(1), &builds);
    (builds, body)
}

fn sign(key: &SigningKey, body: &str) -> Vec<u8> {
    let signature = key.sign(&approved::signed_message(body));
    approved::with_signature(body, &signature.to_bytes())
}

fn canonical(approved: &Approved, body: &str) {
    assert!(approved.sequence > 0);
    assert_eq!(approved::body(approved.sequence, &approved.builds), body);
    for build in approved.builds.iter() {
        assert!(approved.builds.holds(&build.package));
        assert!(build.package.identity.is_complete());
        assert_eq!(approved.builds.version(&build.version), Some(build));
    }
}

pub fn approved(data: &[u8]) {
    let mut source = Source::new(data);
    let key = device_key(9);
    let approver = key.verifying_key();
    let (builds, body) = list(&mut source);
    let whole = Approved::open(&approver, &sign(&key, &body)).expect("a signed list");
    assert_eq!(whole.builds, builds);

    let mut edited = body.clone().into_bytes();
    if source.bool() {
        pad(&mut source, &mut edited);
    } else {
        for _ in 0..1 + source.below(3) {
            damage(&mut source, &mut edited);
        }
    }
    if let Ok(edited) = String::from_utf8(edited) {
        let signed = sign(&key, &edited);
        match Approved::open(&approver, &signed) {
            Ok(read) => canonical(&read, &edited),
            Err(ListError::TooLong) => assert!(signed.len() > MAX_LIST_BYTES),
            Err(ListError::Malformed(_)) => {}
            Err(ListError::NotSigned) => assert!(!edited.ends_with('\n')),
            Err(ListError::BadSignature) => assert!(edited.contains("\nsignature ")),
        }
    }

    let mut stolen = sign(&key, &body);
    let before = stolen.clone();
    damage(&mut source, &mut stolen);
    if stolen != before {
        assert!(Approved::open(&approver, &stolen).is_err(), "a forged list");
    }
    assert!(Approved::open(&device_key(8).verifying_key(), &before).is_err());
    let _ = Approved::open(&approver, source.rest());
}

pub fn slot_check(data: &[u8]) {
    let mut source = Source::new(data);
    let key = device_key(9);
    let approver = key.verifying_key();
    let slot = source.pick(&Slot::ALL);
    let (builds, body) = list(&mut source);
    let sequence = body
        .lines()
        .nth(1)
        .and_then(|l| l.strip_prefix("sequence "))
        .expect("a sequence")
        .to_owned();
    let mut header = format!("{sequence} v{}", source.below(5)).into_bytes();
    if source.bool() {
        damage(&mut source, &mut header);
    }
    let mut request = [&header[..], b"\n", &sign(&key, &body)].concat();
    if source.byte().is_multiple_of(8) {
        request.resize(MAX_REQUEST + 1, b'\n');
    }
    let named = std::str::from_utf8(&header).ok().and_then(|header| {
        let version = header.strip_prefix(&sequence)?.strip_prefix(' ')?;
        builds.version(version)
    });
    let expected = named.filter(|_| request.len() <= MAX_REQUEST);
    match SlotCheck::parse(slot, &approver, &request) {
        Ok(check) => {
            let build = expected.expect("an approved version");
            assert_eq!((check.slot(), check.package()), (slot, &build.package));
            let reply = check.reply();
            assert_eq!(reply.lines().count(), 1);
            assert!(reply.starts_with(&format!(
                "verified slot={slot} approval={sequence} version={} ",
                build.version
            )));
        }
        Err(_) => assert!(expected.is_none(), "a valid request was refused"),
    }
    let _ = SlotCheck::parse(slot, &approver, source.rest());
}

pub fn install(data: &[u8]) {
    let mut source = Source::new(data);
    let request = Install {
        boot_id: source.array(),
        slot: source.pick(&Slot::ALL),
        seq: (source.number() as u32).clamp(SEQ_FIRST, SEQ_LAST),
        approval_sequence: source.number().max(1),
        package: Package {
            fit_bytes: 1 + u32::from(source.u16()),
            identity: identity([1 + source.byte() % 100; 8]),
        },
    };
    let header = request.header();
    let mut bytes = [header.as_bytes(), b"body"].concat();
    let mut left = &bytes[..];
    let read = Install::read(&mut left).expect("a whole request");
    assert_eq!((read.header(), left), (header, &b"body"[..]));
    if source.bool() {
        pad(&mut source, &mut bytes);
    } else {
        for _ in 0..1 + source.below(3) {
            damage(&mut source, &mut bytes);
        }
    }
    let mut left = &bytes[..];
    if let Ok(read) = Install::read(&mut left) {
        let used = bytes.len() - left.len();
        assert_eq!(read.header().as_bytes(), &bytes[..used]);
        assert!((SEQ_FIRST..=SEQ_LAST).contains(&read.seq) && read.approval_sequence > 0);
        assert!(read.package.identity.is_complete());
    }
}

pub fn supervisor(data: &[u8]) {
    let mut source = Source::new(data);
    let reason = source.pick(&BootReason::ALL);
    let boot = BootInfo {
        slot: source.pick(&Slot::ALL),
        reason,
        trial: reason.is_trial(),
        fail_count: 0,
        record_seq: if reason == BootReason::NoRecord { 0 } else { 7 },
    };
    let running = common::running(&boot, &source.array(), &identity([3; 8]));
    let mut text = common::supervisor_text(&running).into_bytes();
    let mut uptime = format!(
        "{}.{:02} 1.00\n",
        195 + u32::from(source.byte()),
        source.byte() % 100
    );
    if source.byte().is_multiple_of(8) {
        uptime = source.text(&["1", ".", "00", " ", "\n", "99999999999", "-", "+"]);
    }
    for _ in 0..source.below(4) {
        damage(&mut source, &mut text);
    }
    let mut text = String::from_utf8_lossy(&text).into_owned();
    if source.bool() {
        let flags = ["alive", "network", "feed", "expired", "trial"];
        for flag in &flags[..1 + source.below(flags.len())] {
            let value = u8::from(source.bool());
            for old in ["0", "1"] {
                text = text.replace(&format!("\n{flag} {old}\n"), &format!("\n{flag} {value}\n"));
            }
        }
    }
    let start = Instant::now();
    let Ok(report) = SupervisorReport::from_parts(&text, &uptime, start) else {
        return;
    };
    assert!(text.starts_with("format 2\n") && text.ends_with("\nend\n"));
    assert_eq!(text.lines().count(), 17);
    let seconds = uptime
        .split('.')
        .next()
        .and_then(number)
        .expect("an uptime");
    let whole = report.checked().as_secs();
    assert!(whole <= seconds, "a report from the future");
    let times = [report.fed(), report.confirmed(), report.committed()];
    assert!(times.iter().flatten().all(|t| t.as_secs() <= seconds));
    assert!(
        report.alive() || !report.network(),
        "a network without an agent"
    );

    let later = Duration::from_millis(u64::from(source.u16()));
    let Some(monotonic) = start.checked_add(later) else {
        return;
    };
    let hundredths = uptime
        .split(['.', ' '])
        .nth(1)
        .and_then(|t| t.parse::<u64>().ok())
        .expect("an uptime");
    let now = Moment {
        monotonic,
        uptime: Duration::from_millis(seconds * 1000 + hundredths * 10) + later,
    };
    if report.allows_reach(&running, now) {
        assert_eq!(boot.reason, BootReason::Trial);
        assert_eq!(report.boot_id(), running.boot_id());
        assert!(report.alive() && report.network() && !report.expired());
        assert!(report.committed().is_none() && report.keepalive_failures() == 0);
        assert!(now.uptime - report.checked() <= MAX_REPORT_AGE);
    }
}

pub fn ledger(data: &[u8]) {
    let mut source = Source::new(data);
    let place = Scratch::new().expect("a scratch directory");
    let path = place.path().join("ledger");
    drop(Ledger::create(&path).expect("a new ledger"));
    let mut text = fs::read(&path).expect("the new ledger");
    let build = hex(&[5; 32]);
    for _ in 0..source.below(8) {
        let device = hex(&[source.byte() % 3; 32]);
        text.extend(
            format!(
                "{} {device} {} {} {} {build} 4096 {build}\n",
                source.pick(&[
                    "started",
                    "committed",
                    "failed",
                    "retry-allowed",
                    "not-started"
                ]),
                hex(&source.array::<16>()),
                source.pick(&["a", "b"]),
                source.number() as u32,
            )
            .into_bytes(),
        );
    }
    for _ in 0..source.below(3) {
        damage(&mut source, &mut text);
    }
    fs::write(&path, &text).expect("a scratch file");
    let opened = Ledger::open(&path);
    if let Ok(ledger) = &opened {
        let lines = std::str::from_utf8(&text).expect("a text").lines().count();
        assert_eq!(ledger.attempts().len(), lines - 1);
        assert_eq!(text.last(), Some(&b'\n'));
        for (at, attempt) in ledger.attempts().iter().enumerate() {
            let device = attempt.order.device;
            let superseded = ledger.attempts()[at + 1..]
                .iter()
                .any(|later| later.order.device == device);
            assert!(!superseded || attempt.outcome != Outcome::Started);
        }
        assert!(Ledger::open(&path).is_err(), "a ledger opened twice");
    }
    drop(opened);
    assert_eq!(fs::read(&path).expect("the ledger"), text);
}
