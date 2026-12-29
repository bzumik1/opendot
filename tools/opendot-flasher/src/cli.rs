use crate::api::{Action, Back, Backend, KeyMode, LinkKind, Mode, Snapshot, StepInput, Stop};
use crate::core::backup;
use crate::core::plan::Plan;
use crate::core::store::Store;
use crate::serve::Wifi;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const PLAN: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../web-flasher/shared/plan.json"
));
const REPORT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../web-flasher/shared/report.sh"
));

pub const HELP: &str = "OpenDot flasher

Usage:
  opendot-flasher [serve] [--port N] [--no-open] [--session DIR] [--copy-to DIR]
  opendot-flasher --demo [--port N] [--no-open]
  opendot-flasher --app [--port N] [--session DIR] [--lang cs|en]
  opendot-flasher --cli [options]
  opendot-flasher status --session DIR
  opendot-flasher verify-backup --session DIR
  opendot-flasher record --seq N --active a|b [--system-a FILE] [--system-b FILE] OUT
  opendot-flasher wifi
  opendot-flasher rollback [options]

With no arguments the page opens in your browser. It is served only to this computer.

Options:
  --demo           try the page with a simulated Echo: no USB, serial port or Bluetooth
                   is used, and the files of the demo are removed when it ends
  --no-open        print the link instead of opening the browser
  --lang cs|en     language of the page and of the first lines in the terminal
  --app            macOS only: run without a terminal, as OpenDot.app does
  --session DIR    folder that holds the backup and the state of this install
  --copy-to DIR    second folder for a copy of the backup
  --flasher FILE   flasher image
  --package DIR    release folder (SHA256SUMS and one folder per build)
  --approved FILE  signed list of approved builds
  --uboot FILE     U-Boot file without a stamp, for both copies
  --uboot-a FILE   U-Boot file for copy A of a stamped pair (needs --uboot-b)
  --uboot-b FILE   U-Boot file for copy B of a stamped pair (needs --uboot-a)
  --keys DIR       public key files from the enrolment (and optional ha-ca.pem, satellite.args)
  --port N         port for serve (default: any free port)
  --help           this text
";

const START: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../web-flasher/shared/start.json"
));

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StartTexts {
    pub opened: String,
    pub not_opened: String,
    pub open_link: String,
    pub new_link: String,
    pub keep_open: String,
    pub demo: String,
}

pub fn start_texts(language: Option<&str>) -> &'static StartTexts {
    static TEXTS: LazyLock<BTreeMap<String, StartTexts>> =
        LazyLock::new(|| serde_json::from_str(START).expect("the shipped start lines are valid"));
    &TEXTS[match language {
        Some("cs") => "cs",
        _ => "en",
    }]
}

const NOT_FOR_DEMO: [&str; 13] = [
    "--session",
    "--copy-to",
    "--flasher",
    "--package",
    "--approved",
    "--uboot",
    "--uboot-a",
    "--uboot-b",
    "--keys",
    "--seq",
    "--active",
    "--system-a",
    "--system-b",
];

