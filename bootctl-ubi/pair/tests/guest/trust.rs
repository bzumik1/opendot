use std::path::{Path, PathBuf};

use bootctl::confirm::{SigningKey, VerifyingKey};
use ed25519_dalek::Signer;
use otactl::approved::{Builds, Package, body, signed_message, with_signature};

use crate::common::controller_key;
use crate::device::{Bench, Trust};

pub const SUPERVISOR: &str = "/supervisor";
pub const BOARDS: &str = "/dev/shm/boards";

pub fn approver_key() -> SigningKey {
    SigningKey::from_bytes(&[0xa7; 32])
}

pub fn builds(packages: &[Package]) -> Builds {
    let mut builds = Builds::default();
    for p in packages {
        if builds.holds(p) {
            continue;
        }
        let version = format!("v{}", builds.iter().count());
        let line = format!("{version} {p}");
        builds.add(&line.split(' ').collect::<Vec<_>>()).unwrap();
    }
    builds
}

pub fn signed(packages: &[Package]) -> Vec<u8> {
    signed_at(1, packages)
}

pub fn signed_at(sequence: u64, packages: &[Package]) -> Vec<u8> {
    sign(sequence, &builds(packages))
}

fn sign(sequence: u64, builds: &Builds) -> Vec<u8> {
    let body = body(sequence, builds);
    let signature = approver_key().sign(&signed_message(&body)).to_bytes();
    with_signature(&body, &signature)
}

pub fn signed_versions<const N: usize>(versions: [&str; N], packages: &[Package; N]) -> Vec<u8> {
    let mut builds = Builds::default();
    for (version, p) in versions.iter().zip(packages) {
        let line = format!("{version} {p}");
        builds.add(&line.split(' ').collect::<Vec<_>>()).unwrap();
    }
    sign(1, &builds)
}

pub fn bench() -> Bench {
    std::fs::create_dir_all(BOARDS).unwrap();
    Bench {
        supervisor: PathBuf::from(SUPERVISOR),
        boards: PathBuf::from(BOARDS),
    }
}

pub fn keys() -> (VerifyingKey, VerifyingKey) {
    (
        controller_key().verifying_key(),
        approver_key().verifying_key(),
    )
}

pub fn trust<'a>(keys: &'a (VerifyingKey, VerifyingKey), list: &'a [u8]) -> Trust<'a> {
    Trust {
        controller: &keys.0,
        approver: &keys.1,
        approved: list,
    }
}

pub fn listed(path: &Path) -> Builds {
    let text = std::fs::read_to_string(path).unwrap();
    let mut builds = Builds::default();
    for line in text.lines().filter(|l| l.starts_with("build ")) {
        let fields: Vec<&str> = line.split(' ').collect();
        builds.add(&fields[1..]).unwrap();
    }
    builds
}
