#[cfg(target_os = "linux")]
mod service {
    use opendot_peripherals::{
        files::Tree,
        improv::{
            buttons::{Buttons, Decision},
            radio::controllers,
            store::Store,
        },
        input::{self, Polarity},
    };
    use std::{
        io,
        path::Path,
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    static STOP: AtomicBool = AtomicBool::new(false);

    extern "C" fn stop(_: libc::c_int) {
        STOP.store(true, Ordering::Release);
    }

    fn stopping() -> bool {
        STOP.load(Ordering::Acquire)
    }

    pub fn run(managed: bool) -> io::Result<()> {
        for signal in [libc::SIGINT, libc::SIGTERM] {
            if unsafe { libc::signal(signal, stop as *const () as libc::sighandler_t) }
                == libc::SIG_ERR
            {
                return Err(io::Error::last_os_error());
            }
        }
        Store::check_writable()?;
        let info = input::discover(&Tree::new("/sys")).map_err(io::Error::other)?;
        let path = Path::new("/dev/input").join(&info.event);
        let mut buttons = Buttons::open(&path, &info, Polarity::Unverified)?;
        if managed {
            use std::io::Write;
            let mut ready = std::fs::File::create_new("/run/opendot-improv/ready")?;
            writeln!(ready, "{}", std::process::id())?;
        }
        let stopped = || {
            stopping()
                || (managed
                    && Path::new("/run/opendot-improv/stop")
                        .try_exists()
                        .unwrap_or(true))
        };
        while !stopped() {
            if buttons.poll(Duration::from_millis(100))? != Decision::Window || stopped() {
                continue;
            }
            if let Ok([index]) = controllers().as_deref() {
                if let Err(e) = buttons.serve_window(*index, stopped) {
                    eprintln!("Improv window ended, {}", e.kind());
                }
            } else {
                buttons.cancel_window();
                eprintln!("Improv requires one Bluetooth controller");
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [] => service::run(false),
        [arg] if arg == "--managed" => service::run(true),
        [arg] if arg == "--check-store" => {
            opendot_peripherals::improv::store::Store::check_writable()
        }
        [arg] if arg == "--prepare-empty" => {
            opendot_peripherals::improv::store::Store::prepare_empty()
        }
        _ => return ExitCode::from(2),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Improv unavailable, {}", e.kind());
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