#[derive(Debug, Default, Clone)]
pub struct Options {
    pub session: Option<PathBuf>,
    pub copy_to: Option<PathBuf>,
    pub flasher: Option<PathBuf>,
    pub package: Option<PathBuf>,
    pub approved: Option<PathBuf>,
    pub uboot: Option<PathBuf>,
    pub uboot_a: Option<PathBuf>,
    pub uboot_b: Option<PathBuf>,
    pub keys: Option<PathBuf>,
    pub port: u16,
    pub no_open: bool,
    pub lang: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordArgs {
    pub seq: u32,
    pub active: char,
    pub system_a: Option<PathBuf>,
    pub system_b: Option<PathBuf>,
    pub out: PathBuf,
}

#[derive(Debug, Clone)]
pub enum Command {
    Serve(Options),
    Demo(Options),
    App(Options),
    AppRun(Options),
    Guided(Options),
    Rollback(Options),
    Status(Options),
    VerifyBackup(Options),
    Wifi,
    Record(RecordArgs),
    Help,
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let mut words = args.iter().peekable();
    let mut name = "serve";
    if let Some(first) = words.peek() {
        match first.as_str() {
            "serve" | "status" | "verify-backup" | "record" | "wifi" | "rollback" | "cli" => {
                name = first.as_str();
                words.next();
            }
            "--cli" => {
                name = "cli";
                words.next();
            }
            _ => {}
        }
    }
    let mut options = Options::default();
    let mut demo = false;
    let mut app = None;
    let mut files = false;
    let mut seq = None;
    let mut active = None;
    let mut system_a = None;
    let mut system_b = None;
    let mut rest: Vec<String> = Vec::new();
    while let Some(word) = words.next() {
        let mut value = |label: &str| -> Result<String, String> {
            words
                .next_if(|next| !next.starts_with("--"))
                .cloned()
                .ok_or_else(|| format!("{label} needs a value"))
        };
        files |= NOT_FOR_DEMO.contains(&word.as_str());
        match word.as_str() {
            "--help" | "-h" => return Ok(Command::Help),
            "--demo" => demo = true,
            "--app" | "--app-run" => app = Some(word == "--app-run"),
            "--lang" => {
                let language = value("--lang")?;
                if language != "cs" && language != "en" {
                    return Err("--lang takes cs or en".to_owned());
                }
                options.lang = Some(language);
            }
            "--no-open" => options.no_open = true,
            "--session" => options.session = Some(PathBuf::from(value("--session")?)),
            "--copy-to" => options.copy_to = Some(PathBuf::from(value("--copy-to")?)),
            "--flasher" => options.flasher = Some(PathBuf::from(value("--flasher")?)),
            "--package" => options.package = Some(PathBuf::from(value("--package")?)),
            "--approved" => options.approved = Some(PathBuf::from(value("--approved")?)),
            "--uboot" => options.uboot = Some(PathBuf::from(value("--uboot")?)),
            "--uboot-a" => options.uboot_a = Some(PathBuf::from(value("--uboot-a")?)),
            "--uboot-b" => options.uboot_b = Some(PathBuf::from(value("--uboot-b")?)),
            "--keys" => options.keys = Some(PathBuf::from(value("--keys")?)),
            "--port" => {
                options.port = value("--port")?
                    .parse()
                    .map_err(|_| "--port needs a number from 0 to 65535".to_owned())?;
            }
            "--seq" => {
                seq = Some(
                    value("--seq")?
                        .parse::<u32>()
                        .map_err(|_| "--seq needs a whole number".to_owned())?,
                )
            }
            "--active" => active = Some(value("--active")?),
            "--system-a" => system_a = Some(PathBuf::from(value("--system-a")?)),
            "--system-b" => system_b = Some(PathBuf::from(value("--system-b")?)),
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            other => rest.push(other.to_owned()),
        }
    }
    let plain = |rest: &[String]| -> Result<(), String> {
        match rest.first() {
            Some(extra) => Err(format!("unexpected argument {extra}")),
            None => Ok(()),
        }
    };
    if demo && (name != "serve" || files) {
        return Err(
            "--demo runs on its own with the page. It goes only with --port and --no-open."
                .to_owned(),
        );
    }
    if options.no_open && name != "serve" {
        return Err("--no-open is only for the page".to_owned());
    }
    if app.is_some() && (demo || options.no_open || name != "serve") {
        return Err(
            "--app runs on its own, not with --demo, --no-open or another command".to_owned(),
        );
    }
    match name {
        "serve" => {
            plain(&rest)?;
            Ok(match app {
                Some(true) => Command::AppRun(options),
                Some(false) => Command::App(options),
                None if demo => Command::Demo(options),
                None => Command::Serve(options),
            })
        }
        "cli" => {
            plain(&rest)?;
            Ok(Command::Guided(options))
        }
        "rollback" => {
            plain(&rest)?;
            Ok(Command::Rollback(options))
        }
        "status" => {
            plain(&rest)?;
            Ok(Command::Status(options))
        }
        "verify-backup" => {
            plain(&rest)?;
            Ok(Command::VerifyBackup(options))
        }
        "wifi" => {
            plain(&rest)?;
            Ok(Command::Wifi)
        }
        _ => {
            let seq = seq.ok_or("record needs --seq")?;
            let active = match active.as_deref() {
                Some("a") => 'a',
                Some("b") => 'b',
                _ => return Err("record needs --active a or --active b".to_owned()),
            };
            if rest.len() != 1 {
                return Err("record needs exactly one output file".to_owned());
            }
            Ok(Command::Record(RecordArgs {
                seq,
                active,
                system_a,
                system_b,
                out: PathBuf::from(&rest[0]),
            }))
        }
    }
}

pub struct Io<'a> {
    pub input: &'a mut dyn BufRead,
    pub out: &'a mut dyn Write,
    pub tty: bool,
    pub live: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Expect {
    slot: String,
    trial: u32,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct StepDef {
    id: String,
    kind: String,
    title: String,
    confirm: Vec<String>,
    cold: bool,
    command: Option<String>,
    after_trial: bool,
    expect: Option<Expect>,
}

#[derive(Deserialize, Clone)]
struct PairDef {
    kind: String,
    title: String,
}

#[derive(Deserialize)]
struct PlanFile {
    forward: Vec<StepDef>,
    pair: BTreeMap<String, PairDef>,
}

fn plan(pair: bool) -> Vec<StepDef> {
    let Ok(mut plan) = serde_json::from_str::<PlanFile>(PLAN) else {
        return Vec::new();
    };
    for step in &mut plan.forward {
        if let Some(other) = plan.pair.get(&step.id).filter(|_| pair) {
            step.kind = other.kind.clone();
            step.title = other.title.clone();
        }
    }
    plan.forward
}

fn sentence(id: &str) -> &'static str {
    match id {
        "unit" => {
            "This is an Echo Dot 5th generation (cannoli), and I have no other unit connected."
        }
        "cable" => "I use the power supply of the Echo and a USB cable that carries data.",
        "power" => "The laptop is on mains power and sleep is switched off.",
        "unlocked" => {
            "The OpenDot U-Boot can already run from the memory of this Echo, and I can start it myself."
        }
        "computer" => "I will stay at the Echo and will not unplug anything while the tool writes.",
        _ => "This is true.",
    }
}

fn input_ended() -> Stop {
    Stop::new(
        "E_INPUT",
        "The input ended before the question was answered.",
    )
}

fn say(io: &mut Io, text: &str) {
    let _ = writeln!(io.out, "{text}");
    let _ = io.out.flush();
}

fn read_line(io: &mut Io, hidden: bool) -> Result<String, Stop> {
    let _ = io.out.flush();
    let mut line = String::new();
    let guard = if hidden && io.tty {
        EchoOff::new()
    } else {
        None
    };
    let count = io
        .input
        .read_line(&mut line)
        .map_err(|error| Stop::new("E_INPUT", error.to_string()))?;
    drop(guard);
    if guard_used(hidden, io.tty) {
        let _ = writeln!(io.out);
    }
    if count == 0 {
        return Err(input_ended());
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

fn guard_used(hidden: bool, tty: bool) -> bool {
    hidden && tty
}

fn ask(io: &mut Io, question: &str) -> Result<String, Stop> {
    let _ = write!(io.out, "{question} ");
    read_line(io, false).map(|line| line.trim().to_owned())
}

fn ask_hidden(io: &mut Io, question: &str) -> Result<String, Stop> {
    let _ = write!(io.out, "{question} ");
    read_line(io, true).map(|line| line.trim().to_owned())
}

struct EchoOff {
    saved: libc::termios,
}

impl EchoOff {
    fn new() -> Option<EchoOff> {
        unsafe {
            let mut saved: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut saved) != 0 {
                return None;
            }
            let mut quiet = saved;
            quiet.c_lflag &= !libc::ECHO;
            if libc::tcsetattr(0, libc::TCSANOW, &quiet) != 0 {
                return None;
            }
            Some(EchoOff { saved })
        }
    }
}

impl Drop for EchoOff {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.saved);
        }
    }
}

