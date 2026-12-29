#[cfg(feature = "install")]
mod input;
#[cfg(any(not(feature = "volume-update-writer"), feature = "cannoli-install"))]
#[cfg_attr(feature = "volume-update-writer", allow(dead_code))]
pub(crate) mod leb;
#[cfg(feature = "install")]
pub use input::install_stdin;

use std::io::{self, Read, Write};

use bootctl::identity::BootId;
pub use bootctl::install::Install;
use bootctl::{BootInfo, ImageEvidence, Record, RunningSystem, Snapshot, TxnError, txn};
#[cfg(feature = "volume-update-writer")]
use sha2::{Digest, Sha256};

use crate::maintenance::Approvals;
#[cfg(feature = "volume-update-writer")]
use crate::sys;
use crate::target::SlotVolume;
use crate::verify::invalid;
use crate::{UbiStore, current_target, require_platform};

fn require_own_boot(boot: &BootInfo, boot_id: &BootId, request: &Install) -> io::Result<()> {
    if *boot_id != request.boot_id || request.slot == boot.slot {
        return Err(invalid("wrong install boot or slot"));
    }
    if boot.record_seq == 0 {
        return Err(invalid("the boot has no record sequence"));
    }
    Ok(())
}

fn refused(error: TxnError) -> io::Error {
    io::Error::other(format!("install refused: {error:?}"))
}

#[cfg(feature = "volume-update-writer")]
pub const SLOT_WRITER: &str = "volume-update";
#[cfg(not(feature = "volume-update-writer"))]
pub const SLOT_WRITER: &str = "leb-change";

#[cfg(feature = "volume-update-writer")]
fn transfer(
    source: &mut impl Read,
    mut output: impl Write,
    bytes: u32,
    expected: &[u8; 32],
    last: bool,
    before_finish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut buffer = vec![0; 65536];
    let mut hash = Sha256::new();
    let mut left = bytes as usize;
    if left == 0 {
        return Err(invalid("empty install payload"));
    }
    loop {
        let n = left.min(buffer.len());
        source.read_exact(&mut buffer[..n])?;
        hash.update(&buffer[..n]);
        left -= n;
        if left == 0 {
            if <[u8; 32]>::from(hash.finalize()) != *expected {
                return Err(invalid("install stream digest mismatch"));
            }
            if last && source.read(&mut [0])? != 0 {
                return Err(invalid("trailing install data"));
            }
            before_finish()?;
            output.write_all(&buffer[..n])?;
            return Ok(());
        }
        output.write_all(&buffer[..n])?;
    }
}

impl UbiStore {
    pub fn install(
        &mut self,
        running: &RunningSystem,
        request: &Install,
        approvals: Approvals<'_>,
        input: impl Read,
    ) -> io::Result<Record> {
        self.install_after(running, request, approvals, input, |_| Ok(Vec::new()))
    }

    pub fn receive_install(
        &mut self,
        running: &RunningSystem,
        approvals: Approvals<'_>,
        mut input: impl std::io::BufRead,
        mut output: impl Write,
    ) -> io::Result<Record> {
        let request = Install::read(&mut input)?;
        let record = self.install_after(running, &request, approvals, input, |stream| {
            output.write_all(bootctl::install::READY)?;
            output.flush()?;
            let mut first = vec![0; 4096];
            stream.read_exact(&mut first)?;
            Ok(first)
        })?;
        output.write_all(request.receipt(record.seq).as_bytes())?;
        output.flush()?;
        Ok(record)
    }

