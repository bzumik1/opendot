#![forbid(unsafe_code)]

use bootctl::{RunningSystem, confirm::VerifyingKey, identity::unhex};
use bootctl_ubi::{UbiStore, maintenance::Approvals};
use std::io::{self, BufRead, Read};
use std::path::Path;
use std::process::ExitCode;

fn receive() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().skip(1).eq(["--writer"]) {
        println!("{}", bootctl_ubi::install::SLOT_WRITER);
        return Ok(());
    }
    if !std::env::args_os().skip(1).eq(["--receive"]) {
        return Err("usage: opendot-ubi-install --receive | --writer".into());
    }
    let mut store = UbiStore::open()?;
    let running = RunningSystem::read()?;
    let mut pin = String::new();
    std::fs::File::open("/etc/opendot/approver.pub")?
        .take(66)
        .read_to_string(&mut pin)?;
    let raw = pin
        .strip_suffix('\n')
        .and_then(unhex)
        .ok_or("invalid approver")?;
    let approver = VerifyingKey::from_bytes(&raw).map_err(|_| "invalid approver")?;
    let approvals = Approvals {
        approver: &approver,
        list: Path::new("/run/opendot/approved"),
    };
    let input = bootctl_ubi::install::install_stdin()?;
    receive_bundle(&mut store, &running, approvals, input)
}

#[cfg(feature = "cannoli-install")]
fn receive_bundle(
    store: &mut UbiStore,
    running: &RunningSystem,
    approvals: Approvals<'_>,
    input: impl BufRead,
) -> Result<(), Box<dyn std::error::Error>> {
    bootctl_ubi::uboot::receive_any(store, running, approvals, input, io::stdout().lock())?;
    Ok(())
}

#[cfg(not(feature = "cannoli-install"))]
fn receive_bundle(
    store: &mut UbiStore,
    running: &RunningSystem,
    approvals: Approvals<'_>,
    input: impl BufRead,
) -> Result<(), Box<dyn std::error::Error>> {
    store.receive_install(running, approvals, input, io::stdout().lock())?;
    Ok(())
}

fn main() -> ExitCode {
    match receive() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("opendot-ubi-install: {error}");
            ExitCode::FAILURE
        }
    }
}
