use std::fs;
use std::path::Path;

use bootctl::confirm::VerifyingKey;
use bootctl::identity::{BuildIdentity, SystemId, hex};
use otactl::approved::{self, Approved, Package};
use otactl::measure::{fit_path, system_path};
use otactl::registry::HEADER;
use sha2::{Digest, Sha256};

use crate::device::{Behaviour, Device, Failure};
use crate::server;

pub const SYSTEM_BYTES: usize = 8192;
pub const FIT_BYTES: usize = 5000;

fn filler(text: &str, bytes: usize) -> Vec<u8> {
    text.bytes().cycle().take(bytes).collect()
}

pub fn make(dir: &Path, versions: &[&str]) -> Result<Approved, Failure> {
    let builds = dir.join("builds");
    fs::create_dir(&builds)?;
    let mut text = format!("{}\n", approved::HEADER);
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
        fs::write(system_path(&builds, &package), &system)?;
        fs::write(fit_path(&builds, &package), &fit)?;
        text.push_str(&format!("build {version} {package}\n"));
    }
    Ok(Approved::parse(&text)?)
}

pub fn create(
    dir: &Path,
    controller: &VerifyingKey,
    devices: &[&str],
    builds: &[(&str, Behaviour)],
    offer: &str,
    approved: &Approved,
    source: &Path,
) -> Result<String, Failure> {
    let mut lines = String::new();
    let mut behaviours = String::new();
    let mut versions = Vec::new();
    let mut first = None;
    for (version, behaviour) in builds {
        let build = approved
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
    let manifest = format!("{}\n{lines}", approved::HEADER);
    let mut registry = format!("{HEADER}\n{lines}");
    for name in devices {
        let home = dir.join(name);
        let key = Device::create(&home, controller, &manifest, &behaviours, source, &first)?;
        registry.push_str(&format!(
            "device {name} {} simulation:{} {offer} {}\n",
            hex(&key.to_bytes()),
            server::socket(&fs::canonicalize(&home)?).display(),
            versions.join(",")
        ));
    }
    Ok(registry)
}
