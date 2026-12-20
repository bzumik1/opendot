use std::io;

use bootctl::approved::Approved;
use bootctl::confirm::DeviceKey;
use bootctl::{
    BootInfo, BuildIdentity, Order, RecordStore, RunningSystem, Snapshot, TrialRequest, txn,
};

use crate::UbiStore;
use crate::maintenance::Approvals;
use crate::verify::invalid;

fn checked<S: RecordStore, T>(
    store: &mut S,
    boot: &BootInfo,
    active: &BuildIdentity,
    order: &Order,
    measure: impl FnOnce(&mut S) -> io::Result<T>,
) -> io::Result<TrialRequest> {
    let before = Snapshot::load(store);
    let record = before
        .newest()
        .ok_or_else(|| invalid("missing trial record"))?;
    if !before.consistent()
        || record.validate().is_err()
        || !active.is_complete()
        || !order.build.is_complete()
        || record.build_id[usize::from(boot.slot.index())] != active.system.build_id()
        || record.seq != order.seq
    {
        return Err(invalid("trial record mismatch"));
    }
    let request = txn::authorize_trial(store, boot, order.slot, &order.build)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("trial refused: {e:?}")))?;
    if request.seq() != order.seq || Snapshot::load(store) != before {
        return Err(invalid("trial record changed before measurement"));
    }
    let _held = measure(store)?;
    if Snapshot::load(store) != before {
        return Err(invalid("trial record changed during measurement"));
    }
    Ok(request)
}

fn with_approvals<T>(
    approvals: Approvals<'_>,
    measure: impl FnOnce(&Approved) -> io::Result<T>,
) -> io::Result<T> {
    let (bytes, approved) = approvals.authorize()?;
    let held = measure(&approved)?;
    if approvals.read_list()? != bytes {
        return Err(invalid("trial approval changed"));
    }
    Ok(held)
}

impl UbiStore {
    pub fn authorize_trial(
        &mut self,
        device: &DeviceKey,
        running: &RunningSystem,
        order: &Order,
        approvals: Approvals<'_>,
    ) -> io::Result<TrialRequest> {
        self.preflight(device, running, order, approvals, true)
    }

    pub fn authorize_rollback(
        &mut self,
        device: &DeviceKey,
        running: &RunningSystem,
        order: &Order,
        approvals: Approvals<'_>,
    ) -> io::Result<TrialRequest> {
        self.preflight(device, running, order, approvals, false)
    }

