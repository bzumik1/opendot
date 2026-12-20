use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

use bootctl::approved::{Approved, MAX_LIST_BYTES, Package};
use bootctl::confirm::VerifyingKey;
use bootctl::identity::BootId;
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::{BootInfo, BootReason, BuildIdentity, RunningSystem};
use sha2::{Digest, Sha256};

use crate::scrub::{BOOT_BYTES, poll_prepared, read_pair};
use crate::target::SlotVolume;
use crate::{UbiError, UbiStore, current_target};

const EARLIEST: u32 = 1_796_083_200;

#[derive(Clone, Copy)]
pub struct TimeSample {
    pub boot_id: BootId,
    pub epoch_seconds: u32,
    pub uptime: Duration,
}

pub fn project_time(
    sample: Option<TimeSample>,
    boot_id: &BootId,
    uptime: Duration,
) -> io::Result<Duration> {
    let sample = sample.ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotConnected, "maintenance time unavailable")
    })?;
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid maintenance time");
    if &sample.boot_id != boot_id || sample.epoch_seconds < EARLIEST {
        return Err(invalid());
    }
    let elapsed = uptime.checked_sub(sample.uptime).ok_or_else(invalid)?;
    Duration::from_secs(u64::from(sample.epoch_seconds))
        .checked_add(elapsed)
        .filter(|value| value.as_secs() <= u64::from(u32::MAX))
        .ok_or_else(invalid)
}

#[derive(Clone, Copy)]
pub struct Plan<'a> {
    pub packages: [Package; 2],
    pub approver: &'a VerifyingKey,
    pub list: &'a Path,
}

#[derive(Clone, Copy)]
pub struct Approvals<'a> {
    pub approver: &'a VerifyingKey,
    pub list: &'a Path,
}

impl Approvals<'_> {
    pub fn poll(
        self,
        dir: &Path,
        sample: TimeSample,
        uptime: Duration,
        running: &RunningSystem,
    ) -> io::Result<bool> {
        poll_inner(dir, Some(sample), uptime, running, self, None, || Ok(()))
    }

    pub(crate) fn read_list(&self) -> io::Result<Vec<u8>> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid maintenance approval file",
            )
        };
        let named = fs::symlink_metadata(self.list)?;
        if !named.is_file() || named.len() > MAX_LIST_BYTES as u64 {
            return Err(invalid());
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.list)?;
        let opened = file.metadata()?;
        if (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(MAX_LIST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != named.len() {
            return Err(invalid());
        }
        Ok(bytes)
    }

    pub(crate) fn authorize(&self) -> io::Result<(Vec<u8>, Approved)> {
        let bytes = self.read_list()?;
        let approved = Approved::open(self.approver, &bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok((bytes, approved))
    }
}

fn resolve(
    approved: &Approved,
    before: &Snapshot,
    running: &RunningSystem,
) -> io::Result<[Package; 2]> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "missing or ambiguous maintenance build",
        )
    };
    let record = before.newest().ok_or_else(invalid)?;
    let package = |slot: Slot| {
        let mut matches = approved.builds.iter().map(|b| b.package).filter(|p| {
            if slot == running.boot().slot {
                p.identity == *running.build()
            } else {
                p.identity.system.build_id() == record.build_id[usize::from(slot.index())]
            }
        });
        let package = matches.next().ok_or_else(invalid)?;
        if matches.next().is_some() {
            return Err(invalid());
        }
        Ok(package)
    };
    Ok([package(Slot::A)?, package(Slot::B)?])
}

fn eligible(
    snapshot: &Snapshot,
    boot: &BootInfo,
    running: &BuildIdentity,
    fits: &[Package; 2],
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
        && fits[usize::from(boot.slot.index())].identity == *running
        && Slot::ALL.into_iter().zip(fits).all(|(slot, fit)| {
            record.is_bootable(slot)
                && fit.identity.is_complete()
                && record.build_id[usize::from(slot.index())] == fit.identity.system.build_id()
                && (1..=BOOT_BYTES).contains(&u64::from(fit.fit_bytes))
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

fn verify<R: Read>(readers: [R; 2], fits: [Package; 2]) -> io::Result<()> {
    let mut measured = readers.map(|r| Measured(r, Sha256::new()));
    let [a, b] = &mut measured;
    read_pair(a, b, fits.map(|fit| u64::from(fit.fit_bytes)))?;
    for (reader, fit) in measured.into_iter().zip(fits) {
        let got: [u8; 32] = reader.1.finalize().into();
        if got != fit.identity.fit_sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "boot payload mismatch",
            ));
        }
    }
    Ok(())
}