    fn install_after<R: Read>(
        &mut self,
        running: &RunningSystem,
        request: &Install,
        approvals: Approvals<'_>,
        mut input: R,
        start: impl FnOnce(&mut R) -> io::Result<Vec<u8>>,
    ) -> io::Result<Record> {
        require_platform().map_err(io::Error::other)?;
        let boot = running.boot();
        let slot = request.slot;
        require_own_boot(boot, running.boot_id(), request)?;
        #[cfg(feature = "cannoli-install")]
        {
            if !crate::guard::install_boot(boot.trial, boot.reason) {
                return Err(invalid("installs are refused in this boot"));
            }
            crate::guard::require_installer(slot)?;
        }
        let before = Snapshot::load(self);
        let record = before
            .newest()
            .ok_or_else(|| invalid("no install record"))?;
        if !before.consistent() || record.seq != request.seq || record.active != boot.slot {
            return Err(invalid("install record mismatch"));
        }
        let (list, approved) = approvals.authorize()?;
        let package = &request.package;
        if approved.sequence != request.approval_sequence || !approved.builds.holds(package) {
            return Err(invalid("unapproved install"));
        }
        let active = approved
            .builds
            .by_fit(&running.build().fit_sha256)
            .filter(|p| p.identity == *running.build())
            .ok_or_else(|| invalid("unapproved running pair"))?;
        let held = self.open_slot(boot.slot)?;
        let measured_active = held.verify(active)?;
        let fit = SlotVolume::boot(slot, self.target.major);
        let system = SlotVolume::system(slot, self.target.major);
        let retry = cfg!(feature = "volume-update-writer") && !record.is_bootable(slot);
        let fit_file = fit.open_for_update(retry)?;
        let system_file = system.open_for_update(retry)?;
        let stable = |store: &Self| {
            if store.failed
                || store.target.read_only
                || current_target().map_err(io::Error::other)? != store.target
            {
                return Err(invalid("install target changed"));
            }
            held.check(store)?;
            #[cfg(feature = "cannoli-install")]
            crate::guard::require_installer(slot)?;
            if approvals.read_list()? != list {
                return Err(invalid("install approval changed"));
            }
            Ok(())
        };
        let preflight = |store: &mut Self| {
            stable(store)?;
            if Snapshot::load(store) != before {
                return Err(invalid("install record changed during preflight"));
            }
            Ok(())
        };
        preflight(self)?;
        let prefix = start(&mut input)?;
        let mut input = prefix.as_slice().chain(input);
        preflight(self)?;
        #[cfg(feature = "cannoli-install")]
        {
            crate::data::stop_before_update();
            preflight(self)?;
        }
        let lease =
            txn::begin_verified_update(self, running, slot, &measured_active).map_err(refused)?;
        let check = |store: &mut Self| {
            stable(store)?;
            lease.recheck(store, boot).map_err(refused)?;
            Ok(())
        };
        let build = package.identity;
        check(self)?;
        #[cfg(feature = "volume-update-writer")]
        {
            sys::start_volume_update(&fit_file, 0)?;
            fit_file.sync_all()?;
            fit.check()?;

            check(self)?;
            sys::start_volume_update(&system_file, build.system.bytes)?;
            transfer(
                &mut input,
                &system_file,
                build.system.bytes,
                &build.system.sha256,
                false,
                || check(self),
            )?;
            system_file.sync_all()?;
            system.check()?;

            check(self)?;
            sys::start_volume_update(&fit_file, package.fit_bytes)?;
            transfer(
                &mut input,
                &fit_file,
                package.fit_bytes,
                &build.fit_sha256,
                true,
                || check(self),
            )?;
        }
        #[cfg(not(feature = "volume-update-writer"))]
        {
            let mut fit_lebs = leb::Volume {
                file: &fit_file,
                lebs: fit.lebs(),
            };
            let mut system_lebs = leb::Volume {
                file: &system_file,
                lebs: system.lebs(),
            };
            leb::wipe(&mut fit_lebs)?;
            fit_file.sync_all()?;
            fit.check()?;

            check(self)?;
            leb::wipe(&mut system_lebs)?;
            system.check()?;
            leb::fill(
                &mut input,
                &mut system_lebs,
                build.system.bytes,
                &build.system.sha256,
                leb::Withheld::Last,
                false,
                || check(self),
            )?;
            system_file.sync_all()?;
            system.check()?;

            fit.check()?;
            check(self)?;
            leb::fill(
                &mut input,
                &mut fit_lebs,
                package.fit_bytes,
                &build.fit_sha256,
                leb::Withheld::First,
                true,
                || check(self),
            )?;
            system.check()?;
        }
        fit_file.sync_all()?;
        check(self)?;
        let installed = self.open_slot(slot)?;
        let readback = installed.verify(package)?;
        let bound = approved
            .builds
            .by_fit(&readback.fit_sha256)
            .ok_or_else(|| invalid("unapproved installed FIT"))?;
        installed.check(self)?;
        check(self)?;
        let evidence = ImageEvidence {
            manifest: build,
            readback,
            fit_system: bound.identity.system,
        };
        txn::mark_installed(self, boot, lease, &evidence).map_err(refused)
    }
}

