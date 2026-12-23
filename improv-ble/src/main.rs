#[cfg(target_os = "linux")]
mod daemon {
    use improv_ble::{
        backend::KernelBackend,
        gate::{Gate, Panel},
        service::{Host, Service},
        sys,
    };
    use opendot_peripherals::{
        files::Tree,
        improv::{store::Store, wifi::saved_trial},
        input,
    };
    use std::{fs::File, io, io::Write, path::Path};

    const READY: &str = "/run/opendot-improv-ble/ready";
    const STOP: &str = "/run/opendot-improv-ble/stop";

    pub fn run(managed: bool) -> io::Result<()> {
        sys::catch_termination()?;
        Store::check_writable()?;
        let info = input::discover(&Tree::new("/sys")).map_err(io::Error::other)?;
        let panel = Panel::claim(&Path::new("/dev/input").join(&info.event))?;
        let gate = Gate::new(panel, &info)?;
        if managed {
            writeln!(File::create_new(READY)?, "{}", std::process::id())?;
        }
        let stop =
            || sys::stop_requested() || (managed && Path::new(STOP).try_exists().unwrap_or(true));
        let host = Host {
            clock: &sys::monotonic,
            stop: &stop,
            report: &|notice| eprintln!("opendot-improv-ble: {notice}"),
        };
        Service::new(gate, KernelBackend, host).run(Store::check_writable, saved_trial)
    }

    pub fn check_store() -> io::Result<()> {
        Store::check_writable()
    }
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [] => daemon::run(false),
        [arg] if arg == "--managed" => daemon::run(true),
        [arg] if arg == "--check-store" => daemon::check_store(),
        [arg] if arg == "--version" => {
            println!("opendot-improv-ble {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => return ExitCode::from(2),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("opendot-improv-ble: unavailable, {}", e.kind());
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
