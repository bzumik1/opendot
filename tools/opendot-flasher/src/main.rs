use opendot_flasher::api::{Backend, Stop};
use opendot_flasher::cli::{self, Command, Io, Options};
use opendot_flasher::hardware::SystemHardware;
use opendot_flasher::real::{self, Paths};
use opendot_flasher::serve::assets::Assets;
use opendot_flasher::serve::browser::{Launcher, SystemBrowser};
use opendot_flasher::serve::{Config, Limits, Server, Wifi, console};
use std::io::{self, IsTerminal};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

fn session_dir(options: &Options) -> Result<PathBuf, Stop> {
    let dir = match &options.session {
        Some(dir) => dir.clone(),
        None => {
            let base = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME")
                        .map(|home| PathBuf::from(home).join(".local").join("share"))
                })
                .ok_or_else(|| Stop::new("E_ARGS", "Name a session folder with --session DIR."))?;
            base.join("opendot-flasher").join("session")
        }
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|error| {
            Stop::new(
                "E_FILE",
                format!("{} cannot be made: {error}", dir.display()),
            )
        })?;
    Ok(dir)
}

fn backend(options: &Options) -> Result<Arc<dyn Backend>, Stop> {
    let paths = Paths {
        session: session_dir(options)?,
        second: options.copy_to.clone(),
    };
    real::open(paths, Arc::new(SystemHardware))
}

fn wifi() -> Option<Arc<dyn Wifi>> {
    #[cfg(feature = "ble")]
    {
        Some(Arc::new(opendot_flasher::hardware::BleWifi))
    }
    #[cfg(not(feature = "ble"))]
    {
        None
    }
}

fn with_io<T>(work: impl FnOnce(&mut Io) -> Result<T, Stop>) -> Result<T, Stop> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut out = io::stdout();
    let tty = stdin.is_terminal() && out.is_terminal();
    let mut io = Io {
        input: &mut input,
        out: &mut out,
        tty,
        live: io::stderr().is_terminal(),
    };
    work(&mut io)
}

fn serve(options: &Options) -> Result<(), Stop> {
    let assets = Assets::embedded()
        .ok_or_else(|| Stop::new("E_UI", opendot_flasher::serve::assets::BUILD_HELP))?;
    let config = Config {
        port: options.port,
        backend: backend(options)?,
        assets,
        wifi: wifi(),
        limits: Limits::default(),
    };
    let mut server = Server::start(config)
        .map_err(|error| Stop::new("E_SERVE", format!("The server could not start: {error}")))?;
    let enter = console::enter_keys();
    let browser = SystemBrowser::default();
    let mut out = io::stdout();
    let result = console::run(&server, &browser, &enter, &mut out);
    browser.close();
    if matches!(result, Ok(console::End::Forced)) {
        std::process::exit(130);
    }
    server.stop();
    result
        .map(|_| ())
        .map_err(|error| Stop::new("E_SERVE", error.to_string()))
}

fn run(command: Command) -> Result<(), Stop> {
    match command {
        Command::Help => {
            print!("{}", cli::HELP);
            Ok(())
        }
        Command::Serve(options) => serve(&options),
        Command::Guided(options) => {
            let backend = backend(&options)?;
            let provider = wifi();
            with_io(|io| cli::guided(backend.as_ref(), provider.as_deref(), &options, io))
        }
        Command::Rollback(options) => {
            let backend = backend(&options)?;
            with_io(|io| cli::rollback(backend.as_ref(), &options, io))
        }
        Command::Status(options) => {
            let dir = session_dir(&options)?;
            with_io(|io| cli::status(&dir, io))
        }
        Command::VerifyBackup(options) => {
            let dir = session_dir(&options)?;
            with_io(|io| cli::verify_backup(&dir, io))
        }
        Command::Wifi => match wifi() {
            Some(provider) => with_io(|io| cli::wifi_flow(provider.as_ref(), io)),
            None => Err(Stop::new(
                "E_WIFI",
                "This build cannot set up Wi-Fi by Bluetooth.",
            )),
        },
        Command::Record(args) => with_io(|io| cli::record(&args, io)),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match cli::parse(&args) {
        Ok(command) => command,
        Err(text) => {
            eprintln!("{text}\n\n{}", cli::HELP);
            return ExitCode::from(2);
        }
    };
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(stop) => {
            eprintln!("{}", stop.text);
            ExitCode::from(1)
        }
    }
}
