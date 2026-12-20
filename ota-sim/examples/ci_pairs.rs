use std::fs;
use std::path::Path;

use bootctl::confirm::SigningKey;
use bootctl::identity::{BuildIdentity, SystemId, hex};
use otactl::approved::{Builds, Package};
use otactl::measure::{fit_path, system_path};
use otasim::device::Failure;
use otasim::lab::sign;
use sha2::{Digest, Sha256};

fn key() -> Result<SigningKey, Failure> {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|_| "no randomness")?;
    Ok(SigningKey::from_bytes(&seed))
}

fn main() -> Result<(), Failure> {
    let arg = std::env::args_os()
        .nth(1)
        .ok_or("expected a fresh directory")?;
    let out = Path::new(&arg);
    fs::create_dir(out)?;
    let pairs = out.join("pairs");
    let store = pairs.join("builds");
    fs::create_dir_all(&store)?;
    let mut list = String::from("opendot-ota-approved 1\n");
    let mut all = Builds::default();
    for (name, version, bytes, tag) in
        [("old", "1.0", 6_774_784, 1u8), ("new", "1.1", 7_266_304, 2)]
    {
        let fit = vec![tag; 11_295_818];
        let system = vec![tag + 2; bytes];
        let package = Package {
            fit_bytes: fit.len() as u32,
            identity: BuildIdentity {
                fit_sha256: Sha256::digest(&fit).into(),
                system: SystemId {
                    bytes: bytes as u32,
                    sha256: Sha256::digest(&system).into(),
                },
            },
        };
        fs::write(system_path(&store, &package), system)?;
        fs::write(fit_path(&store, &package), fit)?;
        list.push_str(&format!("build {name} {package}\n"));
        all.add(
            &format!("{version} {package}")
                .split(' ')
                .collect::<Vec<_>>(),
        )?;
    }
    fs::write(pairs.join("approved"), list)?;
    let approvals = out.join("approvals");
    fs::create_dir(&approvals)?;
    let approver = key()?;
    let foreign = key()?;
    fs::write(
        approvals.join("approver.pub"),
        hex(&approver.verifying_key().to_bytes()),
    )?;
    for (name, who, sequence, versions) in [
        ("first", &approver, 1, &["1.0"][..]),
        ("second", &approver, 2, &["1.0", "1.1"]),
        ("conflict", &approver, 2, &["1.1"]),
        ("dropped", &approver, 3, &["1.1"]),
        ("foreign", &foreign, 3, &["1.0", "1.1"]),
    ] {
        let dir = approvals.join(name);
        let files = dir.join("builds");
        fs::create_dir_all(&files)?;
        let mut builds = Builds::default();
        for version in versions {
            let p = all.version(version).unwrap().package;
            builds.add(&format!("{version} {p}").split(' ').collect::<Vec<_>>())?;
            for path in [system_path(&store, &p), fit_path(&store, &p)] {
                fs::hard_link(&path, files.join(path.file_name().unwrap()))?;
            }
        }
        fs::write(dir.join("approved"), sign(who, sequence, &builds))?;
    }
    let rejected = out.join("package/refused");
    fs::create_dir_all(&rejected)?;
    for name in ["foreign", "unsigned", "mispaired"] {
        fs::write(
            rejected.join(format!("{name}.itb")),
            format!("simulated {name} FIT"),
        )?;
    }
    Ok(())
}
