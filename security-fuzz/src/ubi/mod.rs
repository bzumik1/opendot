#[path = "../../../bootctl-ubi/src"]
#[allow(unused_imports)]
mod volumes {
    pub mod scrub;
}

mount! {
    target: "../../../bootctl-ubi/src/target.rs" + probe;
}

use crate::{scratch::Scratch, source::Source};
use bootctl::crc::crc32;
use std::{cell::Cell, fs, io, io::Read, time::Duration};
pub use target::probe::identity;
use volumes::scrub;

const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);

struct Entry {
    success: Option<Duration>,
    attempt: Option<Duration>,
    boot: Option<([u8; 16], Duration)>,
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
    let boot = source
        .bool()
        .then(|| ([source.byte() % 2; 16], span(&mut source)));
    let entry = Entry {
        success: source.bool().then(|| instant(&mut source)),
        attempt: source.bool().then(|| instant(&mut source)),
        boot: boot.map(|(id, _)| (id, span(&mut source))),
        elapsed: span(&mut source),
    };
    let mut state = entry.encode();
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
    let now = instant(&mut source);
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
