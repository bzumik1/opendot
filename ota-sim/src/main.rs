#![forbid(unsafe_code)]

use std::env;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use bootctl::confirm::VerifyingKey;
use bootctl::identity::unhex;
use otasim::device::{Behaviour, Device, Failure};
use otasim::{lab, server};

const USAGE: &str = "usage: opendot-ota-sim create DIR CONTROLLER_KEY OFFER DEVICE,... VERSION:good|unhealthy|crashing ...
       opendot-ota-sim run DIR DEVICE TRIAL_LIMIT_MS";

fn create(
    dir: &str,
    key: &str,
    offer: &str,
    devices: &str,
    builds: &[&str],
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
    print!(
        "{}",
        lab::create(Path::new(dir), &key, &devices, &builds, offer)?
    );
    Ok(())
}

fn run(dir: &str, name: &str, limit: &str) -> Result<(), Failure> {
    let dir = Path::new(dir);
    let home = dir.join(name);
    let limit = Duration::from_millis(limit.parse()?);
    server::run(Device::power_on(&home, &dir.join("images"), limit)?, &home)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let fields: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match &fields[..] {
        ["create", dir, key, offer, devices, builds @ ..] => {
            create(dir, key, offer, devices, builds)
        }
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
