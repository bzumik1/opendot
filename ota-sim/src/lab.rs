use std::fs;
use std::path::Path;

use bootctl::confirm::SigningKey;
use bootctl::identity::{BuildIdentity, SystemId, hex};
use ed25519_dalek::Signer;
use otactl::approved::{Approved, Builds, Package, body, signed_message, with_signature};
use otactl::measure::{fit_path, system_path};
use otactl::registry::HEADER;
use sha2::{Digest, Sha256};

use crate::device::{Behaviour, Device, Failure, Trust};
use crate::server;

pub const SYSTEM_BYTES: usize = 8192;
pub const FIT_BYTES: usize = 5000;

fn filler(text: &str, bytes: usize) -> Vec<u8> {
    text.bytes().cycle().take(bytes).collect()
}

pub fn make(dir: &Path, versions: &[&str]) -> Result<Builds, Failure> {
    let store = dir.join("builds");
    fs::create_dir(&store)?;
    let mut builds = Builds::default();
    for version in versions {
        let system = filler(&format!("simulated system {version}\n"), SYSTEM_BYTES);
        let fit = filler(&format!("simulated fit {version}\n"), FIT_BYTES);
        let package = Package {
            fit_bytes: FIT_BYTES as u32,
            identity: BuildIdentity {
                fit_sha256: Sha256::digest(&fit).into(),
                system: SystemId {
                    bytes: SYSTEM_BYTES as u32,
                    sha256: Sha256::digest(&system).into(),
                },
            },
        };
        fs::write(system_path(&store, &package), &system)?;
        fs::write(fit_path(&store, &package), &fit)?;
        let line = format!("{version} {package}");
        builds.add(&line.split(' ').collect::<Vec<_>>())?;
    }
    Ok(builds)
}

pub fn sign(approver: &SigningKey, sequence: u64, builds: &Builds) -> Vec<u8> {
    let body = body(sequence, builds);
    let signature = approver.sign(&signed_message(&body)).to_bytes();
    with_signature(&body, &signature)
}

pub fn create(
    dir: &Path,
    trust: &Trust,
    devices: &[&str],
    builds: &[(&str, Behaviour)],
    offer: &str,
    source: &Path,
) -> Result<String, Failure> {
    let approved = Approved::open(trust.approver, trust.approved)?;
    let mut lines = String::new();
    let mut behaviours = String::new();
    let mut versions = Vec::new();
    let mut first = None;
    for (version, behaviour) in builds {
        let build = approved
            .builds
            .version(version)
            .ok_or("a version is not approved")?;
        first.get_or_insert(build.package);
        lines.push_str(&format!("{build}\n"));
        behaviours.push_str(&format!(
            "{} {}\n",
            hex(&build.package.identity.fit_sha256),
            behaviour.name()
        ));
        versions.push(*version);
    }
    let first = first.ok_or("no build")?;
    let mut registry = format!("{HEADER}\n{lines}");
    for name in devices {
        let home = dir.join(name);
        let key = Device::create(&home, trust, &behaviours, source, &first)?;
        registry.push_str(&format!(
            "device {name} {} simulation:{} {offer} {}\n",
            hex(&key.to_bytes()),
            server::socket(&fs::canonicalize(&home)?).display(),
            versions.join(",")
        ));
    }
    Ok(registry)
}