#[cfg(test)]
mod boot_tests {
    use super::*;
    use bootctl::approved::Package;
    use bootctl::{BootReason, BuildIdentity, Slot, SystemId};

    #[test]
    fn an_install_needs_this_boot_the_other_slot_and_a_record_sequence() {
        let boot = BootInfo {
            slot: Slot::A,
            reason: BootReason::TrialFailed,
            trial: false,
            fail_count: 0,
            record_seq: 4,
        };
        let id = [7; 16];
        let request = |boot_id, slot| Install {
            boot_id,
            slot,
            seq: 4,
            approval_sequence: 1,
            package: Package {
                identity: BuildIdentity {
                    fit_sha256: [1; 32],
                    system: SystemId {
                        bytes: 4096,
                        sha256: [1; 32],
                    },
                },
                fit_bytes: 4096,
            },
        };
        let offered = request(id, Slot::B);
        assert!(require_own_boot(&boot, &id, &offered).is_ok());
        for (boot, request, reason) in [
            (
                boot,
                request([8; 16], Slot::B),
                "wrong install boot or slot",
            ),
            (boot, request(id, Slot::A), "wrong install boot or slot"),
            (
                BootInfo {
                    record_seq: 0,
                    ..boot
                },
                offered,
                "the boot has no record sequence",
            ),
        ] {
            let error = require_own_boot(&boot, &id, &request).unwrap_err();
            assert_eq!(error.to_string(), reason);
        }
    }
}

#[cfg(all(test, feature = "volume-update-writer"))]
mod tests {
    use super::*;

    #[test]
    fn exact_boundaries_and_short_reads() {
        for size in [1, 65536, 65537, 131072] {
            let payload = vec![42; size];
            let hash = Sha256::digest(&payload).into();
            let (prefix, rest) = payload.split_at(size.min(17));
            let mut input = prefix.chain(rest).chain(&b"fit"[..]);
            let mut output = Vec::new();
            transfer(
                &mut input,
                &mut output,
                size as u32,
                &hash,
                false,
                || Ok(()),
            )
            .unwrap();
            assert_eq!(output, payload);
            output.clear();
            transfer(
                &mut input,
                &mut output,
                3,
                &Sha256::digest(b"fit").into(),
                true,
                || Ok(()),
            )
            .unwrap();
            assert_eq!(output, b"fit");
        }
    }

    #[test]
    fn failed_transfer_withholds_last_chunk() {
        let bytes = 65539;
        let payload = vec![17; bytes];
        let hash = Sha256::digest(&payload).into();
        for last in [true, false] {
            for fault in 0..if last { 4 } else { 3 } {
                let mut data = payload.clone();
                match fault {
                    0 => data.truncate(bytes - 1),
                    1 => data[bytes - 1] ^= 1,
                    2 => (),
                    _ => data.push(0),
                }
                let mut output = Vec::new();
                let mut reached = false;
                let result = transfer(
                    &mut data.as_slice(),
                    &mut output,
                    bytes as u32,
                    &hash,
                    last,
                    || {
                        reached = true;
                        Err(io::Error::other("approval changed"))
                    },
                );
                assert!(result.is_err());
                assert_eq!(reached, fault == 2);
                assert_eq!(output, &payload[..65536]);
            }
        }
    }
}
