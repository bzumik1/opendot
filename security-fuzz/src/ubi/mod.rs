#[path = "../../../bootctl-ubi/src"]
#[allow(unused_imports)]
mod volumes {
    pub mod scrub;
}

#[path = "../../../bootctl-ubi/src/control"]
mod control {
    pub mod wire;
}

mount! {
    target: "../../../bootctl-ubi/src/target.rs" + probe;
}

use crate::{scratch::Scratch, source::Source};
use bootctl::{
    crc::crc32,
    identity::{BuildIdentity, hex},
};
use control::wire::{self, Request};
use std::{cell::Cell, fs, io, io::Read, time::Duration};
pub use target::probe::identity;
use volumes::scrub;

const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);
const RETRY: Duration = Duration::from_secs(3600);
const LATEST: u64 = u32::MAX as u64;

type Boot = Option<([u8; 16], Duration)>;

#[derive(Clone, Default)]
struct Entry {
    success: Option<Duration>,
    attempt: Option<Duration>,
    boot: Boot,
    elapsed: Duration,
}

impl Entry {
    fn encode(&self) -> Vec<u8> {
        let magic: &[u8; 8] = match (&self.boot, self.elapsed.is_zero()) {
            (None, _) => b"ODSCRUB1",
            (_, true) => b"ODSCRUB2",
            _ => b"ODSCRUB3",
        };
        let mut out = magic.to_vec();
        for time in [self.success, self.attempt] {
            let time = time.map_or((0, 0, 0), |t| (1u32, t.subsec_nanos(), t.as_secs()));
            out.extend(time.0.to_le_bytes());
            out.extend(time.1.to_le_bytes());
            out.extend(time.2.to_le_bytes());
        }
        if let Some((id, uptime)) = self.boot {
            out.extend(id);
            out.extend(uptime.as_secs().to_le_bytes());
            out.extend(uptime.subsec_nanos().to_le_bytes());
            if !self.elapsed.is_zero() {
                out.extend((self.elapsed.as_nanos() as u64).to_le_bytes());
            }
        }
        out.extend(crc32(&out).to_le_bytes());
        out
    }

    fn last(&self) -> Option<Duration> {
        self.attempt.or(self.success)
    }

    fn wait(&self) -> Duration {
        match self.attempt {
            Some(_) => RETRY,
            None => WEEK,
        }
    }

    fn usable(&self) -> bool {
        let Some(last) = self.last() else {
            return false;
        };
        let seen = last.checked_add(self.elapsed);
        let anchored = self.boot.is_some() && !self.elapsed.is_zero();
        self.success.is_none_or(|success| success <= last)
            && (!anchored
                || self.elapsed < self.wait() && seen.is_some_and(|seen| seen.as_secs() <= LATEST))
    }

    fn time(&self, now: Duration, boot: Boot) -> Option<Duration> {
        let Some((saved, start)) = self.boot else {
            return Some(now);
        };
        let (id, uptime) = boot?;
        let seen = self.last()?.checked_add(self.elapsed)?;
        if now < seen {
            return None;
        }
        if id != saved {
            return Some(now);
        }
        let time = seen.checked_add(uptime.checked_sub(start)?)?;
        (time.as_secs() <= LATEST).then_some(time)
    }

    fn next(&self, now: Duration, boot: Boot, fails: bool) -> Option<(bool, Entry)> {
        let time = self.time(now, boot)?;
        let mut next = self.clone();
        if let Some(last) = self.last() {
            let passed = time.checked_sub(last)?;
            if passed < self.wait() {
                if boot.map(|(id, _)| id) != self.boot.map(|(id, _)| id) {
                    (next.boot, next.elapsed) = (boot, passed);
                }
                return Some((false, next));
            }
        }
        (next.boot, next.elapsed) = (boot, Duration::ZERO);
        match fails {
            true => next.attempt = Some(time),
            false => (next.success, next.attempt) = (Some(time), None),
        }
        Some((true, next))
    }
}

fn instant(source: &mut Source) -> Duration {
    let base = Duration::from_secs(1_800_000_000);
    match source.below(8) {
        0 => Duration::new(source.number(), source.u32() % 1_000_000_000),
        1 => Duration::ZERO,
        _ => base + Duration::from_secs(u64::from(source.u32()) % (3 * WEEK.as_secs())),
    }
}

fn span(source: &mut Source) -> Duration {
    match source.below(4) {
        0 => Duration::from_nanos(source.number()),
        1 => Duration::ZERO,
        _ => Duration::from_secs(u64::from(source.u32()) % WEEK.as_secs()),
    }
}

