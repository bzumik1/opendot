use bootctl::Slot;
use bootctl::approved::MAX_LIST_BYTES;
use bootctl::confirm::{Nonce, SIGNATURE_BYTES};
use bootctl::identity::{BootId, BuildIdentity, SystemId, unhex};
use bootctl::uboot_bundle::MAX_MANIFEST;

pub const MAX_LINE: usize = 5120;
pub const MAX_REQUEST: usize = MAX_LINE + MAX_LIST_BYTES;
pub const MALFORMED: &str = "malformed";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Statement(Nonce),
    Confirm([u8; SIGNATURE_BYTES]),
    Approve(usize),
    Retained {
        from: BootId,
        slot: Slot,
        build: BuildIdentity,
    },
    Try {
        from: BootId,
        slot: Slot,
        seq: u32,
        build: BuildIdentity,
        rollback: bool,
    },
    Reboot(BootId),
    Reach(BootId),
    LoaderStatement(Nonce),
    LoaderTry {
        from: BootId,
        slot: Slot,
        manifest: Vec<u8>,
    },
    LoaderConfirm([u8; SIGNATURE_BYTES]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Ok(String),
    Refused(String),
    Uncertain(String),
}

pub fn plain(text: &str) -> String {
    text.chars()
        .take(160)
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn reason_text(reason: &str) -> String {
    let reason = plain(reason);
    if reason.is_empty() {
        "unknown".into()
    } else {
        reason
    }
}

impl Reply {
    pub fn ok() -> Reply {
        Reply::Ok(String::new())
    }

    pub fn refused(reason: &str) -> Reply {
        Reply::Refused(plain(reason))
    }

    pub fn uncertain(reason: &str) -> Reply {
        Reply::Uncertain(plain(reason))
    }

    pub fn line(&self) -> String {
        match self {
            Reply::Ok(text) if text.is_empty() => "ok\n".into(),
            Reply::Ok(text) => format!("ok {text}\n"),
            Reply::Refused(reason) => format!("refused {}\n", reason_text(reason)),
            Reply::Uncertain(reason) => format!("uncertain {}\n", reason_text(reason)),
        }
    }

    pub fn parse(line: &str) -> Option<Reply> {
        let line = line.strip_suffix('\n')?;
        if line == "ok" {
            return Some(Reply::ok());
        }
        if let Some(text) = line.strip_prefix("ok ") {
            return Some(Reply::Ok(text.to_owned()));
        }
        if let Some(reason) = line.strip_prefix("refused ") {
            return Some(Reply::Refused(reason.to_owned()));
        }
        line.strip_prefix("uncertain ")
            .map(|reason| Reply::Uncertain(reason.to_owned()))
    }
}

fn decimal(text: &str) -> Option<u32> {
    let plain = !text.is_empty()
        && text.len() <= 10
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    plain.then(|| text.parse().ok()).flatten()
}

fn build(fit: &str, bytes: &str, sha256: &str) -> Option<BuildIdentity> {
    bytes.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
    let system = SystemId::from_manifest(&format!(
        "format 1\nslot-policy uboot\nbytes {bytes}\nsha256 {sha256}\n"
    ))
    .ok()?;
    let build = BuildIdentity {
        fit_sha256: unhex(fit)?,
        system,
    };
    build.is_complete().then_some(build)
}

fn bytes(text: &str, most: usize) -> Option<Vec<u8>> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if pairs.is_empty() || pairs.len() > most || !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|pair| unhex::<1>(std::str::from_utf8(pair).ok()?).map(|[byte]| byte))
        .collect()
}

