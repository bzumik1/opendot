use super::scan::{Scan, hex, wide};
use crate::source::Source;
use bootctl::{
    Slot,
    identity::{BuildIdentity, SystemId},
};
use bootctl_ubi::control::{
    serve::split,
    wire::{Reply, Request, parse, plain},
};

const LINE: usize = 5120;
const LIST: usize = 16 * 1024;

fn build(scan: &mut Scan<'_>) -> Option<BuildIdentity> {
    let fit_sha256 = scan.hex()?;
    scan.word(" ")?;
    let bytes = scan.number()?;
    scan.word(" ")?;
    let sha256 = scan.hex()?;
    let whole = bytes != 0 && bytes < 1_000_000_000 && bytes % 4096 == 0;
    (whole && fit_sha256 != [0; 32] && sha256[..8] != [0; 8]).then_some(BuildIdentity {
        fit_sha256,
        system: SystemId { bytes, sha256 },
    })
}

fn slot(scan: &mut Scan<'_>) -> Option<Slot> {
    Some([Slot::A, Slot::B][scan.either(&["a ", "b "])?])
}

pub fn reference(line: &[u8]) -> Option<Request> {
    if line.len() >= LINE {
        return None;
    }
    let mut scan = Scan(std::str::from_utf8(line).ok()?);
    let verb = scan.until(&[' ']);
    scan.word(" ")?;
    let request = match verb {
        "statement" => Request::Statement(scan.hex()?),
        "confirm" => Request::Confirm(scan.hex()?),
        "approve" => Request::Approve(scan.number()? as usize),
        "reboot" => Request::Reboot(scan.hex()?),
        "reach" => Request::Reach(scan.hex()?),
        "uboot-statement" => Request::LoaderStatement(scan.hex()?),
        "uboot-confirm" => Request::LoaderConfirm(scan.hex()?),
        "retained" => {
            let from = scan.hex()?;
            scan.word(" ")?;
            Request::Retained {
                from,
                slot: slot(&mut scan)?,
                build: build(&mut scan)?,
            }
        }
        "try" | "try-retained" => {
            let from = scan.hex()?;
            scan.word(" ")?;
            let slot = slot(&mut scan)?;
            let seq = scan.number()?;
            scan.word(" ")?;
            Request::Try {
                from,
                slot,
                seq,
                build: build(&mut scan)?,
                rollback: verb == "try-retained",
            }
        }
        "uboot-try" => {
            let from = scan.hex()?;
            scan.word(" ")?;
            let slot = slot(&mut scan)?;
            let mut manifest = Vec::new();
            while let Some([byte]) = scan.hex::<1>() {
                manifest.push(byte);
            }
            if manifest.is_empty() || manifest.len() > 2048 {
                return None;
            }
            Request::LoaderTry {
                from,
                slot,
                manifest,
            }
        }
        _ => return None,
    };
    scan.done().then_some(request)
}

fn letter(slot: Slot) -> char {
    match slot {
        Slot::A => 'a',
        Slot::B => 'b',
    }
}

fn spelled(request: &Request) -> String {
    let build = |build: &BuildIdentity| {
        format!(
            "{} {} {}",
            hex(&build.fit_sha256),
            build.system.bytes,
            hex(&build.system.sha256)
        )
    };
    match request {
        Request::Statement(nonce) => format!("statement {}", hex(nonce)),
        Request::Confirm(signature) => format!("confirm {}", hex(signature)),
        Request::Approve(length) => format!("approve {length}"),
        Request::Retained {
            from,
            slot,
            build: held,
        } => {
            format!("retained {} {} {}", hex(from), letter(*slot), build(held))
        }
        Request::Try {
            from,
            slot,
            seq,
            build: held,
            rollback,
        } => format!(
            "{} {} {} {seq} {}",
            if *rollback { "try-retained" } else { "try" },
            hex(from),
            letter(*slot),
            build(held)
        ),
        Request::Reboot(from) => format!("reboot {}", hex(from)),
        Request::Reach(from) => format!("reach {}", hex(from)),
        Request::LoaderStatement(nonce) => format!("uboot-statement {}", hex(nonce)),
        Request::LoaderTry {
            from,
            slot,
            manifest,
        } => format!(
            "uboot-try {} {} {}",
            hex(from),
            letter(*slot),
            hex(manifest)
        ),
        Request::LoaderConfirm(signature) => format!("uboot-confirm {}", hex(signature)),
    }
}

fn sound(request: &Request) -> bool {
    let whole = |build: &BuildIdentity| {
        let bytes = build.system.bytes;
        bytes != 0
            && bytes < 1_000_000_000
            && bytes.is_multiple_of(4096)
            && build.fit_sha256 != [0; 32]
            && build.system.sha256[..8] != [0; 8]
    };
    match request {
        Request::Approve(length) => u32::try_from(*length).is_ok(),
        Request::Retained { build, .. } | Request::Try { build, .. } => whole(build),
        Request::LoaderTry { manifest, .. } => (1..=2048).contains(&manifest.len()),
        _ => true,
    }
}

