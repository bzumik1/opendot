use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::{BootInfo, BootReason, BuildIdentity, RunningSystem};
use sha2::{Digest, Sha256};

use crate::scrub::{BOOT_BYTES, poll_prepared, read_pair};
use crate::{UbiError, UbiStore, current_target};

#[derive(Clone, Copy)]
pub struct Fit {
    pub build: BuildIdentity,
    pub bytes: u64,
}

fn eligible(
    snapshot: &Snapshot,
    boot: &BootInfo,
    running: &BuildIdentity,
    fits: &[Fit; 2],
) -> bool {
    let Some(record) = snapshot.newest() else {
        return false;
    };
    snapshot.consistent()
        && record.validate().is_ok()
        && record.fallback_allowed()
        && boot.reason == BootReason::Normal
        && !boot.trial
        && boot.fail_count == 0
        && record.active == boot.slot
        && record.seq == boot.record_seq
        && fits[usize::from(boot.slot.index())].build == *running
        && Slot::ALL.into_iter().zip(fits).all(|(slot, fit)| {
            record.is_bootable(slot)
                && fit.build.is_complete()
                && record.build_id[usize::from(slot.index())] == fit.build.system.build_id()
                && (1..=BOOT_BYTES).contains(&fit.bytes)
        })
}

struct Measured<R>(R, Sha256);

impl<R: Read> Read for Measured<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.update(&buf[..n]);
        Ok(n)
    }
}

fn verify<R: Read>(readers: [R; 2], fits: [Fit; 2]) -> io::Result<()> {
    let mut measured = readers.map(|r| Measured(r, Sha256::new()));
    let [a, b] = &mut measured;
    read_pair(a, b, fits.map(|fit| fit.bytes))?;
    for (reader, fit) in measured.into_iter().zip(fits) {
        let got: [u8; 32] = reader.1.finalize().into();
        if got != fit.build.fit_sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "boot payload mismatch",
            ));
        }
    }
    Ok(())
}

pub fn poll<R: Read>(
    dir: &Path,
    now: Duration,
    running: &RunningSystem,
    fits: [Fit; 2],
    open: impl FnOnce() -> io::Result<[R; 2]>,
) -> io::Result<bool> {
    let mut store = UbiStore::open().map_err(|error| match error {
        UbiError::Busy => io::ErrorKind::WouldBlock.into(),
        other => io::Error::other(other),
    })?;
    let held = &mut store;
    poll_prepared(dir, now, move || {
        let before = Snapshot::load(held);
        if !eligible(&before, running.boot(), running.build(), &fits) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "boot records do not authorize maintenance",
            ));
        }
        Ok(move || {
            verify(open()?, fits)?;
            if Snapshot::load(held) != before
                || current_target().map_err(io::Error::other)? != held.target
            {
                return Err(io::Error::other("storage changed during maintenance"));
            }
            Ok(())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::SystemId;
    use bootctl::mem::MemStore;
    use bootctl::record::{FLAG_FALLBACK_ALLOWED, Record};

    fn fits() -> [Fit; 2] {
        [1u8, 2].map(|v| Fit {
            build: BuildIdentity {
                fit_sha256: Sha256::digest([v; 3]).into(),
                system: SystemId {
                    bytes: 42,
                    sha256: [v; 32],
                },
            },
            bytes: 3,
        })
    }

    fn snapshot(rec: Record) -> Snapshot {
        let row = rec.encode().unwrap();
        Snapshot::load(&mut MemStore::with_copies(row.clone(), row))
    }

    #[test]
    fn only_a_normal_known_pair_with_two_matching_records_is_eligible() {
        let pair = fits();
        for slot in Slot::ALL {
            let boot = BootInfo {
                slot,
                reason: BootReason::Normal,
                trial: false,
                fail_count: 0,
                record_seq: 42,
            };
            let rec = Record {
                seq: 42,
                active: slot,
                flags: 7,
                max_fail: 3,
                commit_time: 0,
                build_id: pair.map(|f| f.build.system.build_id()),
            };
            let view = snapshot(rec);
            let active = pair[usize::from(slot.index())].build;
            assert!(eligible(&view, &boot, &active, &pair));
            for reason in BootReason::ALL {
                if reason != BootReason::Normal {
                    assert!(!eligible(
                        &view,
                        &BootInfo { reason, ..boot },
                        &active,
                        &pair
                    ));
                }
            }
            for other in [
                BootInfo {
                    trial: true,
                    ..boot
                },
                BootInfo {
                    fail_count: 1,
                    ..boot
                },
                BootInfo {
                    record_seq: 43,
                    ..boot
                },
                BootInfo {
                    slot: slot.other(),
                    ..boot
                },
            ] {
                assert!(!eligible(&view, &other, &active, &pair));
            }
            for flags in [slot.bootable_flag() | FLAG_FALLBACK_ALLOWED, 3] {
                assert!(!eligible(
                    &snapshot(Record { flags, ..rec }),
                    &boot,
                    &active,
                    &pair
                ));
            }
            let mut stale = view.clone();
            stale.copies[1] = snapshot(Record { seq: 41, ..rec }).copies[1].clone();
            assert!(!eligible(&stale, &boot, &active, &pair));
            let mut wrong = active;
            wrong.fit_sha256[24] ^= 1;
            assert!(!eligible(&view, &boot, &wrong, &pair));
            for i in 0..2 {
                let mut invalid = pair;
                invalid[i].build.system.sha256[0] ^= 1;
                assert!(!eligible(&view, &boot, &active, &invalid));
                invalid = pair;
                invalid[i].bytes = BOOT_BYTES + 1;
                assert!(!eligible(&view, &boot, &active, &invalid));
            }
        }
    }

    #[test]
    fn both_payloads_must_match_their_approved_digest() {
        let pair = fits();
        verify([&[1; 3][..], &[2; 3][..]], pair).unwrap();
        for data in [[[1; 3], [3; 3]], [[0; 3], [2; 3]], [[2; 3], [1; 3]]] {
            assert_eq!(
                verify(data.each_ref().map(|d| d.as_slice()), pair)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
