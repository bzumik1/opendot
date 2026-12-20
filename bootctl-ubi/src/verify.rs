use std::io::{self, Read};

use bootctl::approved::Package;
use bootctl::{BuildIdentity, Slot};
use sha2::{Digest, Sha256};

use crate::maintenance::Approvals;
use crate::target::SlotVolume;
use crate::{UbiStore, current_target};

pub(crate) fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn digest(reader: impl Read, len: u32) -> io::Result<[u8; 32]> {
    let mut sha = Sha256::new();
    let mut input = reader.take(u64::from(len));
    let mut buf = vec![0; 65536];
    while input.limit() != 0 {
        let n = input.read(&mut buf)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        sha.update(&buf[..n]);
    }
    Ok(sha.finalize().into())
}

fn verify(fit: impl Read, system: impl Read, package: &Package) -> io::Result<BuildIdentity> {
    let build = &package.identity;
    let fit_sha256 = digest(fit, package.fit_bytes)?;
    if fit_sha256 != build.fit_sha256 {
        return Err(invalid("FIT digest mismatch"));
    }
    let sha256 = digest(system, build.system.bytes)?;
    if sha256 != build.system.sha256 {
        return Err(invalid("system digest mismatch"));
    }
    Ok(BuildIdentity {
        fit_sha256,
        system: bootctl::SystemId {
            bytes: build.system.bytes,
            sha256,
        },
    })
}

pub(crate) struct SlotFiles {
    fit: SlotVolume,
    system: SlotVolume,
    files: [std::fs::File; 2],
}

fn check(store: &UbiStore, fit: SlotVolume, system: SlotVolume) -> io::Result<()> {
    if store.failed
        || store.volume.is_none()
        || current_target().map_err(io::Error::other)? != store.target
    {
        return Err(invalid("slot storage unavailable or changed"));
    }
    fit.check()?;
    system.check()
}

impl SlotFiles {
    pub(crate) fn check(&self, store: &UbiStore) -> io::Result<()> {
        check(store, self.fit, self.system)
    }

    pub(crate) fn verify(&self, package: &Package) -> io::Result<BuildIdentity> {
        verify(&self.files[0], &self.files[1], package)
    }
}

impl UbiStore {
    pub(crate) fn open_slot(&self, slot: Slot) -> io::Result<SlotFiles> {
        let fit = SlotVolume::boot(slot, self.target.major);
        let system = SlotVolume::system(slot, self.target.major);
        check(self, fit, system)?;
        let files = SlotFiles {
            fit,
            system,
            files: [fit.open()?, system.open()?],
        };
        files.check(self)?;
        Ok(files)
    }

    pub fn verify_slot(
        &self,
        slot: Slot,
        package: &Package,
        approvals: Approvals<'_>,
    ) -> io::Result<()> {
        let (bytes, approved) = approvals.authorize()?;
        if !approved.builds.holds(package) {
            return Err(invalid("unapproved slot package"));
        }
        let files = self.open_slot(slot)?;
        files.verify(package)?;
        files.check(self)?;
        if approvals.read_list()? != bytes {
            return Err(invalid("slot approval changed"));
        }
        Ok(())
    }
}

#[cfg(feature = "cannoli-read-only")]
fn approved_slot(
    approvals: Approvals<'_>,
    sequence: u64,
    version: &str,
    measure: impl FnOnce(&Package) -> io::Result<()>,
) -> io::Result<Package> {
    let (bytes, approved) = approvals.authorize()?;
    if approved.sequence != sequence {
        return Err(invalid("unexpected approval sequence"));
    }
    let package = approved
        .builds
        .version(version)
        .ok_or_else(|| invalid("version absent from approval"))?
        .package;
    measure(&package)?;
    if approvals.read_list()? != bytes {
        return Err(invalid("slot approval changed"));
    }
    Ok(package)
}

#[cfg(feature = "cannoli-read-only")]
impl crate::CannoliObserver {
    pub fn verify_slot(
        &self,
        slot: Slot,
        approvals: Approvals<'_>,
        sequence: u64,
        version: &str,
    ) -> io::Result<Package> {
        let package = approved_slot(approvals, sequence, version, |package| {
            self.measure_slot(slot, package)
        })?;
        self.check_slot_target(slot)?;
        Ok(package)
    }