fn drawn(source: &mut Source<'_>) -> Request {
    let kind = source.byte();
    let slot = if kind & 0x80 == 0 { Slot::A } else { Slot::B };
    let build = |source: &mut Source<'_>| BuildIdentity {
        fit_sha256: wide(source.block()),
        system: SystemId {
            bytes: match source.byte() {
                byte @ 0..=127 => u32::from(byte) * 4096,
                _ => source.number() as u32,
            },
            sha256: wide(source.block()),
        },
    };
    match kind % 11 {
        0 => Request::Statement(wide(source.block())),
        1 => Request::Confirm(wide(source.block())),
        2 => Request::Approve(source.number() as usize),
        3 => Request::Retained {
            from: wide(source.block()),
            slot,
            build: build(source),
        },
        4 | 5 => Request::Try {
            from: wide(source.block()),
            slot,
            seq: source.number() as u32,
            build: build(source),
            rollback: kind % 11 == 5,
        },
        6 => Request::Reboot(wide(source.block())),
        7 => Request::Reach(wide(source.block())),
        8 => Request::LoaderStatement(wide(source.block())),
        9 => Request::LoaderTry {
            from: wide(source.block()),
            slot,
            manifest: {
                let length = usize::from(source.u16()) % 2052;
                let fill = source.byte();
                let mut manifest = source.block().to_vec();
                manifest.resize(length, fill);
                manifest
            },
        },
        _ => Request::LoaderConfirm(wide(source.block())),
    }
}

fn changed(line: &str, source: &mut Source<'_>) -> Vec<u8> {
    let mut raw = line.as_bytes().to_vec();
    let at = usize::from(source.u16()) % (raw.len() + 1);
    match source.byte() % 10 {
        0 => raw.insert(at, b' '),
        1 => raw.insert(at, b'0'),
        2 => raw.truncate(at),
        3 => {
            if let Some(byte) = raw.get_mut(at) {
                *byte = byte.to_ascii_uppercase();
            }
        }
        4 => raw.push(b' '),
        5 => raw.insert(at, b'+'),
        6 => {
            if let Some(byte) = raw.get_mut(at) {
                *byte = source.byte();
            }
        }
        7 => raw.resize(
            raw.len().max(LINE - 1 + usize::from(source.byte() % 3)),
            b'0',
        ),
        8 => raw.insert(at, b'a'),
        _ => raw.insert(at, 0),
    }
    raw
}

fn alike(line: &[u8]) -> Option<Request> {
    let found = parse(line).ok();
    assert_eq!(found, reference(line));
    if let Some(request) = &found {
        assert_eq!(spelled(request).as_bytes(), line);
        assert!(sound(request));
    }
    found
}

fn framed(line: &[u8], rest: &[u8]) {
    let data = [line, b"\n", rest].concat();
    let request = match data.iter().position(|byte| *byte == b'\n') {
        Some(end) if end < LINE => {
            reference(&data[..end]).map(|request| (request, &data[end + 1..]))
        }
        _ => None,
    };
    let wanted = match request {
        None => Err("malformed"),
        Some((Request::Approve(length), rest)) if length > LIST || rest.len() > length => {
            Err("approval-too-long")
        }
        Some((Request::Approve(length), rest)) if rest.len() < length => {
            Err("approval-interrupted")
        }
        Some((request, rest)) if matches!(request, Request::Approve(_)) || rest.is_empty() => {
            Ok((request, rest))
        }
        Some(_) => Err("malformed"),
    };
    match (split(&data), wanted) {
        (Ok(found), Ok(wanted)) => assert_eq!(found, wanted),
        (Err(reply), Err(reason)) => assert_eq!(reply.line(), format!("refused {reason}\n")),
        (found, wanted) => panic!("{found:?} is not {wanted:?}"),
    }
}

fn replied(source: &mut Source<'_>) {
    let text = String::from_utf8_lossy(source.block()).into_owned();
    let cut = plain(&text);
    assert!(cut.chars().count() == text.chars().count().min(160));
    assert!(
        cut.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    );
    let named = if cut.is_empty() { "unknown" } else { &cut };
    let refused = Reply::refused(&text);
    assert_eq!(refused.line(), format!("refused {named}\n"));
    assert_eq!(
        Reply::parse(&refused.line()),
        Some(Reply::Refused(named.to_owned()))
    );
    let uncertain = Reply::uncertain(&text);
    assert_eq!(uncertain.line(), format!("uncertain {named}\n"));
    assert_eq!(
        Reply::parse(&uncertain.line()),
        Some(Reply::Uncertain(named.to_owned()))
    );
    assert_eq!(Reply::parse(&Reply::ok().line()), Some(Reply::ok()));
    let wanted = match text.strip_suffix('\n') {
        None => None,
        Some("ok") => Some(Reply::Ok(String::new())),
        Some(line) => {
            let mut scan = Scan(line);
            match scan.either(&["ok ", "refused ", "uncertain "]) {
                Some(0) => Some(Reply::Ok(scan.0.to_owned())),
                Some(1) => Some(Reply::Refused(scan.0.to_owned())),
                Some(_) => Some(Reply::Uncertain(scan.0.to_owned())),
                None => None,
            }
        }
    };
    assert_eq!(Reply::parse(&text), wanted);
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let mode = source.byte();
    match mode % 4 {
        0 => {
            let request = drawn(&mut source);
            let line = spelled(&request);
            let found = alike(line.as_bytes());
            assert_eq!(found, sound(&request).then_some(request));
            let rest = [source.byte()].repeat(usize::from(source.u16()) % (LIST + 2));
            framed(line.as_bytes(), &rest);
        }
        1 => {
            let line = changed(&spelled(&drawn(&mut source)), &mut source);
            alike(&line);
            framed(&line, source.block());
        }
        2 => {
            let rest = source.block().to_vec();
            alike(source.rest());
            framed(source.rest(), &rest);
        }
        _ => replied(&mut source),
    }
}
