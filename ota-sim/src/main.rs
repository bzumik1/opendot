#![forbid(unsafe_code)]

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use bootctl::confirm::VerifyingKey;
use bootctl::identity::unhex;
use otactl::approved::Approved;
use otasim::device::{Behaviour, Device, Failure};
use otasim::{lab, server};

const USAGE: &str = "usage: opendot-ota-sim create DIR CONTROLLER_KEY OFFER DEVICE,... VERSION:good|unhealthy|crashing ...
       opendot-ota-sim create-approved APPROVED BUILDS_DIR DIR CONTROLLER_KEY OFFER DEVICE,... VERSION:good|unhealthy|crashing ...
       opendot-ota-sim run DIR DEVICE TRIAL_LIMIT_MS";

fn create(
    dir: &str,
    key: &str,
    offer: &str,
    devices: &str,
    builds: &[&str],
    given: Option<(&str, &str)>,
) -> Result<(), Failure> {
    let key = VerifyingKey::from_bytes(&unhex(key).ok_or(USAGE)?).map_err(|_| USAGE)?;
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
    let (approved, source) = match given {
        Some((approved, source)) => (Approved::load(Path::new(approved))?, PathBuf::from(source)),
        None => {
            let versions: Vec<&str> = builds.iter().map(|(v, _)| *v).collect();
            (lab::make(dir, &versions)?, dir.join("builds"))
        }
    };
    print!(
        "{}",
        lab::create(dir, &key, &devices, &builds, offer, &approved, &source)?
    );
    Ok(())
}

fn run(dir: &str, name: &str, limit: &str) -> Result<(), Failure> {
    let dir = Path::new(dir);
    let home = dir.join(name);
    let limit = Duration::from_millis(limit.parse()?);
    server::run(Device::power_on(&home, limit)?, &home)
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
            source,
            dir,
            key,
            offer,
            devices,
            builds @ ..,
        ] => create(dir, key, offer, devices, builds, Some((approved, source))),
        ["run", dir, name, limit] => run(dir, name, limit),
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
