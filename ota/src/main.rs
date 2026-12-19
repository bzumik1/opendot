#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use bootctl::confirm::SigningKey;
use bootctl::control::Ledger;
use bootctl::identity::{hex, unhex};
use otactl::api;
use otactl::files;
use otactl::journal::Journal;
use otactl::registry::Registry;
use otactl::service::{Service, Settings};

const USAGE: &str = "usage: opendot-ota-controller init STATE_DIR
       opendot-ota-controller serve STATE_DIR SOCKET --simulation [--idle-ms N] [--step-ms N]
              [--link-timeout-ms N] [--prepare-limit-ms N]";

fn init(state: &Path) -> Result<(), Box<dyn Error>> {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|_| "no randomness")?;
    files::create(
        &state.join("controller.key"),
        format!("{}\n", hex(&seed)).as_bytes(),
    )?;
    Ledger::create(&state.join("ledger"))?;
    Journal::create(&state.join("journal"))?;
    println!(
        "{}",
        hex(&SigningKey::from_bytes(&seed).verifying_key().to_bytes())
    );
    Ok(())
}

fn read_key(path: &Path) -> Result<SigningKey, Box<dyn Error>> {
    if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
        return Err("controller.key is readable by others".into());
    }
    let text = fs::read_to_string(path)?;
    let seed = unhex(text.trim_end()).ok_or("controller.key is damaged")?;
    Ok(SigningKey::from_bytes(&seed))
}

fn serve(state: &Path, socket: &Path, options: &[String]) -> Result<(), Box<dyn Error>> {
    let mut settings = Settings::default();
    let mut simulation = false;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        if option == "--simulation" {
            simulation = true;
            continue;
        }
        let field = match option.as_str() {
            "--idle-ms" => &mut settings.idle,
            "--step-ms" => &mut settings.step,
            "--link-timeout-ms" => &mut settings.link_timeout,
            "--prepare-limit-ms" => &mut settings.prepare_limit,
            _ => return Err(USAGE.into()),
        };
        let value: u64 = rest.next().ok_or(USAGE)?.parse()?;
        if value == 0 {
            return Err(USAGE.into());
        }
        *field = Duration::from_millis(value);
    }
    if !simulation {
        return Err("no transport to a real device exists; only --simulation can be served".into());
    }
    let registry = Registry::load(&state.join("registry"))?;
    let key = read_key(&state.join("controller.key"))?;
    let service = Arc::new(Service::open(state, registry, key, settings)?);
    api::serve(&service, api::bind(socket)?);
    let workers = service.start();
    eprintln!("opendot-ota-controller: ready, simulated devices only");
    let why = service.wait_for_stop();
    for worker in workers {
        worker.join().map_err(|_| "a worker panicked")?;
    }
    Err(why.unwrap_or_else(|| "stopped".to_owned()).into())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let fields: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match fields[..] {
        ["init", state] => init(Path::new(state)),
        ["serve", state, socket, ..] => {
            serve(&PathBuf::from(state), &PathBuf::from(socket), &args[3..])
        }
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("opendot-ota-controller: {e}");
            ExitCode::FAILURE
        }
    }
}
