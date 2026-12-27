use crate::source::Source;
use opendot_flasher::core::{
    bytes::{hex, sha},
    keys::{
        EnrolmentFiles, Seed, api_key_file, check_enrolment, check_hex_key, check_name,
        check_settings, check_ssh_key, normal_mac, pkcs8, public_hex, read_api_key, ssh_public,
    },
    package::{
        Build, PACKAGE_FILES, Sums, approved_text, check_approved, open_approved, parse_sums,
        version_ok,
    },
    plan::{Expect, FitKind, Slot},
    report::{Known, Report, judge_report, parse_report, report_command},
    store::Digest,
};

use super::plan;

const MARK: &str = "OPENDOT-REPORT 1 ";
const WORDS: [&str; 14] = [
    "a",
    "b",
    "normal",
    "watchdog",
    "none",
    " ",
    "\n",
    "\r\n",
    "OPENDOT-REPORT 1 ",
    "slot=",
    "sum=",
    "00",
    "6100",
    "-",
];

fn digits(source: &mut Source, count: usize) -> String {
    let raw: Vec<u8> = (0..count.div_ceil(2)).map(|_| source.byte()).collect();
    hex(&raw)[..count].to_owned()
}

fn lower(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn coded(word: &str, end: bool) -> String {
    let mut out = hex(word.as_bytes());
    if end {
        out.push_str("00");
    }
    out
}

struct Line {
    text: String,
    nonce: String,
    report: Option<Report>,
}

fn line(source: &mut Source) -> Line {
    let nonce = digits(source, 16);
    let own = if source.byte() < 16 {
        digits(source, 16)
    } else {
        nonce.clone()
    };
    let slot = source.pick(&["a", "b", "c", ""]);
    let reason = source.pick(&["normal", "watchdog", "power", "a b", ""]);
    let ended = source.bool();
    let (trial, seq) = (source.number() as u32, source.number() as u32);
    let mut fit = source.bool().then(|| digits(source, 64));
    let mut uboot = source
        .bool()
        .then(|| source.pick(&["x1", "a b", "", "build-7"]).to_owned());
    let boot: String = (0..36)
        .map(|_| char::from(source.pick(b"0123456789abcdef-")))
        .collect();
    let up = source.number() % 1_000_000_000;
    let mac = digits(source, 64);
    let mut fields = [
        format!("slot={}", coded(slot, ended)),
        format!("reason={}", coded(reason, ended)),
        format!("trial={trial:08x}"),
        format!("seq={seq:08x}"),
        format!("fit={}", fit.as_deref().unwrap_or("none")),
        match &uboot {
            Some(build) => format!("uboot={}", coded(build, ended)),
            None => "uboot=none".to_owned(),
        },
        format!("boot={boot}"),
        format!("up={up}"),
        format!("mac={mac}"),
    ];
    let mut whole = own == nonce && matches!(slot, "a" | "b") && (ended || !reason.is_empty());
    match source.byte() {
        0..8 => {
            let at = source.below(fields.len());
            let (key, _) = fields[at].split_once('=').unwrap();
            fields[at] = format!("{key}=none");
            if at == 4 {
                fit = None;
            } else if at == 5 {
                uboot = None;
            } else {
                whole = false;
            }
        }
        8..16 => {
            let at = source.below(fields.len());
            let garbled = source.text(&["none", " ", "00", "6100", "-", "a", "x"]);
            fields[at] = garbled.replace('=', "");
            whole = false;
        }
        16..24 => {
            fields.swap(0, 1);
            whole = false;
        }
        _ => {}
    }
    whole &= uboot
        .as_ref()
        .is_none_or(|build| ended || !build.is_empty());
    let body = format!("{own} {}", fields.join(" "));
    let mut sum = sha(body.as_bytes())[..8].to_owned();
    let mut sent = body.clone();
    match source.byte() {
        0..16 => {
            sum = digits(source, 8);
            whole &= sum == sha(body.as_bytes())[..8];
        }
        16..48 => {
            let mut raw = sent.into_bytes();
            let at = source.below(raw.len());
            let with = source.pick(b"0123456789abcdef- =x");
            whole &= raw[at] == with;
            raw[at] = with;
            sent = String::from_utf8_lossy(&raw).into_owned();
        }
        _ => {}
    }
    let mut text = source
        .pick(&["", "noise ", "OPENDOT-REPORT 1 x ", "$ sh report\r\n"])
        .to_owned();
    text.push_str(MARK);
    text.push_str(&sent);
    text.push_str(" sum=");
    text.push_str(&sum);
    text.push_str(source.pick(&["", "\n", "ff", " more", "\r\n$ "]));
    for _ in 0..source.below(4) {
        let mut at = source.below(text.len() + 1);
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        text.insert_str(at, source.pick(&["\n", "\r\n", "\r"]));
    }
    let report = whole.then(|| Report {
        slot: if slot == "a" { Slot::A } else { Slot::B },
        reason: reason.to_owned(),
        trial,
        seq,
        fit,
        uboot,
        boot,
        up,
        mac,
    });
    Line {
        text,
        nonce,
        report,
    }
}

fn started(report: &Report, known: &Known) -> bool {
    report.uboot.as_deref() == known.pair.map(|(first, _)| first)
}

fn matched(report: &Report, expect: &Expect, known: &Known) -> bool {
    let fit = match expect.fit {
        FitKind::OldA => known.old_a,
        FitKind::NewA => known.new_a,
        FitKind::NewB => known.new_b,
    };
    known.mac.is_none_or(|mac| mac == report.mac)
        && known.boots.iter().all(|boot| *boot != report.boot)
        && report.slot == expect.slot
        && report.trial == u32::from(expect.trial)
        && expect.reasons.contains(&report.reason)
        && known
            .seq
            .is_none_or(|seq| u64::from(seq) + u64::from(expect.seq) == u64::from(report.seq))
        && match (&report.fit, fit) {
            (Some(have), Some(fit)) => have == fit,
            _ => !expect.fit_required,
        }
}

fn second(report: &Report, expect: &Expect, known: &Known) -> bool {
    expect.fit_required
        && known.mac.is_none_or(|mac| mac == report.mac)
        && !known.boots.contains(&report.boot)
        && known
            .pair
            .is_some_and(|(_, copy)| report.uboot.as_deref() == Some(copy))
}

fn judged(report: &Report, expect: &Expect, known: &Known) -> bool {
    matched(report, expect, known)
        && !second(report, expect, known)
        && (!expect.fit_required || started(report, known))
}

pub fn report(data: &[u8]) {
    let mut source = Source::new(data);
    if source.bool() {
        let nonce = digits(&mut source, 16);
        let text = source.text(&WORDS);
        if let Ok(report) = parse_report(&text, &nonce) {
            let joined: String = text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
            assert!(joined.contains(&format!("{MARK}{nonce} slot=")));
            assert!(lower(&report.mac, 64) && report.boot.len() == 36);
            assert!(report.fit.is_none_or(|fit| lower(&fit, 64)));
        }
        return;
    }
    let made = line(&mut source);
    let read = parse_report(&made.text, &made.nonce);
    if let Err(stop) = &read {
        assert_eq!(stop.code, "E_REPORT");
    }
    assert_eq!(read.ok(), made.report, "{:?}", made.text);
    let command = report_command(&made.nonce);
    assert_eq!(command.matches(&made.nonce).count(), 1);
    assert!(!command.contains("NONCE") && !command.ends_with('\n'));
    let Some(report) = made.report else {
        return;
    };
    let steps: Vec<&Expect> = plan()
        .forward
        .iter()
        .filter_map(|step| step.expect.as_ref())
        .collect();
    let mut expect = source.pick(&steps).clone();
    if source.bool() {
        expect.seq = source.number() as u32;
        expect.fit_required = source.bool();
        expect.trial = source.byte() % 3;
    }
    let other = digits(&mut source, 64);
    let boots = [digits(&mut source, 36), report.boot.clone()];
    let mut fits = [None; 3];
    for fit in &mut fits {
        *fit = match source.byte() % 3 {
            0 => None,
            1 => report.fit.as_deref(),
            _ => Some(other.as_str()),
        };
    }
    let build = |source: &mut Source| match source.byte() % 4 {
        0 => report.uboot.clone().unwrap_or_else(|| "own".to_owned()),
        1 => "other".to_owned(),
        _ => source.pick(&["x1", "a b", "build-7"]).to_owned(),
    };
    let pair = source
        .bool()
        .then(|| (build(&mut source), build(&mut source)));
    let known = Known {
        seq: match source.byte() % 3 {
            0 => None,
            1 => Some(report.seq.wrapping_sub(expect.seq)),
            _ => Some(source.number() as u32),
        },
        old_a: fits[0],
        new_a: fits[1],
        new_b: fits[2],
        boots: &boots[..1 + usize::from(source.byte() < 32)],
        mac: match source.byte() % 3 {
            0 => None,
            1 => Some(report.mac.as_str()),
            _ => Some(other.as_str()),
        },
        pair: pair.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
    };
    let verdict = judge_report(&report, &expect, &known);
    let second = second(&report, &expect, &known);
    if let Err(stop) = &verdict {
        assert_eq!(stop.code, if second { "E_COPY_B" } else { "E_REPORT" });
        assert_eq!(stop.text.contains("copy B of the new U-Boot"), second);
    }
    assert_eq!(verdict.is_ok(), judged(&report, &expect, &known));
    if matched(&report, &expect, &known) && expect.fit_required && !started(&report, &known) {
        let stop = verdict.unwrap_err();
        assert_eq!(
            stop.text.contains("another U-Boot started"),
            !second && known.pair.is_some()
        );
        assert_eq!(
            stop.text.contains("names a stamped U-Boot"),
            known.pair.is_none()
        );
    }
}

const VERSIONS: [&str; 10] = [
    "v1.2.3",
    "2026.12-rc1",
    "a",
    "a--b",
    "a..b",
    ".a",
    "",
    "A_b-9",
    "v1/x",
    "é",
];

fn version(source: &mut Source) -> String {
    match source.byte() {
        0..8 => String::from_utf8_lossy(source.block()).replace([' ', '\n'], "_"),
        8..12 => "a".repeat(63 + source.below(4)),
        other => VERSIONS[usize::from(other) % VERSIONS.len()].to_owned(),
    }
}

fn named(version: &str) -> bool {
    let raw = version.as_bytes();
    (1..=64).contains(&raw.len())
        && raw[0].is_ascii_alphanumeric()
        && raw
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
        && raw.windows(2).all(|pair| pair != b"--" && pair != b"..")
}

fn listed(text: &str) -> Option<Sums> {
    let mut out: Sums = Vec::new();
    for line in text.strip_suffix('\n')?.split('\n') {
        let raw = line.as_bytes();
        if raw.len() < 67 || !lower(std::str::from_utf8(&raw[..64]).ok()?, 64) {
            return None;
        }
        let path = line[64..].strip_prefix("  ")?;
        let path = path.strip_prefix("./").unwrap_or(path);
        let (version, file) = path.split_once('/')?;
        if !named(version) || !PACKAGE_FILES.contains(&file) {
            return None;
        }
        if !out.iter().any(|(name, _)| name == version) {
            out.push((version.to_owned(), Vec::new()));
        }
        let files = &mut out.iter_mut().find(|(name, _)| name == version)?.1;
        if files.iter().any(|(name, _)| name == file) {
            return None;
        }
        files.push((file.to_owned(), line[..64].to_owned()));
    }
    out.iter()
        .all(|(_, files)| files.len() == PACKAGE_FILES.len())
        .then_some(out)
}

fn sums(source: &mut Source) {
    let mut text = String::new();
    for _ in 0..source.below(4) {
        let name = version(source);
        let mut files: Vec<&str> = PACKAGE_FILES.to_vec();
        match source.byte() {
            0..8 => files.swap(0, 5),
            8..16 => drop(files.pop()),
            16..24 => files.push(PACKAGE_FILES[0]),
            24..32 => files.push("other.bin"),
            _ => {}
        }
        for file in files {
            let sum = match source.byte() {
                0..4 => digits(source, 64).to_uppercase(),
                4..8 => digits(source, 62),
                _ => digits(source, 64),
            };
            let gap = source.pick(&["  ", "  ", "  ", " ", " *", "\t\t", "  ./", "  ./", "  /"]);
            text.push_str(&format!("{sum}{gap}{name}/{file}\n"));
        }
    }
    match source.byte() {
        0..8 => drop(text.pop()),
        8..16 => text.push('\n'),
        16..24 => text.push_str(&source.text(&["\n", "  ", "./", "/", "0", "a"])),
        _ => {}
    }
    let found = parse_sums(&text);
    if let Err(stop) = &found {
        assert_eq!(stop.code, "E_PACKAGE");
    }
    assert_eq!(found.ok(), listed(&text), "{text:?}");
    for name in VERSIONS {
        assert_eq!(version_ok(name), named(name));
    }
    let name = version(source);
    assert_eq!(version_ok(&name), named(&name), "{name:?}");
}

fn amount(source: &mut Source) -> u64 {
    match source.byte() {
        0..8 => 0,
        8..16 => 10_000_000_000,
        16..24 => 9_999_999_999,
        _ => source.number() % 10_000_000_000,
    }
}

fn approved(source: &mut Source) {
    let seed: [u8; 32] = source.array();
    let approver = public_hex(&Seed::from_bytes(&seed).unwrap());
    let mut builds = Vec::new();
    for _ in 0..source.below(4) {
        let digest = |source: &mut Source| {
            let sha256 = match source.byte() {
                0..6 => digits(source, 64).to_uppercase(),
                _ => digits(source, 64),
            };
            Digest {
                bytes: amount(source),
                full: sha256.clone(),
                sha256,
            }
        };
        builds.push(Build {
            version: version(source),
            fit: digest(source),
            system: digest(source),
        });
    }
    let sequence = match source.byte() {
        0..8 => 0,
        8..16 => 9_999_999_999_999_999_999,
        16..24 => 10_000_000_000_000_000_000,
        _ => source.number(),
    };
    let text = approved_text(sequence, &builds, &seed);
    let sized = |bytes: u64| (1..10_000_000_000).contains(&bytes);
    let mut names: Vec<&str> = builds.iter().map(|build| build.version.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    let sound = (1..10_000_000_000_000_000_000).contains(&sequence)
        && names.len() == builds.len()
        && builds.iter().all(|build| {
            named(&build.version)
                && sized(build.fit.bytes)
                && sized(build.system.bytes)
                && lower(&build.fit.sha256, 64)
                && lower(&build.system.sha256, 64)
        });
    let opened = open_approved(text.as_bytes(), &approver);
    if let Err(stop) = &opened {
        assert_eq!(stop.code, "E_PACKAGE");
    }
    assert_eq!(opened.is_ok(), sound, "{text:?}");
    if let Ok(list) = opened {
        assert_eq!(list.sequence, sequence.to_string());
        assert_eq!(list.builds.len(), builds.len());
        assert!(check_approved(&list, &builds).is_ok());
        if let Some(first) = builds.first() {
            let mut other = first.clone();
            match source.byte() % 5 {
                0 => other.fit.bytes ^= 1 << source.below(32),
                1 => other.system.bytes ^= 1 << source.below(32),
                2 => other.fit.sha256 = digits(source, 64),
                3 => other.system.sha256 = digits(source, 64),
                _ => other.version.push('x'),
            }
            let same = other == *first;
            assert_eq!(check_approved(&list, &[other]).is_ok(), same);
        }
    }
    let mut bent = text.clone().into_bytes();
    let at = source.below(bent.len());
    match source.byte() % 4 {
        0 => bent[at] ^= 1 << source.below(7),
        1 => bent.truncate(at),
        2 => bent.insert(at, source.pick(b"\n 0a")),
        _ => drop(bent.remove(at)),
    }
    assert!(
        bent == text.as_bytes() || open_approved(&bent, &approver).is_err(),
        "a changed list was accepted"
    );
    let mut stranger = seed;
    stranger[source.below(32)] ^= 1 << source.below(8);
    let stranger = public_hex(&Seed::from_bytes(&stranger).unwrap());
    assert!(open_approved(text.as_bytes(), &stranger).is_err());
    let mut long = text.into_bytes();
    long.resize(16385, b'\n');
    assert!(open_approved(&long, &approver).is_err());
}

pub fn package(data: &[u8]) {
    let mut source = Source::new(data);
    match source.byte() % 3 {
        0 => sums(&mut source),
        1 => approved(&mut source),
        _ => {
            let approver = public_hex(&Seed::from_bytes(&[7; 32]).unwrap());
            let text = source.text(&[
                "opendot-ota-approved 2\n",
                "sequence ",
                "build ",
                "signature ",
                "\n",
                " ",
                "0",
                "a",
            ]);
            assert!(open_approved(text.as_bytes(), &approver).is_err());
            assert!(open_approved(source.rest(), &approver).is_err());
            let found = parse_sums(&text);
            assert_eq!(found.ok(), listed(&text));
        }
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    let mut out = String::new();
    for group in data.chunks(3) {
        let mut bits = 0u32;
        for (at, byte) in group.iter().enumerate() {
            bits |= u32::from(*byte) << (16 - at * 8);
        }
        for at in 0..4 {
            if at <= group.len() {
                out.push(char::from(ALPHABET[(bits >> (18 - at * 6)) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn mac(source: &mut Source) {
    let text = source.text(&[
        "02", "a4", "FF", "00", ":", "-", " ", "\t", "\n", "g", "ß", "ǆ", "0", "1", "e",
    ]);
    let found = normal_mac(&text);
    let folded: String = text
        .trim()
        .chars()
        .flat_map(char::to_uppercase)
        .filter(|c| !matches!(c, ':' | '-'))
        .collect();
    let even = |digit: u8| b"02468ACE".contains(&digit);
    let sound = folded.len() == 12
        && folded
            .bytes()
            .all(|byte| b"0123456789ABCDEF".contains(&byte))
        && even(folded.as_bytes()[1])
        && folded != "000000000000";
    if let Err(stop) = &found {
        assert_eq!(stop.code, "E_KEYS");
    }
    assert_eq!(found.is_ok(), sound, "{text:?}");
    if let Ok(found) = found {
        assert_eq!(found.len(), 17);
        assert_eq!(found.replace(':', ""), folded);
        assert_eq!(normal_mac(&found).as_ref(), Ok(&found));
        let key = base64(&source.array::<32>());
        let file = api_key_file(&found, &key);
        assert_eq!(read_api_key(&file), Ok((found, key)));
    }
}

fn pair(mac: &str) -> bool {
    let groups: Vec<&str> = mac.split(':').collect();
    groups.len() == 6
        && groups.iter().all(|group| {
            group.len() == 2
                && group
                    .bytes()
                    .all(|byte| b"0123456789ABCDEF".contains(&byte))
        })
}

fn letters(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
}

fn api_key(source: &mut Source) {
    let text = source.text(&[
        concat!("02:00:5E:", "10:00:01"),
        " ",
        "\n",
        "=",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "A",
        ":",
        "0a",
        "+/",
    ]);
    let model = text.strip_suffix('\n').and_then(|body| {
        let (mac, key) = body.split_once(' ')?;
        let sound = pair(mac) && key.strip_suffix('=').is_some_and(|key| letters(key, 43));
        sound.then(|| (mac.to_owned(), key.to_owned()))
    });
    assert_eq!(read_api_key(text.as_bytes()).ok(), model, "{text:?}");
}

const SSH_HEAD: &str = "AAAAC3NzaC1lZDI1NTE5AAAAI";

fn ssh_line(text: &str) -> Option<&str> {
    let body = text.strip_suffix('\n')?.strip_prefix("ssh-ed25519 ")?;
    let tail = body.strip_prefix(SSH_HEAD)?;
    (letters(tail, 43) && b"ABCDEFGHIJKLMNOP".contains(&tail.as_bytes()[0])).then_some(body)
}

fn hex_line(text: &str) -> Option<&str> {
    text.strip_suffix('\n').filter(|body| lower(body, 64))
}

fn key_file(source: &mut Source, ssh: bool) -> String {
    let seed = Seed::from_bytes(&[source.byte() % 3; 32]).unwrap();
    let mut text = if ssh {
        ssh_public(&seed)
    } else {
        format!("{}\n", public_hex(&seed))
    };
    match source.byte() {
        0..8 => drop(text.pop()),
        8..16 => text.push_str(" comment\n"),
        16..24 => text = text.to_uppercase(),
        24..32 => {
            let mut raw = text.into_bytes();
            let at = source.below(raw.len());
            raw[at] = source.byte() & 0x7f;
            text = String::from_utf8(raw).unwrap();
        }
        32..40 => text = source.text(&["ssh-ed25519 ", SSH_HEAD, "A", "\n", "0", "f", " "]),
        _ => {}
    }
    text
}

fn enrolment(source: &mut Source) {
    let approver = key_file(source, false);
    let controller = key_file(source, false);
    let install = key_file(source, true);
    let control = key_file(source, true);
    let device = public_hex(&Seed::from_bytes(&[source.byte() % 3; 32]).unwrap());
    for text in [&approver, &controller] {
        let found = check_hex_key(text.as_bytes(), "key");
        assert_eq!(found.ok().as_deref(), hex_line(text));
    }
    for text in [&install, &control] {
        let found = check_ssh_key(text.as_bytes(), "key");
        assert_eq!(found.ok().as_deref(), ssh_line(text), "{text:?}");
    }
    let files = EnrolmentFiles {
        approver: approver.as_bytes(),
        controller: controller.as_bytes(),
        install: install.as_bytes(),
        control: control.as_bytes(),
    };
    let model = (|| {
        let first = hex_line(&approver)?;
        let second = hex_line(&controller)?;
        let sound = first != second
            && first != device
            && second != device
            && ssh_line(&install)? != ssh_line(&control)?;
        sound.then_some(first)
    })();
    let found = check_enrolment(&files, &device);
    if let Err(stop) = &found {
        assert_eq!(stop.code, "E_KEYS");
    }
    assert_eq!(found.ok().as_deref(), model);
}

fn label(source: &mut Source) {
    let text = source.text(&["a", "z", "0", "9", "-", "A", "_", ".", "é", " ", "echo-dot"]);
    let raw = text.as_bytes();
    let edge = |byte: &u8| matches!(byte, b'a'..=b'z' | b'0'..=b'9');
    let sound = (1..=31).contains(&raw.len())
        && raw.first().is_some_and(edge)
        && raw.last().is_some_and(edge)
        && raw.iter().all(|byte| edge(byte) || *byte == b'-');
    assert_eq!(check_name(&text).is_ok(), sound, "{text:?}");
    let seed: [u8; 32] = source.array();
    let seed = Seed::from_bytes(&seed).unwrap();
    assert!(ssh_line(&ssh_public(&seed)).is_some());
    assert!(check_ssh_key(ssh_public(&seed).as_bytes(), "key").is_ok());
    let private = pkcs8(&seed);
    let coded = base64(&[&[0x04, 0x22, 0x04, 0x20][..], seed.bytes()].concat());
    assert!(private.replace('\n', "").contains(&coded));
    let raw = source.block();
    assert_eq!(Seed::from_bytes(raw).is_ok(), raw.len() == 32);
}

fn settings(source: &mut Source) {
    const PARTS: [&str; 9] = [
        "--gain=2",
        "--name=--output",
        "--output=x",
        "--OUTPUT x",
        "--Output",
        "--mic=Speaker0",
        "\u{e9}",
        "--sp eaker",
        "SPEAKER",
    ];
    const FILL: [&str; 6] = ["", " ", "\t", "\r", "\u{b}", "\u{c}"];
    let mut text = String::new();
    let mut output = false;
    for _ in 0..source.below(5) {
        text.push_str(source.pick(&FILL));
        text.push_str(source.pick(&FILL));
        let first = source.pick(&PARTS);
        output |= first.to_ascii_lowercase().starts_with("--output");
        text.push_str(first);
        for _ in 0..source.below(3) {
            text.push_str(source.pick(&["", " ", "\r"]));
            text.push_str(source.pick(&PARTS));
        }
        text.push_str(source.pick(&["\n", "\r\n", "\n\n"]));
    }
    let speaker = text.to_ascii_lowercase().contains("speaker");
    let verdict = check_settings(text.as_bytes());
    assert_eq!(verdict.is_err(), output || speaker, "{text:?}");
    let _ = check_settings(source.rest());
}

pub fn keys(data: &[u8]) {
    let mut source = Source::new(data);
    match source.byte() % 5 {
        0 => mac(&mut source),
        1 => api_key(&mut source),
        2 => enrolment(&mut source),
        3 => label(&mut source),
        _ => settings(&mut source),
    }
}