    fn preflight(
        &mut self,
        device: &DeviceKey,
        running: &RunningSystem,
        order: &Order,
        approvals: Approvals<'_>,
        require_running_files: bool,
    ) -> io::Result<TrialRequest> {
        if device != &order.device || running.boot_id() != &order.from_boot {
            return Err(invalid("trial device or boot mismatch"));
        }
        checked(self, running.boot(), running.build(), order, |store| {
            with_approvals(approvals, |approved| {
                let resolve = |build: &BuildIdentity| {
                    approved
                        .builds
                        .by_fit(&build.fit_sha256)
                        .filter(|p| p.identity == *build)
                        .ok_or_else(|| invalid("unapproved trial pair"))
                };
                let candidate = resolve(&order.build)?;
                let active = if require_running_files {
                    Some((
                        resolve(running.build())?,
                        store.open_slot(running.boot().slot)?,
                    ))
                } else {
                    None
                };
                let target = store.open_slot(order.slot)?;
                if let Some((package, files)) = &active {
                    files.verify(package)?;
                }
                target.verify(candidate)?;
                if let Some((_, files)) = &active {
                    files.check(store)?;
                }
                target.check(store)?;
                Ok((active.map(|(_, files)| files), target))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::mem::{MemStore, OpKind};
    use bootctl::{BootReason, Record, Slot, SystemId};

    #[test]
    fn replacing_an_approved_list_during_measurement_requires_a_new_check() {
        use bootctl::approved::{Builds, body, signed_message, with_signature};
        use bootctl::identity::hex;
        use ed25519_dalek::{Signer, SigningKey};
        use std::fs;

        let dir = std::env::temp_dir().join(format!("trial-approvals-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let list = dir.join("approved");
        let replacement = dir.join("next");
        let key = SigningKey::from_bytes(&[3; 32]);
        let approvals = Approvals {
            approver: &key.verifying_key(),
            list: &list,
        };
        let mut builds = Builds::default();
        builds
            .add(&["v2", "4096", &hex(&[2; 32]), "4096", &hex(&[2; 32])])
            .unwrap();
        for (sequence, path) in [(1, &list), (2, &replacement)] {
            let text = body(sequence, &builds);
            fs::write(
                path,
                with_signature(&text, &key.sign(&signed_message(&text)).to_bytes()),
            )
            .unwrap();
        }
        let (boot, order, record) = fixture();
        let mut store = copies(record);
        let attempt = |store: &mut MemStore, replace: bool| {
            checked(store, &boot, &build(1), &order, |_| {
                with_approvals(approvals, |approved| {
                    assert_eq!(approved.sequence, if replace { 1 } else { 2 });
                    assert_eq!(
                        approved
                            .builds
                            .by_fit(&order.build.fit_sha256)
                            .unwrap()
                            .identity,
                        order.build
                    );
                    if replace {
                        fs::rename(&replacement, &list)?;
                    }
                    Ok(())
                })
            })
        };
        let error = attempt(&mut store, true).unwrap_err();
        assert_eq!(error.to_string(), "trial approval changed");
        assert_eq!(attempt(&mut store, false).unwrap().seq(), order.seq);
        assert!(store.log.iter().all(|op| op.kind == OpKind::Read));
        fs::remove_file(list).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    fn build(n: u8) -> BuildIdentity {
        BuildIdentity {
            fit_sha256: [n; 32],
            system: SystemId {
                sha256: [n; 32],
                bytes: 4096,
            },
        }
    }

    fn fixture() -> (BootInfo, Order, Record) {
        let boot = BootInfo {
            slot: Slot::A,
            record_seq: 4,
            trial: false,
            reason: BootReason::Normal,
            fail_count: 0,
        };
        let order = Order {
            device: [1; 32],
            from_boot: [2; 16],
            seq: 6,
            slot: Slot::B,
            build: build(2),
        };
        let record = Record {
            seq: 6,
            active: Slot::A,
            flags: 7,
            max_fail: 3,
            commit_time: 0,
            build_id: [[1; 8], [2; 8]],
        };
        (boot, order, record)
    }

    fn copies(rec: Record) -> MemStore {
        let raw = rec.encode().unwrap();
        MemStore::with_copies(raw.clone(), raw)
    }

    #[test]
    fn trial_can_follow_an_install_in_the_same_boot() {
        let (boot, order, record) = fixture();
        let mut store = copies(record);
        let mut measured = false;
        let request = checked(&mut store, &boot, &build(1), &order, |_| {
            measured = true;
            Ok(())
        })
        .unwrap();
        assert!(measured);
        assert_eq!(
            (request.slot(), request.seq(), request.build()),
            (order.slot, order.seq, &order.build)
        );
        assert!(store.log.iter().all(|op| op.kind == OpKind::Read));
    }

    #[test]
    fn both_copies_must_survive_measurement_byte_for_byte() {
        let (boot, order, record) = fixture();
        let changed = Record {
            max_fail: 4,
            ..record
        }
        .encode()
        .unwrap();
        for mask in 1..=3 {
            for padding in [false, true] {
                let mut store = copies(record);
                let result = checked(&mut store, &boot, &build(1), &order, |s| {
                    for (i, raw) in s.lebs.iter_mut().enumerate() {
                        if mask & (1 << i) != 0 {
                            if padding {
                                *raw.last_mut().unwrap() ^= 1;
                            } else {
                                raw.clone_from(&changed);
                            }
                        }
                    }
                    Ok(())
                });
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "trial record changed during measurement"
                );
                assert!(store.log.iter().all(|op| op.kind == OpKind::Read));
            }
        }
    }

    #[test]
    fn invalid_trial_is_refused_before_hashing() {
        let (boot, order, record) = fixture();
        let refuse = |mut store: MemStore, boot: BootInfo| {
            assert!(
                checked(
                    &mut store,
                    &boot,
                    &build(1),
                    &order,
                    |_| -> io::Result<()> { panic!("unexpected slot read") }
                )
                .is_err()
            );
            assert!(store.log.iter().all(|op| op.kind == OpKind::Read));
        };
        for rec in [
            Record { seq: 7, ..record },
            Record { flags: 5, ..record },
            Record {
                active: Slot::B,
                ..record
            },
            Record {
                build_id: [[3; 8], [2; 8]],
                ..record
            },
            Record {
                build_id: [[1; 8], [3; 8]],
                ..record
            },
        ] {
            refuse(copies(rec), boot);
        }
        let mut split = copies(record);
        split.lebs[1].fill(0xff);
        refuse(split, boot);
        refuse(
            copies(record),
            BootInfo {
                trial: true,
                reason: BootReason::Trial,
                ..boot
            },
        );
        refuse(
            copies(record),
            BootInfo {
                record_seq: 7,
                ..boot
            },
        );
    }
}