pub fn schedule(data: &[u8]) {
    let mut source = Source::new(data);
    let [boot, saved] = [(); 2].map(|()| {
        source
            .bool()
            .then(|| ([source.byte() % 2; 16], span(&mut source)))
    });
    let entry = Entry {
        success: source.bool().then(|| instant(&mut source)),
        attempt: source.bool().then(|| instant(&mut source)),
        boot: saved,
        elapsed: span(&mut source),
    };
    let mut state = entry.encode();
    let clean = state.clone();
    let intact = match source.below(4) {
        0 => {
            let length = state.len();
            state.resize(source.below(length + 8), source.byte());
            state.len() == length
        }
        1 => {
            let at = source.below(state.len());
            let change = source.byte();
            state[at] ^= change;
            change == 0
        }
        2 => {
            let body = state.len() - 4;
            let at = source.below(body);
            state[at] ^= source.byte();
            let sum = crc32(&state[..body]);
            state[body..].copy_from_slice(&sum.to_le_bytes());
            true
        }
        _ => true,
    };
    let scratch = Scratch::new().unwrap();
    let path = scratch.path().join("weekly");
    if source.below(16) != 0 {
        fs::write(&path, &state).unwrap();
    }
    let existed = path.exists();
    let now = match (source.below(4), entry.last()) {
        (0, _) | (_, None) => instant(&mut source),
        (_, Some(last)) => {
            let near = [Duration::ZERO, RETRY, WEEK, entry.elapsed];
            let later = last.saturating_add(source.pick(&near));
            match source.below(4) {
                0 => later.saturating_sub(Duration::from_nanos(1)),
                1 => later.saturating_add(span(&mut source)),
                _ => later,
            }
        }
    };
    let scans = Cell::new(0);
    let fails = source.bool();
    let poll = |now, boot, fails: bool| {
        scrub::poll_prepared(scratch.path(), now, boot, || {
            Ok(|| {
                scans.set(scans.get() + 1);
                match fails {
                    true => Err(io::ErrorKind::Other.into()),
                    false => Ok(()),
                }
            })
        })
    };
    let result = poll(now, boot, fails);
    assert!(scans.get() <= 1 && (scans.get() == 1 || !matches!(result, Ok(true))));
    if existed && !intact {
        assert!(
            result.is_err() && scans.get() == 0,
            "damaged state ran a scan"
        );
        assert_eq!(fs::read(&path).unwrap(), state);
    }
    if !existed || state == clean {
        let entry = if existed { entry } else { Entry::default() };
        let next = match !existed || entry.usable() {
            true => entry.next(now, boot, fails),
            false => None,
        };
        let kept = fs::read(&path).ok();
        match next {
            None => {
                assert!(result.is_err() && scans.get() == 0, "a refused scan ran");
                assert_eq!(kept, existed.then_some(state));
            }
            Some((due, next)) => {
                assert_eq!(scans.get(), i32::from(due), "a scan at the wrong time");
                assert_eq!(result.as_ref().ok(), (!due || !fails).then_some(&due));
                assert_eq!(kept, Some(next.encode()));
            }
        }
    }
    if result.is_ok() || scans.get() == 1 {
        let before = scans.get();
        let again = poll(now, boot, false);
        assert!(
            !matches!(again, Ok(true)) && scans.get() == before,
            "a scan was repeated at once"
        );
        assert!(fs::metadata(&path).unwrap().len() <= 80);
    }
}

pub fn commands(data: &[u8]) {
    let mut source = Source::new(data);
    let line = match source.below(4) {
        0 => source.rest().to_vec(),
        _ => {
            let mut words = vec![source.pick(&VERBS).to_owned()];
            for _ in 0..source.below(8) {
                words.push(word(&mut source));
            }
            words.join(" ").into_bytes()
        }
    };
    let Ok(request) = wire::parse(&line) else {
        return;
    };
    assert!(line.len() < wire::MAX_LINE, "a long line was accepted");
    assert_eq!(told(&request).as_bytes(), line, "a line has two spellings");
}

const VERBS: [&str; 11] = [
    "statement",
    "confirm",
    "approve",
    "retained",
    "try",
    "try-retained",
    "reboot",
    "reach",
    "uboot-statement",
    "uboot-try",
    "uboot-confirm",
];

fn word(source: &mut Source) -> String {
    match source.below(8) {
        0 => source.number().to_string(),
        1 => source
            .pick(&["a", "b", "c", "", "A", "+1", "01"])
            .to_owned(),
        2 => (source.below(4096) * 4096).to_string(),
        3 => hex(&[source.byte(); 16]),
        4 | 5 => hex(&[source.byte(); 32]),
        6 => hex(&[source.byte(); 64]),
        _ => hex(source.block()),
    }
}

fn told(request: &Request) -> String {
    let named = |build: &BuildIdentity| {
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
        Request::Approve(bytes) => format!("approve {bytes}"),
        Request::Retained { from, slot, build } => {
            format!("retained {} {} {}", hex(from), slot.letter(), named(build))
        }
        Request::Try {
            from,
            slot,
            seq,
            build,
            rollback,
        } => format!(
            "try{} {} {} {seq} {}",
            if *rollback { "-retained" } else { "" },
            hex(from),
            slot.letter(),
            named(build)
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
            slot.letter(),
            hex(manifest)
        ),
        Request::LoaderConfirm(signature) => format!("uboot-confirm {}", hex(signature)),
    }
}

pub fn pair(data: &[u8]) {
    let mut source = Source::new(data);
    let wanted = [0, 1].map(|_| match source.below(4) {
        0 => source.number(),
        _ => source.below(40_000) as u64,
    });
    let held = wanted.map(|size| match source.below(4) {
        0 => source.below(40_000) as u64,
        _ => size,
    });
    let mut readers = held.map(|size| io::repeat(0).take(size));
    let [a, b] = &mut readers;
    let result = scrub::read_pair(a, b, wanted);
    let sized = |size: &u64| (1..=scrub::BOOT_BYTES).contains(size);
    let enough = wanted.iter().zip(&held).all(|(size, held)| held >= size);
    assert_eq!(result.is_ok(), wanted.iter().all(sized) && enough);
}
