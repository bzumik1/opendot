use opendot_peripherals::improv::store::Store;
use std::{path::Path, process::ExitCode};

pub(super) fn run() -> ExitCode {
    if unsafe { libc::getppid() } == 1
        && Store::open(Path::new("/mnt/data/opendot"))
            .and_then(|store| store.install(Path::new("/newroot/etc/wpa_supplicant")))
            .is_ok()
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