pub fn poll(
    dir: &Path,
    sample: Option<TimeSample>,
    uptime: Duration,
    running: &RunningSystem,
    plan: Plan<'_>,
    opened: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    let approvals = Approvals {
        approver: plan.approver,
        list: plan.list,
    };
    poll_inner(
        dir,
        sample,
        uptime,
        running,
        approvals,
        Some(plan.packages),
        opened,
    )
}

fn poll_inner(
    dir: &Path,
    sample: Option<TimeSample>,
    uptime: Duration,
    running: &RunningSystem,
    approvals: Approvals<'_>,
    expected: Option<[Package; 2]>,
    opened: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    let now = project_time(sample, running.boot_id(), uptime)?;
    let mut store = UbiStore::open().map_err(|error| match error {
        UbiError::Busy => io::ErrorKind::WouldBlock.into(),
        other => io::Error::other(other),
    })?;
    let held = &mut store;
    poll_prepared(dir, now, Some((*running.boot_id(), uptime)), move || {
        let before = Snapshot::load(held);
        let (approved, list) = approvals.authorize()?;
        let fits = match expected {
            Some(pair) if pair.iter().all(|p| list.builds.holds(p)) => pair,
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "maintenance pair is not approved",
                ));
            }
            None => resolve(&list, &before, running)?,
        };
        if !eligible(&before, running.boot(), running.build(), &fits) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "boot records do not authorize maintenance",
            ));
        }
        let volumes = Slot::ALL.map(|slot| SlotVolume::boot(slot, held.target.major));
        let check = move || volumes.into_iter().try_for_each(SlotVolume::check);
        check()?;
        Ok(move || {
            let [a, b] = volumes;
            let files = [a.open()?, b.open()?];
            check()?;
            opened()?;
            verify(files.each_ref(), fits)?;
            check()?;
            if approvals.read_list()? != approved {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "maintenance approval changed",
                ));
            }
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

    #[test]
    fn maintenance_uses_only_a_current_boot_sample() {
        let start = Duration::from_secs(31);
        let sample = TimeSample {
            boot_id: [7; 16],
            epoch_seconds: EARLIEST,
            uptime: start,
        };
        let now = |s, at| project_time(s, &sample.boot_id, at);
        assert_eq!(
            now(None, start).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
        for (s, at) in [
            (
                TimeSample {
                    boot_id: [8; 16],
                    ..sample
                },
                start,
            ),
            (
                TimeSample {
                    epoch_seconds: EARLIEST - 1,
                    ..sample
                },
                start,
            ),
            (sample, start - Duration::from_nanos(1)),
            (sample, Duration::MAX),
            (
                TimeSample {
                    epoch_seconds: u32::MAX,
                    ..sample
                },
                start + Duration::from_secs(1),
            ),
        ] {
            assert_eq!(
                now(Some(s), at).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        let elapsed = Duration::from_millis(1501);
        assert_eq!(
            now(Some(sample), start + elapsed).unwrap(),
            Duration::from_secs(u64::from(EARLIEST)) + elapsed
        );
    }

    fn fits() -> [Package; 2] {
        [1u8, 2].map(|v| Package {
            identity: BuildIdentity {
                fit_sha256: Sha256::digest([v; 3]).into(),
                system: SystemId {
                    bytes: 42,
                    sha256: [v; 32],
                },
            },
            fit_bytes: 3,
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
                build_id: pair.map(|f| f.identity.system.build_id()),
            };
            let view = snapshot(rec);
            let active = pair[usize::from(slot.index())].identity;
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
                invalid[i].identity.system.sha256[0] ^= 1;
                assert!(!eligible(&view, &boot, &active, &invalid));
                invalid = pair;
                invalid[i].fit_bytes = BOOT_BYTES as u32 + 1;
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
