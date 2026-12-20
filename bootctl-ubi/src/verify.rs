use std::io::{self, Read};

use bootctl::Slot;
use bootctl::approved::Package;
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

fn verify(fit: impl Read, system: impl Read, package: &Package) -> io::Result<()> {
    let build = &package.identity;
    if digest(fit, package.fit_bytes)? != build.fit_sha256 {
        return Err(invalid("FIT digest mismatch"));
    }
    if digest(system, build.system.bytes)? != build.system.sha256 {
        return Err(invalid("system digest mismatch"));
    }
    Ok(())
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

    pub(crate) fn verify(&self, package: &Package) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::identity::{BuildIdentity, SystemId};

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