fn upload(backend: &dyn Backend, role: &str, path: &Path) -> Result<(), Stop> {
    let mut file = File::open(path).map_err(|error| {
        Stop::new(
            "E_FILE",
            format!("{} cannot be read: {error}", path.display()),
        )
    })?;
    let size = file
        .metadata()
        .map_err(|error| Stop::new("E_FILE", error.to_string()))?
        .len();
    backend.put_file(role, size, &mut file)
}

fn names(dir: &Path) -> Result<Vec<String>, Stop> {
    let mut found = Vec::new();
    let entries = fs::read_dir(dir).map_err(|error| {
        Stop::new(
            "E_FILE",
            format!("{} cannot be read: {error}", dir.display()),
        )
    })?;
    for entry in entries.flatten() {
        if let Some(name) = entry.file_name().to_str() {
            found.push(name.to_owned());
        }
    }
    found.sort();
    Ok(found)
}

fn valid_version(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn upload_package(backend: &dyn Backend, dir: &Path, io: &mut Io) -> Result<(), Stop> {
    upload(backend, "package/SHA256SUMS", &dir.join("SHA256SUMS"))?;
    let mut count = 0;
    for version in names(dir)? {
        let path = dir.join(&version);
        if !path.is_dir() || !valid_version(&version) {
            continue;
        }
        for file in names(&path)? {
            if path.join(&file).is_file() {
                upload(
                    backend,
                    &format!("package/{version}/{file}"),
                    &path.join(&file),
                )?;
                count += 1;
            }
        }
    }
    say(io, &format!("{count} package files were read."));
    Ok(())
}

fn resolve(io: &mut Io, given: &Option<PathBuf>, question: &str) -> Result<PathBuf, Stop> {
    if let Some(path) = given {
        return Ok(path.clone());
    }
    let answer = ask(io, question)?;
    if answer.is_empty() {
        return Err(Stop::new("E_FILE", "No file was named."));
    }
    Ok(PathBuf::from(answer))
}

fn report_command(nonce: &str) -> String {
    REPORT
        .trim()
        .replacen("n=NONCE;", &format!("n={nonce};"), 1)
}

fn show_error(io: &mut Io, stop: &Stop) {
    say(io, &format!("Stopped: {} ({})", stop.text, stop.code));
}

fn act(backend: &dyn Backend, io: &mut Io, action: Action) -> Result<Option<String>, Stop> {
    let done = AtomicBool::new(false);
    let live = io.live;
    std::thread::scope(|scope| {
        if live {
            scope.spawn(|| progress(backend, &done));
        }
        let outcome = backend.act(action);
        done.store(true, Ordering::SeqCst);
        outcome
    })
}

fn progress(backend: &dyn Backend, done: &AtomicBool) {
    let mut seen = 0;
    let mut last = String::new();
    while !done.load(Ordering::SeqCst) {
        seen = backend.wait(seen, Duration::from_millis(250));
        if let Some(busy) = backend.snapshot().busy {
            let line = match (busy.done * 100).checked_div(busy.total) {
                Some(percent) => format!("{} {}%", busy.label, percent),
                None => busy.label.clone(),
            };
            if line != last {
                eprintln!("{line}");
                last = line;
            }
        }
    }
}

fn relink(backend: &dyn Backend, io: &mut Io) -> Result<(), Stop> {
    if backend.snapshot().link == LinkKind::Serial {
        return Ok(());
    }
    act(
        backend,
        io,
        Action::Link {
            link: LinkKind::Serial,
        },
    )
    .map(|_| ())
}

fn ensure_serial(backend: &dyn Backend, io: &mut Io, opts: &Options) -> Result<(), Stop> {
    if backend.snapshot().link == LinkKind::Serial {
        return Ok(());
    }
    let Err(stop) = relink(backend, io) else {
        return Ok(());
    };
    show_error(io, &stop);
    if backend.snapshot().started {
        say(
            io,
            "A write was interrupted. The flasher should still run in the memory of the Echo. Do not cut the power and do not restart the Echo.",
        );
        let answer = ask(
            io,
            "Check the USB cable and press Enter to connect again. Type RESTARTED only if the Echo lost its power or has restarted:",
        )?;
        if answer != "RESTARTED" {
            return relink(backend, io);
        }
    } else if stop.code != "E_LINK" {
        return Err(stop);
    }
    say(
        io,
        "The flasher does not answer yet. It runs only in the memory of the Echo and must be loaded after every power cut.",
    );
    say(
        io,
        "Start the U-Boot of OpenDot from RAM with your own method. This tool cannot do that step for you.",
    );
    say(
        io,
        "The Echo must be in the U-Boot fastboot mode, connected by the USB cable.",
    );
    let answer = ask(
        io,
        "Press Enter when it is ready. If the flasher already runs and you have solved the problem above, type RUNNING instead:",
    )?;
    if answer == "RUNNING" {
        return relink(backend, io);
    }
    if !backend.snapshot().flasher {
        let path = resolve(io, &opts.flasher, "Path of the flasher image:")?;
        upload(backend, "flasher", &path)?;
    }
    act(
        backend,
        io,
        Action::Link {
            link: LinkKind::Fastboot,
        },
    )?;
    act(backend, io, Action::Boot)?;
    say(io, "The flasher was loaded. Waiting for its serial port.");
    for _ in 0..30 {
        if act(
            backend,
            io,
            Action::Link {
                link: LinkKind::Serial,
            },
        )
        .is_ok()
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    relink(backend, io)
}

fn confirm_input(def: &StepDef, io: &mut Io) -> Result<StepInput, Stop> {
    say(io, "Confirm every point. Each one must be true.");
    for id in &def.confirm {
        say(io, &format!("  - {}", sentence(id)));
        let answer = ask(io, "Type yes if this is true:")?;
        if !answer.eq_ignore_ascii_case("yes") {
            return Err(Stop::new(
                "E_CONFIRM",
                "Every point must be true before anything is written.",
            ));
        }
    }
    Ok(StepInput {
        confirm: def.confirm.clone(),
        ..StepInput::default()
    })
}

fn trial_time(io: &mut Io) {
    for line in [
        "Get the answer from the Echo within four minutes after the restart. Nothing has to be confirmed on the Echo.",
        "About five and a half minutes after the restart, the Echo goes back to the other slot by itself. This is part of the test.",
        "An answer that you already have stays valid, even if you paste it later. No answer in time? Nothing is broken. Wait until the Echo has restarted by itself, then start this trial again from the first step.",
    ] {
        say(io, line);
    }
}

fn report_input(def: &StepDef, snap: &Snapshot, io: &mut Io) -> Result<StepInput, Stop> {
    if let Some(expect) = &def.expect {
        let trial = if expect.trial > 0 { " in a trial" } else { "" };
        say(
            io,
            &format!(
                "The Echo should answer from slot {}{trial}.",
                expect.slot.to_uppercase()
            ),
        );
    }
    if def.cold {
        say(
            io,
            "Cut the power of the Echo for 10 seconds. Then connect it again and wait about two minutes for it to start.",
        );
    } else if def.after_trial {
        say(
            io,
            "Wait until the Echo has restarted by itself. This takes about five and a half minutes from the restart into the trial.",
        );
    }
    if def.command.as_deref() == Some("try-b-helper") && snap.helper.is_empty() {
        return Err(Stop::new(
            "E_TOOL",
            "The file helper/reboot_arg is missing from the session folder or is damaged. Do not start the trial in another way. Put the file back and start this program again, or go back to the old software.",
        ));
    }
    say(io, "Open an SSH session to the Echo.");
    match def.command.as_deref() {
        Some("try-a") => {
            say(
                io,
                "Stop the update controller in Home Assistant, so that no update starts during the trial.",
            );
            say(
                io,
                "Start the trial with this command, then wait for the restart and open a new SSH session:",
            );
            say(io, "  /usr/sbin/opendot-ota-restart try-a");
            trial_time(io);
        }
        Some("try-b-helper") => {
            say(
                io,
                "Stop the update controller in Home Assistant, so that no update starts during the trial.",
            );
            say(
                io,
                "Start the trial. Paste all of these lines in the SSH session. The last line starts the trial:",
            );
            for line in &snap.helper {
                say(io, &format!("  {line}"));
            }
            say(io, "Then wait for the restart and open a new SSH session.");
            trial_time(io);
        }
        _ => {}
    }
    if def.after_trial {
        say(
            io,
            "The report must show the normal start again after the trial.",
        );
    }
    say(io, "Paste this one line in the SSH session:");
    say(io, &format!("  {}", report_command(&snap.nonce)));
    say(
        io,
        "The answer holds details of your Echo. Do not post it in public.",
    );
    let mut cut = false;
    if def.cold {
        let answer = ask(io, "Type yes if you cut the power for 10 seconds:")?;
        if !answer.eq_ignore_ascii_case("yes") {
            return Err(Stop::new("E_CONFIRM", "This step needs a real power cut."));
        }
        cut = true;
    }
    let report = ask(
        io,
        "Paste the answer here (one line that starts with OPENDOT-REPORT):",
    )?;
    Ok(StepInput {
        report: Some(report),
        cut,
        ..StepInput::default()
    })
}

fn package_input(backend: &dyn Backend, opts: &Options, io: &mut Io) -> Result<StepInput, Stop> {
    let dir = resolve(
        io,
        &opts.package,
        "Release folder (holds SHA256SUMS and one folder per build):",
    )?;
    let approved = resolve(io, &opts.approved, "Signed list of approved builds:")?;
    let uboots = uboot_files(opts, io)?;
    upload(backend, "approved", &approved)?;
    for (role, path) in &uboots {
        upload(backend, role, path)?;
    }
    upload_package(backend, &dir, io)?;
    let versions = backend.snapshot().versions;
    if versions.len() < 2 {
        return Err(Stop::new(
            "E_PACKAGE",
            "The release folder needs two whole builds.",
        ));
    }
    say(io, &format!("Builds found: {}", versions.join(", ")));
    let a = ask(io, "Build for slot A:")?;
    let b = ask(io, "Build for slot B:")?;
    say(
        io,
        "Copy the 64 characters from the page of the release, not from the package.",
    );
    let mut input = StepInput {
        version_a: Some(a),
        version_b: Some(b),
        ..StepInput::default()
    };
    if uboots.len() == 1 {
        input.uboot_sha = Some(ask(io, "SHA-256 of the U-Boot file:")?);
    } else {
        input.uboot_sha_a = Some(ask(io, "SHA-256 of the U-Boot file for copy A:")?);
        input.uboot_sha_b = Some(ask(io, "SHA-256 of the U-Boot file for copy B:")?);
    }
    Ok(input)
}

fn uboot_files(opts: &Options, io: &mut Io) -> Result<Vec<(&'static str, PathBuf)>, Stop> {
    let named = opts.uboot_a.is_some() || opts.uboot_b.is_some();
    if named && opts.uboot.is_some() {
        return Err(Stop::new(
            "E_PACKAGE",
            "Give one U-Boot file for both copies or a pair with one file for each copy, not both.",
        ));
    }
    let pair = named
        || (opts.uboot.is_none()
            && match ask(
                io,
                "Does the release have one U-Boot file for both copies, or a stamped pair? Type one or pair:",
            )?
            .as_str()
            {
                "one" => false,
                "pair" => true,
                _ => return Err(Stop::new("E_FILE", "Type one or pair.")),
            });
    if !pair {
        return Ok(vec![("uboot", resolve(io, &opts.uboot, "U-Boot file:")?)]);
    }
    Ok(vec![
        (
            "uboot_a",
            resolve(io, &opts.uboot_a, "U-Boot file for copy A:")?,
        ),
        (
            "uboot_b",
            resolve(io, &opts.uboot_b, "U-Boot file for copy B:")?,
        ),
    ])
}

fn keys_input(
    backend: &dyn Backend,
    opts: &Options,
    io: &mut Io,
    at: &str,
) -> Result<StepInput, Stop> {
    let mut snap = backend.snapshot();
    if snap.keys.is_none() {
        say(io, "How are the keys made?");
        say(
            io,
            "  import      import the keys of my controller (recommended)",
        );
        say(
            io,
            "  no-updates  only the connection key is written, no updates over Wi-Fi",
        );
        say(
            io,
            "  generate    make every key on this computer (advanced)",
        );
        let mode = match ask(io, "Mode:")?.as_str() {
            "import" => KeyMode::Import,
            "no-updates" => KeyMode::NoUpdates,
            "generate" => KeyMode::Generate,
            _ => return Err(Stop::new("E_ARGS", "Type import, no-updates or generate.")),
        };
        let mut phrase = None;
        if mode == KeyMode::Import {
            let dir = resolve(
                io,
                &opts.keys,
                "Folder with approver.pub, controller.pub, install.pub and control.pub:",
            )?;
            for name in [
                "approver.pub",
                "controller.pub",
                "install.pub",
                "control.pub",
            ] {
                upload(backend, &format!("public/{name}"), &dir.join(name))?;
            }
        }
        if mode == KeyMode::Generate {
            phrase = Some(ask(io, "Type NO CONTROLLER to make every key here:")?);
        }
        act(
            backend,
            io,
            Action::Keys {
                at: at.to_owned(),
                mode,
                phrase,
            },
        )?;
        snap = backend.snapshot();
    }
    if let Some(dir) = &opts.keys {
        for (name, role) in [
            ("ha-ca.pem", "stage/ha-ca.pem"),
            ("satellite.args", "stage/satellite.args"),
        ] {
            if dir.join(name).is_file() {
                upload(backend, role, &dir.join(name))?;
            }
        }
    }
    if let Some(keys) = &snap.keys
        && let Some(device) = &keys.device_pub
    {
        say(
            io,
            "Public key of this Echo (device.pub). Copy it into the enrol command of the update controller:",
        );
        say(io, &format!("  {device}"));
    }
    if snap
        .keys
        .as_ref()
        .is_some_and(|keys| keys.mode == KeyMode::Generate)
    {
        say(
            io,
            "Sign the list of builds with tools/approve-package.sh and the new key keys/private/approver.pem in the session folder. The list you gave with the package is signed by another key.",
        );
        let list = ask(io, "Newly signed list of approved builds:")?;
        upload(backend, "approved", Path::new(&list))?;
    }
    say(
        io,
        "Twelve digits from 0-9 and A-F, as in the report of the Echo. Colons are fine.",
    );
    let mac = ask_hidden(io, "Wi-Fi address of the Echo:")?;
    let name = ask(
        io,
        "Name of the device (optional, lowercase letters, digits, hyphens):",
    )?;
    let mut approver = None;
    if snap
        .keys
        .as_ref()
        .is_some_and(|keys| keys.mode == KeyMode::NoUpdates)
    {
        approver = Some(ask(io, "Public key of the publisher (64 characters):")?);
    }
    Ok(StepInput {
        mac: Some(mac),
        name: if name.is_empty() { None } else { Some(name) },
        approver,
        ..StepInput::default()
    })
}

fn run_step(
    backend: &dyn Backend,
    opts: &Options,
    io: &mut Io,
    def: &StepDef,
    snap: &Snapshot,
    choice: Choice,
) -> Result<(), Stop> {
    let at = snap.at.clone();
    let mut single = StepInput::default();
    if choice == Choice::OneCopy {
        single.phrase = Some(ONE_COPY.to_owned());
    }
    let input = match def.kind.as_str() {
        "confirm" => confirm_input(def, io)?,
        "report" => report_input(def, snap, io)?,
        "copy" => {
            if snap.second.is_some() || single.phrase.is_some() {
                single
            } else {
                say(
                    io,
                    "No second folder was given with --copy-to. A second copy protects the backup if this disk fails.",
                );
                let phrase = ask(io, "Type ONE COPY to go on with one copy:")?;
                StepInput {
                    phrase: Some(phrase),
                    ..StepInput::default()
                }
            }
        }
        "package" => package_input(backend, opts, io)?,
        "keys" => keys_input(backend, opts, io, &at)?,
        "dryrun" => {
            act(
                backend,
                io,
                Action::Link {
                    link: LinkKind::Fastboot,
                },
            )?;
            StepInput::default()
        }
        "leave" => {
            say(
                io,
                "The flash is closed and the Echo restarts. Unplug nothing until the next step asks for it.",
            );
            StepInput {
                off: choice == Choice::Off,
                ..StepInput::default()
            }
        }
        "write-pair" => {
            if !snap.started {
                say(io, PAIR_WARNING);
                if !ask(io, "Type yes to write both copies:")?.eq_ignore_ascii_case("yes") {
                    return Err(Stop::new("E_CONFIRM", "Both copies stay as they are."));
                }
            }
            ensure_serial(backend, io, opts)?;
            single
        }
        "backup" | "attach" | "presave" | "provision" | "write" | "verify-pair" => {
            ensure_serial(backend, io, opts)?;
            single
        }
        _ => StepInput::default(),
    };
    if def.kind == "leave" && !input.off {
        relink(backend, io)?;
    }
    act(backend, io, Action::Step { at, input }).map(|_| ())
}

const ONE_COPY: &str = "ONE COPY";
const BARRED: &str = "The installation ends here, because this Echo begins with copy B of U-Boot or has started it. Only the way back is left. Keep the service USB connection until it is done.";
const PAIR_WARNING: &str = "The Echo does not start between the two copies, so this step is not tried out before both are written. Keep the service USB connection and the power connected. If the new U-Boot does not start, only that connection can repair the Echo.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Again,
    OneCopy,
    Off,
}

fn retry(io: &mut Io, stop: &Stop, snap: &Snapshot, leaving: bool) -> Result<Choice, Stop> {
    show_error(io, stop);
    if snap.started {
        say(
            io,
            "A write to the Echo has begun and is not checked yet. It may still be running. Do not disconnect the USB cable, do not cut the power, and repeat this step.",
        );
    }
    let copying = snap.at == "forward/copy" || stop.code == "E_COPY";
    if copying {
        say(
            io,
            "To go on with one copy of the backup, type ONE COPY. If this disk fails then, nobody can bring the old software back.",
        );
    }
    let offline = leaving && snap.link != LinkKind::Serial;
    if offline {
        say(
            io,
            "Type OFF only if the connection is gone and the Echo is switched off.",
        );
    }
    let answer = ask(io, "Press Enter to try this step again, or type q to stop:")?;
    match answer.as_str() {
        "q" | "Q" => Err(stop.clone()),
        ONE_COPY if copying => Ok(Choice::OneCopy),
        "OFF" if offline => Ok(Choice::Off),
        _ => Ok(Choice::Again),
    }
}

fn finish(backend: &dyn Backend, wifi: Option<&dyn Wifi>, io: &mut Io) -> Result<(), Stop> {
    say(
        io,
        "The installation is finished. Two steps are left. Both are for the Echo to join your home.",
    );
    if let Some(provider) = wifi {
        let answer = ask(
            io,
            "Set up Wi-Fi by Bluetooth now? The password goes over the air in plain form. Type yes to do it:",
        )?;
        if answer.eq_ignore_ascii_case("yes") {
            wifi_flow(provider, io)?;
        }
    } else {
        say(
            io,
            "This build cannot set up Wi-Fi by Bluetooth. Use the settings of the Echo.",
        );
    }
    if io.tty {
        let answer = ask(
            io,
            "Type SHOW KEY to print the API key for Home Assistant on this terminal:",
        )?;
        if answer == "SHOW KEY" {
            match act(backend, io, Action::Reveal) {
                Ok(Some(key)) => say(io, &format!("API key: {key}")),
                Ok(None) => say(io, "There is no key to show."),
                Err(stop) => show_error(io, &stop),
            }
        }
    } else {
        say(
            io,
            "The API key is shown only on a terminal. Run this tool again on a terminal to see it.",
        );
    }
    Ok(())
}

pub fn wifi_flow(provider: &dyn Wifi, io: &mut Io) -> Result<(), Stop> {
    say(
        io,
        "Hold the action button of the Echo for 5 to 15 seconds, then press it once, briefly.",
    );
    let ssid = ask(io, "Wi-Fi name:")?;
    let password = ask_hidden(io, "Wi-Fi password:")?;
    let mut out = |state: &str| {
        if let Some(name) = state.strip_prefix("device:") {
            eprintln!("Connected to {name}.");
            return;
        }
        let text = match state {
            "authorization" => {
                "Waiting for you. Hold the action button for 5 to 15 seconds, then press it once, briefly."
            }
            "authorized" => "Allowed. Sending the Wi-Fi details.",
            "provisioning" => "The Echo is joining the Wi-Fi.",
            "provisioned" => "The Echo joined the Wi-Fi.",
            _ => "Working.",
        };
        eprintln!("{text}");
    };
    provider.provision(&ssid, &password, &mut out)?;
    say(io, "The Wi-Fi details were accepted.");
    Ok(())
}

pub fn guided(
    backend: &dyn Backend,
    wifi: Option<&dyn Wifi>,
    opts: &Options,
    io: &mut Io,
) -> Result<(), Stop> {
    let mut choice = Choice::Again;
    loop {
        let snap = backend.snapshot();
        let steps = plan(snap.pair);
        if snap.mode == Mode::Rollback {
            return rollback(backend, opts, io);
        }
        if snap.barred {
            say(io, BARRED);
            return rollback(backend, opts, io);
        }
        let Some(def) = steps.get(snap.position) else {
            return Ok(());
        };
        if def.kind == "finish" {
            return finish(backend, wifi, io);
        }
        say(io, "");
        say(
            io,
            &format!(
                "Step {} of {}: {}",
                snap.position + 1,
                steps.len(),
                def.title
            ),
        );
        if let Err(stop) = run_step(backend, opts, io, def, &snap, choice) {
            if stop.code == "E_INPUT" {
                return Err(stop);
            }
            let now = backend.snapshot();
            if now.barred {
                show_error(io, &stop);
                choice = Choice::Again;
                continue;
            }
            choice = retry(io, &stop, &now, def.kind == "leave")?;
        } else {
            choice = Choice::Again;
        }
    }
}

pub fn rollback(backend: &dyn Backend, opts: &Options, io: &mut Io) -> Result<(), Stop> {
    say(
        io,
        "The way back brings the old software back from the backup.",
    );
    let mut choice = Choice::Again;
    loop {
        let snap = backend.snapshot();
        let at = snap.at.clone();
        let outcome = if snap.mode == Mode::Forward {
            let phrase = ask(io, "Type GO BACK to bring the old software back:")?;
            act(
                backend,
                io,
                Action::Rollback {
                    at,
                    input: StepInput {
                        phrase: Some(phrase),
                        ..StepInput::default()
                    },
                },
            )
        } else {
            match snap.rollback {
                Some(Back::Write) => ensure_serial(backend, io, opts).and_then(|()| {
                    act(
                        backend,
                        io,
                        Action::Rollback {
                            at,
                            input: StepInput::default(),
                        },
                    )
                }),
                Some(Back::Leave) => {
                    let off = choice == Choice::Off;
                    let ready = if off { Ok(()) } else { relink(backend, io) };
                    ready.and_then(|()| {
                        act(
                            backend,
                            io,
                            Action::Rollback {
                                at,
                                input: StepInput {
                                    off,
                                    ..StepInput::default()
                                },
                            },
                        )
                    })
                }
                Some(Back::Check) => {
                    say(
                        io,
                        "Cut the power of the Echo for 10 seconds. Then connect it again and wait about two minutes for it to start.",
                    );
                    say(
                        io,
                        "Open an SSH session to the Echo and paste this one line:",
                    );
                    say(io, &format!("  {}", report_command(&snap.nonce)));
                    say(
                        io,
                        "If the old software does not start, type GO BACK to write it again.",
                    );
                    let answer = ask(
                        io,
                        "Type yes if you cut the power for 10 seconds, or GO BACK:",
                    )?;
                    if answer == "GO BACK" {
                        act(
                            backend,
                            io,
                            Action::Rollback {
                                at,
                                input: StepInput {
                                    phrase: Some(answer),
                                    ..StepInput::default()
                                },
                            },
                        )
                    } else if !answer.eq_ignore_ascii_case("yes") {
                        Err(Stop::new("E_CONFIRM", "This step needs a real power cut."))
                    } else {
                        let report = ask(io, "Paste the answer here:")?;
                        act(
                            backend,
                            io,
                            Action::Rollback {
                                at,
                                input: StepInput {
                                    report: Some(report),
                                    cut: true,
                                    ..StepInput::default()
                                },
                            },
                        )
                    }
                }
                Some(Back::Done) | None => {
                    if snap
                        .verified
                        .iter()
                        .any(|line| line.ends_with(crate::core::engine::LEFT))
                    {
                        say(
                            io,
                            "The settings in userdata/opendot were not brought back: the Echo has no first backup any more, and its settings differ from the saved ones. Keep the session folder. The saved settings are in presave/first.tar, or in presave/opendot.tar if there is no such file.",
                        );
                    }
                    say(io, "The way back is finished.");
                    return Ok(());
                }
            }
        };
        if let Err(stop) = outcome {
            if stop.code == "E_INPUT" {
                return Err(stop);
            }
            let now = backend.snapshot();
            choice = retry(io, &stop, &now, now.rollback == Some(Back::Leave))?;
        } else {
            choice = Choice::Again;
        }
    }
}

pub fn status(session: &Path, io: &mut Io) -> Result<(), Stop> {
    let steps = plan(false);
    let value: Option<Value> = fs::read(session.join("session.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let summary = match value {
        None => json!({ "session": "none" }),
        Some(journal) => {
            let position = journal.get("position").and_then(Value::as_u64).unwrap_or(0) as usize;
            json!({
                "session": "present",
                "mode": journal.get("mode").cloned().unwrap_or(Value::Null),
                "rollback": journal.get("rollback").cloned().unwrap_or(Value::Null),
                "position": position,
                "steps": steps.len(),
                "step": steps.get(position).map(|step| step.id.clone()),
                "backup": session.join("backup").join("manifest.json").is_file(),
            })
        }
    };
    say(
        io,
        &serde_json::to_string_pretty(&summary).unwrap_or_default(),
    );
    Ok(())
}

pub fn verify_backup(session: &Path, io: &mut Io) -> Result<(), Stop> {
    let store = Store::open_session(session)?;
    let manifest = backup::verify_backup(&Plan::shipped(), &store, &mut |_, _| {})?;
    say(
        io,
        &format!(
            "The backup is whole: {} parts checked.",
            manifest.parts.len()
        ),
    );
    Ok(())
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn build_id(path: &Path) -> Result<[u8; 8], Stop> {
    let data = fs::read(path).map_err(|error| {
        Stop::new(
            "E_FILE",
            format!("{} cannot be read: {error}", path.display()),
        )
    })?;
    let bad = |text: &str| Stop::new("E_FILE", format!("{}: {text}", path.display()));
    if data.len() < 96 || &data[..4] != b"hsqs" {
        return Err(bad("this is not a SquashFS image"));
    }
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&data[40..48]);
    let used = u64::from_le_bytes(raw).div_ceil(4096).saturating_mul(4096);
    let used = usize::try_from(used).map_err(|_| bad("the image is too large"))?;
    if used > data.len() {
        return Err(bad("the image is cut off"));
    }
    if used == 0 {
        return Err(bad("the image is empty"));
    }
    if data[used..].iter().any(|byte| *byte != 0xff) {
        return Err(bad("the image has data after its end"));
    }
    let digest = Sha256::digest(&data[..used]);
    let mut id = [0u8; 8];
    id.copy_from_slice(&digest[..8]);
    Ok(id)
}

const LEB: usize = 258_048;

pub fn record(args: &RecordArgs, io: &mut Io) -> Result<(), Stop> {
    if args.seq == 0 || args.seq > 0xFFFF_FFFE {
        return Err(Stop::new(
            "E_ARGS",
            "The sequence number must be from 1 to 4294967294.",
        ));
    }
    let active_a = args.active == 'a';
    let mut flags = 4u8;
    let mut build_a = [0u8; 8];
    let mut build_b = [0u8; 8];
    for (label, file, slot_flag, build) in [
        ("a", &args.system_a, 1u8, &mut build_a),
        ("b", &args.system_b, 2u8, &mut build_b),
    ] {
        if let Some(path) = file {
            *build = build_id(path)?;
            flags |= slot_flag;
        } else if (label == "a") == active_a {
            return Err(Stop::new(
                "E_ARGS",
                "The active slot must be bootable, so give its system image.",
            ));
        }
    }
    let mut body = Vec::with_capacity(64);
    body.extend_from_slice(&0x5242_444Fu32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&64u16.to_le_bytes());
    body.extend_from_slice(&args.seq.to_le_bytes());
    body.push(if active_a { 0 } else { 1 });
    body.push(flags);
    body.push(3);
    body.push(0);
    body.extend_from_slice(&0u64.to_le_bytes());
    body.extend_from_slice(&build_a);
    body.extend_from_slice(&build_b);
    body.extend_from_slice(&[0u8; 20]);
    body.extend_from_slice(&crc32(&body).to_le_bytes());
    let mut leb = body.clone();
    leb.resize(LEB, 0xff);
    let mut image = leb.clone();
    image.extend_from_slice(&leb);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode_0600()
        .open(&args.out)
        .map_err(|error| {
            Stop::new(
                "E_FILE",
                format!("{} cannot be created: {error}", args.out.display()),
            )
        })?;
    file.write_all(&image)
        .map_err(|error| Stop::new("E_FILE", error.to_string()))?;
    let hash: String = Sha256::digest(&image)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let hex = |id: &[u8; 8]| {
        id.iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let slots = match (args.system_a.is_some(), args.system_b.is_some()) {
        (true, true) => "ab",
        (true, false) => "a",
        _ => "b",
    };
    say(
        io,
        &format!(
            "sequence {}, active {}, bootable {}",
            args.seq, args.active, slots
        ),
    );
    if args.system_a.is_some() {
        say(io, &format!("build a {}", hex(&build_a)));
    }
    if args.system_b.is_some() {
        say(io, &format!("build b {}", hex(&build_b)));
    }
    say(io, &format!("{hash}  {}", args.out.display()));
    Ok(())
}

trait Mode0600 {
    fn mode_0600(&mut self) -> &mut Self;
}

impl Mode0600 for fs::OpenOptions {
    fn mode_0600(&mut self) -> &mut Self {
        std::os::unix::fs::OpenOptionsExt::mode(self, 0o600)
    }
}