    pub fn verify_request(&self, request: &bootctl::slot_check::SlotCheck) -> io::Result<()> {
        self.measure_slot(request.slot(), request.package())
    }

    fn check_slot_target(&self, slot: Slot) -> io::Result<()> {
        if !self.0.read_only || Self::target().map_err(io::Error::other)? != self.0 {
            return Err(invalid("read-only target changed"));
        }
        SlotVolume::boot(slot, self.0.major).check()?;
        SlotVolume::system(slot, self.0.major).check()
    }

    fn measure_slot(&self, slot: Slot, package: &Package) -> io::Result<()> {
        self.check_slot_target(slot)?;
        let fit = SlotVolume::boot(slot, self.0.major).open()?;
        let system = SlotVolume::system(slot, self.0.major).open()?;
        self.check_slot_target(slot)?;
        verify(&fit, &system, package)?;
        self.check_slot_target(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::identity::{BuildIdentity, SystemId};

    #[cfg(feature = "cannoli-read-only")]
    #[test]
    fn only_the_pinned_release_is_read_and_the_list_must_stay_unchanged() {
        use bootctl::approved::{Builds, body, signed_message, with_signature};
        use bootctl::identity::hex;
        use ed25519_dalek::{Signer, SigningKey};
        use std::fs;

        let dir = std::env::temp_dir().join(format!("slot-check-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let list = dir.join("approved");
        let replacement = dir.join("replacement");
        let key = SigningKey::from_bytes(&[6; 32]);
        let approvals = Approvals {
            approver: &key.verifying_key(),
            list: &list,
        };
        let mut builds = Builds::default();
        for (v, byte) in [("first", 1), ("second", 2)] {
            builds
                .add(&[v, "4096", &hex(&[byte; 32]), "8192", &hex(&[byte; 32])])
                .unwrap();
        }
        let sign = |builds: &Builds| {
            let text = body(7, builds);
            with_signature(&text, &key.sign(&signed_message(&text)).to_bytes())
        };
        fs::write(&list, sign(&builds)).unwrap();
        let pinned = builds.version("second").unwrap().package;
        for (seq, version) in [(0, "second"), (6, "second"), (8, "second"), (7, "missing")] {
            assert!(approved_slot(approvals, seq, version, |_| panic!("unexpected read")).is_err());
        }
        let wrong = Approvals {
            approver: &SigningKey::from_bytes(&[8; 32]).verifying_key(),
            list: &list,
        };
        assert!(approved_slot(wrong, 7, "second", |_| panic!("wrong approver")).is_err());
        assert_eq!(
            approved_slot(approvals, 7, "second", |_| Ok(())).unwrap(),
            pinned
        );
        builds
            .add(&["third", "4096", &hex(&[3; 32]), "8192", &hex(&[3; 32])])
            .unwrap();
        fs::write(&replacement, sign(&builds)).unwrap();
        let error = approved_slot(approvals, 7, "second", |package| {
            assert_eq!(package, &pinned);
            fs::rename(&replacement, &list)
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "slot approval changed");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn exact_signed_lengths_exclude_padding_but_require_every_payload_byte() {
        let mut fit = vec![3; 65538];
        let mut system = vec![7; 131074];
        let package = Package {
            fit_bytes: 65537,
            identity: BuildIdentity {
                fit_sha256: Sha256::digest(&fit[..65537]).into(),
                system: SystemId {
                    bytes: 131073,
                    sha256: Sha256::digest(&system[..131073]).into(),
                },
            },
        };
        fit[65537] = 0xff;
        system[131073] = 0xff;
        verify(&fit[..], &system[..], &package).unwrap();
        for (f, s) in [(&fit[..65536], &system[..]), (&fit[..], &system[..131072])] {
            assert_eq!(
                verify(f, s, &package).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
        for index in [0, 65536] {
            fit[index] ^= 1;
            assert_eq!(
                verify(&fit[..], &system[..], &package).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            fit[index] ^= 1;
        }
        for index in [0, 131072] {
            system[index] ^= 1;
            assert_eq!(
                verify(&fit[..], &system[..], &package).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            system[index] ^= 1;
        }
    }
}