pub fn parse(line: &[u8]) -> Result<Request, &'static str> {
    if line.len() >= MAX_LINE {
        return Err(MALFORMED);
    }
    let text = std::str::from_utf8(line).map_err(|_| MALFORMED)?;
    let fields: Vec<&str> = text.split(' ').collect();
    let slot = |s: &str| Slot::from_letter(s).ok_or(MALFORMED);
    let id = |s: &str| unhex::<16>(s).ok_or(MALFORMED);
    let identity = |f: &str, b: &str, s: &str| build(f, b, s).ok_or(MALFORMED);
    let number = |s: &str| decimal(s).ok_or(MALFORMED);
    Ok(match fields[..] {
        ["statement", nonce] => Request::Statement(unhex(nonce).ok_or(MALFORMED)?),
        ["confirm", signature] => Request::Confirm(unhex(signature).ok_or(MALFORMED)?),
        ["approve", bytes] => Request::Approve(number(bytes)? as usize),
        ["retained", from, s, fit, bytes, sha] => Request::Retained {
            from: id(from)?,
            slot: slot(s)?,
            build: identity(fit, bytes, sha)?,
        },
        [
            verb @ ("try" | "try-retained"),
            from,
            s,
            seq,
            fit,
            bytes,
            sha,
        ] => Request::Try {
            from: id(from)?,
            slot: slot(s)?,
            seq: number(seq)?,
            build: identity(fit, bytes, sha)?,
            rollback: verb == "try-retained",
        },
        ["reboot", from] => Request::Reboot(id(from)?),
        ["reach", from] => Request::Reach(id(from)?),
        ["uboot-statement", nonce] => Request::LoaderStatement(unhex(nonce).ok_or(MALFORMED)?),
        ["uboot-try", from, s, manifest] => Request::LoaderTry {
            from: id(from)?,
            slot: slot(s)?,
            manifest: bytes(manifest, MAX_MANIFEST).ok_or(MALFORMED)?,
        },
        ["uboot-confirm", signature] => Request::LoaderConfirm(unhex(signature).ok_or(MALFORMED)?),
        _ => return Err(MALFORMED),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit() -> String {
        "ab".repeat(32)
    }

    fn sha() -> String {
        "cd".repeat(32)
    }

    fn good_build() -> BuildIdentity {
        build(&fit(), "4096", &sha()).unwrap()
    }

    #[test]
    fn every_verb_parses_in_its_exact_form_only() {
        let id = "01".repeat(16);
        let nonce = "ef".repeat(32);
        let signature = "12".repeat(64);
        let cases = [
            (format!("statement {nonce}"), Request::Statement([0xef; 32])),
            (format!("confirm {signature}"), Request::Confirm([0x12; 64])),
            ("approve 1234".to_owned(), Request::Approve(1234)),
            ("approve 0".to_owned(), Request::Approve(0)),
            (
                format!("retained {id} a {} 4096 {}", fit(), sha()),
                Request::Retained {
                    from: [1; 16],
                    slot: Slot::A,
                    build: good_build(),
                },
            ),
            (
                format!("try {id} b 7 {} 4096 {}", fit(), sha()),
                Request::Try {
                    from: [1; 16],
                    slot: Slot::B,
                    seq: 7,
                    build: good_build(),
                    rollback: false,
                },
            ),
            (
                format!("try-retained {id} a 0 {} 4096 {}", fit(), sha()),
                Request::Try {
                    from: [1; 16],
                    slot: Slot::A,
                    seq: 0,
                    build: good_build(),
                    rollback: true,
                },
            ),
            (format!("reboot {id}"), Request::Reboot([1; 16])),
            (format!("reach {id}"), Request::Reach([1; 16])),
            (
                format!("uboot-statement {nonce}"),
                Request::LoaderStatement([0xef; 32]),
            ),
            (
                format!("uboot-try {id} b abcdef"),
                Request::LoaderTry {
                    from: [1; 16],
                    slot: Slot::B,
                    manifest: vec![0xab, 0xcd, 0xef],
                },
            ),
            (
                format!("uboot-confirm {signature}"),
                Request::LoaderConfirm([0x12; 64]),
            ),
        ];
        for (line, want) in cases {
            assert_eq!(parse(line.as_bytes()).unwrap(), want, "{line}");
            for bad in [
                format!("{line} "),
                format!(" {line}"),
                format!("{line}\r"),
                format!("{line}\n"),
                format!("{line}  x"),
                line.replacen(' ', "  ", 1),
                line.to_uppercase(),
            ] {
                assert!(parse(bad.as_bytes()).is_err(), "{bad:?}");
            }
        }
    }

    #[test]
    fn malformed_fields_are_refused() {
        let id = "01".repeat(16);
        for line in [
            String::new(),
            "statement".into(),
            format!("statement {}", "e".repeat(63)),
            format!("statement {}", "E".repeat(64)),
            format!("statement {}", "ef".repeat(33)),
            format!("confirm {}", "12".repeat(63)),
            "approve".into(),
            "approve -1".into(),
            "approve 01".into(),
            "approve +1".into(),
            "approve 1 2".into(),
            "approve 99999999999".into(),
            format!("retained {id} c {} 4096 {}", fit(), sha()),
            format!("retained {id} A {} 4096 {}", fit(), sha()),
            format!("retained {id} a {} 4097 {}", fit(), sha()),
            format!("retained {id} a {} 04096 {}", fit(), sha()),
            format!("retained {id} a {} +4096 {}", fit(), sha()),
            format!("retained {id} a {} 0 {}", fit(), sha()),
            format!("retained {id} a {} 4096", fit()),
            format!("retained {} a {} 4096 {}", &id[2..], fit(), sha()),
            format!("retained {id} a {} 4096 {}", "00".repeat(32), sha()),
            format!("retained {id} a {} 4096 {}", fit(), "00".repeat(32)),
            format!("try {id} a 01 {} 4096 {}", fit(), sha()),
            format!("try {id} a -1 {} 4096 {}", fit(), sha()),
            format!("try {id} a 4294967296 {} 4096 {}", fit(), sha()),
            format!("try {id} a {} 4096 {}", fit(), sha()),
            format!("try-retained {id} a x {} 4096 {}", fit(), sha()),
            format!("try-rollback {id} a 1 {} 4096 {}", fit(), sha()),
            "reboot".into(),
            format!("reboot {id} now"),
            format!("reach {}", &id[..30]),
            format!("uboot-statement {}", "ef".repeat(31)),
            format!("uboot-confirm {}", "12".repeat(65)),
            format!("uboot-try {id} b"),
            format!("uboot-try {id} b abc"),
            format!("uboot-try {id} b ABCD"),
            format!("uboot-try {id} c abcd"),
            format!("uboot-try {id} b {}", "ab".repeat(MAX_MANIFEST + 1)),
            "install x".into(),
            "unknown".into(),
        ] {
            assert_eq!(parse(line.as_bytes()), Err(MALFORMED), "{line:?}");
        }
        assert!(parse(b"\xff").is_err());
        let longest = format!("uboot-try {id} b {}", "ab".repeat(MAX_MANIFEST));
        assert!(longest.len() < MAX_LINE);
        assert!(parse(longest.as_bytes()).is_ok());
        assert!(parse(&vec![b'a'; MAX_LINE]).is_err());
    }

    #[test]
    fn replies_round_trip_and_stay_plain() {
        for reply in [
            Reply::ok(),
            Reply::Ok("12".into()),
            Reply::refused("busy"),
            Reply::uncertain("control-lost"),
        ] {
            assert_eq!(Reply::parse(&reply.line()), Some(reply));
        }
        assert_eq!(Reply::refused("a b\nc:é").line(), "refused a-b-c--\n");
        assert_eq!(Reply::ok().line(), "ok\n");
        assert_eq!(Reply::refused("").line(), "refused unknown\n");
        assert_eq!(
            Reply::Uncertain(String::new()).line(),
            "uncertain unknown\n"
        );
        assert!(Reply::refused(&"x".repeat(5000)).line().len() < MAX_LINE);
        for bad in ["", "ok", "okay\n", "refused\n", "maybe x\n", "ok x"] {
            assert_eq!(Reply::parse(bad), None, "{bad:?}");
        }
    }
}
