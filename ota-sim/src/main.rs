#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bootctl::confirm::{SigningKey, VerifyingKey};
use bootctl::identity::unhex;
use otactl::approved::carried;
use otactl::files;
use otasim::device::{Behaviour, Bench, Device, Failure, Trust};
use otasim::{lab, server};

const USAGE: &str = "usage: opendot-ota-sim create DIR CONTROLLER_KEY OFFER DEVICE,... VERSION:good|unhealthy|crashing ...
       opendot-ota-sim create-approved APPROVED APPROVER_KEY BUILDS_DIR DIR CONTROLLER_KEY OFFER DEVICE,... VERSION:good|unhealthy|crashing ...
       opendot-ota-sim run DIR DEVICE SUPERVISOR BOARDS_ROOT";

struct Given<'a> {
    approved: &'a str,
    approver: &'a str,
    source: &'a str,
}

fn public_key(text: &str) -> Result<VerifyingKey, Failure> {
    Ok(VerifyingKey::from_bytes(&unhex(text).ok_or(USAGE)?).map_err(|_| USAGE)?)
}

fn create(
    dir: &str,
    key: &str,
    offer: &str,
    devices: &str,
    builds: &[&str],
    given: Option<&Given>,
) -> Result<(), Failure> {
    let controller = public_key(key)?;
    let builds: Vec<(&str, Behaviour)> = builds
        .iter()
        .map(|b| {
            let (version, behaviour) = b.split_once(':')?;
            Some((version, Behaviour::from_name(behaviour)?))
        })
        .collect::<Option<_>>()
        .ok_or(USAGE)?;
    let devices: Vec<&str> = devices.split(',').collect();
    let dir = Path::new(dir);
    let (approver, approved, source) = match given {
        Some(g) => {
            let list = carried(Path::new(g.approved))?.ok_or("no approved builds")?;
            (public_key(g.approver)?, list, PathBuf::from(g.source))
        }
        None => {
            let versions: Vec<&str> = builds.iter().map(|(v, _)| *v).collect();
            let mut seed = [0; 32];
            getrandom::fill(&mut seed).map_err(|_| "no randomness")?;
            let approver = SigningKey::from_bytes(&seed);
            let list = lab::sign(&approver, 1, &lab::make(dir, &versions)?);
            files::create(&dir.join("approved"), &list)?;
            (approver.verifying_key(), list, dir.join("builds"))
        }
    };
    let trust = Trust {
        controller: &controller,
        approver: &approver,
        approved: &approved,
    };
    print!(
        "{}",
        lab::create(dir, &trust, &devices, &builds, offer, &source)?
    );
    Ok(())
}

fn run(dir: &str, name: &str, supervisor: &str, boards: &str) -> Result<(), Failure> {
    let dir = Path::new(dir);
    let home = dir.join(name);
    let bench = Bench {
        supervisor: fs::canonicalize(supervisor)?,
        boards: fs::canonicalize(boards)?,
    };
    server::run(Device::power_on(&home, bench)?, &home)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let fields: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match &fields[..] {
        ["create", dir, key, offer, devices, builds @ ..] => {
            create(dir, key, offer, devices, builds, None)
        }
        [
            "create-approved",
            approved,
            approver,
            source,
            dir,
            key,
            offer,
            devices,
            builds @ ..,
        ] => create(
            dir,
            key,
            offer,
            devices,
            builds,
            Some(&Given {
                approved,
                approver,
                source,
            }),
        ),
        ["run", dir, name, supervisor, boards] => run(dir, name, supervisor, boards),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("opendot-ota-sim: {e}");
            ExitCode::FAILURE
        }
    }
}
