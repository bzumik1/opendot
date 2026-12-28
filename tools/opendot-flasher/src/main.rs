use opendot_flasher::api::{Action, Backend, Stop};
use opendot_flasher::app;
use opendot_flasher::cli::{self, Command, Io, Options};
use opendot_flasher::core::engine::Engine;
use opendot_flasher::core::switch::Switch;
use opendot_flasher::demo::{Demo, DemoWifi, PACE};
use opendot_flasher::hardware::SystemHardware;
use opendot_flasher::real::{self, Paths, View};
use opendot_flasher::serve::assets::Assets;
use opendot_flasher::serve::browser::{Launcher, NoBrowser, SystemBrowser};
use opendot_flasher::serve::{Config, Limits, Server, Wifi, console, signal};
use std::io::{self, IsTerminal};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

fn data_dir() -> Result<PathBuf, Stop> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local").join("share"))
        })
        .map(|base| base.join("opendot-flasher"))
        .ok_or_else(|| Stop::new("E_ARGS", "Name a session folder with --session DIR."))
}

fn session_dir(options: &Options) -> Result<PathBuf, Stop> {
    let dir = match &options.session {
        Some(dir) => dir.clone(),
        None => data_dir()?.join("session"),
    };
    made(dir)
}

fn made(dir: PathBuf) -> Result<PathBuf, Stop> {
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

fn engine(options: &Options) -> Result<Arc<Engine>, Stop> {
    let paths = Paths {
        session: session_dir(options)?,
        second: options.copy_to.clone(),
    };
    real::open(paths, Arc::new(SystemHardware))
}

fn names_files(options: &Options) -> bool {
    [
        &options.copy_to,
        &options.flasher,
        &options.package,
        &options.approved,
        &options.uboot,
        &options.uboot_a,
        &options.uboot_b,
        &options.keys,
    ]
    .iter()
    .any(|named| named.is_some())
}

struct Opened {
    backend: Arc<dyn Backend>,
    session: PathBuf,
}

fn open_page(options: &Options) -> Result<Opened, Stop> {
    let data = match (&options.session, data_dir()) {
        (_, Ok(data)) => data,
        (Some(named), Err(_)) => named.clone(),
        (None, Err(stop)) => return Err(stop),
    };
    let (view, folders) = real::choose(options.session.clone(), &data, names_files(options));
    let hardware = Arc::new(SystemHardware);
    if view == View::Expert {
        let session = made(folders.expert)?;
        let paths = Paths {
            session: session.clone(),
            second: options.copy_to.clone(),
        };
        let engine = real::open(paths, hardware)?;
        real::watch(&engine);
        return Ok(Opened {
            backend: engine,
            session,
        });
    }
    let session = made(folders.simple)?;
    let switch = Arc::new(Switch::open(
        real::simple_setup(session.clone(), &data, hardware),
        folders.expert,
        options.copy_to.clone(),
    )?);
    if let Some(code) = &options.lang {
        switch.act(Action::Language { code: code.clone() })?;
    }
    real::watch(&switch);
    Ok(Opened {
        backend: switch,
        session,
    })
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

fn start_server(
    options: &Options,
    backend: Arc<dyn Backend>,
    wifi: Option<Arc<dyn Wifi>>,
) -> Result<Server, Stop> {
    let assets = Assets::embedded()
        .ok_or_else(|| Stop::new("E_UI", opendot_flasher::serve::assets::BUILD_HELP))?;
    let config = Config {
        port: options.port,
        backend,
        assets,
        wifi,
        limits: Limits::default(),
    };
    let server = Server::start(config)
        .map_err(|error| Stop::new("E_SERVE", format!("The server could not start: {error}")))?;
    server.set_language(options.lang.as_deref());
    Ok(server)
}

fn page(
    options: &Options,
    backend: Arc<dyn Backend>,
    wifi: Option<Arc<dyn Wifi>>,
    last: impl FnOnce(),
) -> Result<(), Stop> {
    let mut server = start_server(options, backend, wifi)?;
    let enter = console::enter_keys();
    let browser: Box<dyn Launcher> = if options.no_open {
        Box::new(NoBrowser)
    } else {
        Box::new(SystemBrowser::default())
    };
    let mut out = io::stdout();
    let result = console::run(&server, browser.as_ref(), &enter, &mut out);
    browser.close();
    if matches!(result, Ok(console::End::Forced)) {
        last();
        std::process::exit(130);
    }
    server.stop();
    last();
    result
        .map(|_| ())
        .map_err(|error| Stop::new("E_SERVE", error.to_string()))
}

fn serve(options: &Options) -> Result<(), Stop> {
    let opened = open_page(options)?;
    page(options, opened.backend, wifi(), || {})
}

fn demo(options: &Options) -> Result<(), Stop> {
    signal::install();
    signal::end_on_hangup();
    println!("{}", cli::start_texts(options.lang.as_deref()).demo);
    let demo = Arc::new(Demo::open(&std::env::temp_dir(), PACE)?);
    if let Some(code) = &options.lang {
        demo.act(Action::Language { code: code.clone() })?;
    }
    let wifi: Arc<dyn Wifi> = Arc::new(DemoWifi { pace: PACE });
    let end = page(options, demo.clone(), Some(wifi), || demo.close());
    demo.close();
    end
}

fn macos() -> Result<(), Stop> {
    if cfg!(target_os = "macos") {
        Ok(())
    } else {
        Err(Stop::new("E_ARGS", app::ONLY_MACOS))
    }
}

fn launch_app(args: &[String]) -> Result<(), Stop> {
    macos()?;
    let program = std::env::current_exe()
        .map_err(|error| Stop::new("E_SERVE", format!("The program was not found: {error}")))?;
    let passed: Vec<String> = args.iter().filter(|arg| *arg != "--app").cloned().collect();
    app::launch(&data_dir()?, &program, &passed).map(drop)
}

fn run_app(options: &Options) -> Result<(), Stop> {
    let data = data_dir()?;
    app::prepare(&data)?;
    let Some(_lock) = app::lock(&data)? else {
        return app::request_open(&data);
    };
    signal::install();
    let Opened { backend, session } = open_page(options)?;
    let mut server = start_server(options, backend.clone(), wifi())?;
    let browser = SystemBrowser::default();
    let awake = app::Awake::start();
    app::Running {
        server: &server,
        backend,
        launcher: &browser,
        data: &data,
        session: &session,
        idle: app::IDLE_LIMIT,
    }
    .serve();
    browser.close();
    server.stop();
    drop(awake);
    Ok(())
}

fn run(command: Command) -> Result<(), Stop> {
    match command {
        Command::Help => {
            print!("{}", cli::HELP);
            Ok(())
        }
        Command::Serve(options) => serve(&options),
        Command::Demo(options) => demo(&options),
        Command::App(_) => launch_app(&std::env::args().skip(1).collect::<Vec<_>>()),
        Command::AppRun(options) => {
            macos()?;
            run_app(&options).inspect_err(|stop| app::alert(&stop.text))
        }
        Command::Guided(options) => {
            let engine = engine(&options)?;
            let provider = wifi();
            with_io(|io| cli::guided(engine.as_ref(), provider.as_deref(), &options, io))
        }
        Command::Rollback(options) => {
            let engine = engine(&options)?;
            with_io(|io| cli::rollback(engine.as_ref(), &options, io))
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
