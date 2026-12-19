mod api;
#[cfg(feature = "simulated-output")]
mod console;
#[cfg(feature = "simulated-peripherals")]
mod diagnostics;
#[cfg(feature = "simulated-peripherals")]
mod history;
mod noise;
#[cfg(feature = "simulated-output")]
mod output;
#[cfg(feature = "simulated-peripherals")]
mod panel;
#[cfg(feature = "simulated-output")]
mod pcm;
mod proto;
mod voice;
#[cfg(feature = "simulated-voice-input")]
mod voice_input;
#[cfg(feature = "simulated-voice-input")]
mod wake;

#[cfg(feature = "simulated-peripherals")]
use opendot_peripherals::health::Health;
#[cfg(feature = "simulated-peripherals")]
use std::time::Instant;
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, BufRead},
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
};

const USAGE: &str = "Usage: opendot-agent status\n       opendot-agent serve [--listen ADDR] [--name NAME] [--interface IFACE | --mac MAC] [--encryption-key-file PATH] [--voice synthetic]";

fn memory_kib(input: &str, key: &str) -> Option<u64> {
    input.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name != key {
            return None;
        }
        value.trim().strip_suffix(" kB")?.trim().parse().ok()
    })
}

fn uptime_secs(input: &str) -> Option<u64> {
    let seconds = input.split_whitespace().next()?;
    let (whole, fraction) = seconds.split_once('.')?;
    if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    whole.parse().ok()
}

fn json_number(value: Option<u64>) -> String {
    value.map_or_else(|| "null".into(), |n| n.to_string())
}

fn report(mem: &str, uptime: &str) -> String {
    format!(
        r#"{{"version":"{}","os":"{}","arch":"{}","uptime_s":{},"mem_total_kib":{},"mem_available_kib":{}}}"#,
        env!("CARGO_PKG_VERSION"),
        env::consts::OS,
        env::consts::ARCH,
        json_number(uptime_secs(uptime)),
        json_number(memory_kib(mem, "MemTotal")),
        json_number(memory_kib(mem, "MemAvailable"))
    )
}

fn read_uptime() -> Option<u64> {
    uptime_secs(&fs::read_to_string("/proc/uptime").ok()?)
}

type Console = Box<dyn FnOnce(&mut dyn BufRead) + Send>;

fn synthetic_voice() -> (Arc<voice::Voice>, Console) {
    let voice = Arc::new(voice::Voice::synthetic());
    let console = Arc::clone(&voice);
    let run = move |input: &mut dyn BufRead| {
        eprintln!(
            "voice: synthetic source, no microphone; commands on stdin: {}",
            voice::COMMANDS
        );
        voice::console(&console, input);
    };
    (voice, Box::new(run))
}

#[derive(Default)]
struct Options {
    wake_word: Option<PathBuf>,
    speech: Vec<PathBuf>,
}

fn voice_source(name: &str, options: &Options) -> Result<(Arc<voice::Voice>, Console), String> {
    #[cfg(feature = "simulated-voice-input")]
    if let Some(profile) = voice_input::profile(name) {
        return voice_input::simulated(profile, options);
    }
    if options.wake_word.is_some() || !options.speech.is_empty() {
        return Err("--wake-word and --simulated-speech need --voice simulated-ul9".into());
    }
    if name == "synthetic" {
        return Ok(synthetic_voice());
    }
    Err(format!("unknown voice source {name:?}: use synthetic"))
}

#[cfg(feature = "simulated-output")]
fn ignore(input: &mut dyn BufRead) {
    let _ = io::copy(input, &mut io::sink());
}

fn serve(args: &[OsString]) -> Result<(), String> {
    let mut listen = api::DEFAULT_LISTEN.to_string();
    let mut name = None;
    let mut interface = None;
    let mut mac = None;
    let mut key_file = None;
    let mut voice = None;
    let mut options = Options::default();
    #[cfg(feature = "simulated-peripherals")]
    let mut peripherals = None;
    #[cfg(feature = "simulated-peripherals")]
    let mut ring_history = None;
    #[cfg(feature = "simulated-output")]
    let mut output = None;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let flag = flag.to_str().ok_or("arguments must be UTF-8")?;
        let value = args
            .next()
            .and_then(|v| v.to_str())
            .ok_or(format!("{flag} needs a UTF-8 value"))?
            .to_string();
        match flag {
            "--listen" => listen = value,
            "--name" => name = Some(value),
            "--interface" => interface = Some(value),
            "--mac" => mac = Some(value),
            "--encryption-key-file" => key_file = Some(PathBuf::from(value)),
            "--voice" => voice = Some(value),
            "--wake-word" => options.wake_word = Some(PathBuf::from(value)),
            "--simulated-speech" => options.speech.push(PathBuf::from(value)),
            #[cfg(feature = "simulated-peripherals")]
            "--peripherals" => {
                peripherals = Some(panel::profile(&value).ok_or(format!(
                    "unknown peripherals {value:?}: use {}",
                    panel::PROFILES
                ))?);
            }
            #[cfg(feature = "simulated-peripherals")]
            "--ring-history" => ring_history = Some(PathBuf::from(value)),
            #[cfg(feature = "simulated-output")]
            "--output" if value == "simulated" => {
                output = Some(Arc::new(output::Output::default()));
            }
            #[cfg(feature = "simulated-output")]
            "--output" => return Err(format!("unknown output {value:?}: use simulated")),
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    let voice = match voice.as_deref() {
        None if options.wake_word.is_some() || !options.speech.is_empty() => {
            return Err("--wake-word and --simulated-speech need --voice".into());
        }
        None => None,
        Some(name) => Some((voice_source(name, &options)?, name)),
    };
    let listen: SocketAddr = listen
        .parse()
        .map_err(|_| format!("invalid listen address {listen:?}"))?;
    let mac = match (mac, interface) {
        (Some(_), Some(_)) => return Err("use --interface or --mac, not both".into()),
        (Some(text), None) => api::Mac::parse(&text).ok_or(format!("invalid MAC {text:?}"))?,
        (None, interface) => {
            api::Mac::from_interface(interface.as_deref().unwrap_or(api::DEFAULT_INTERFACE))?
        }
    };
    let identity = api::Identity::new(name, mac)?;
    let mut config = api::Config::new(identity.clone(), Arc::new(read_uptime));
    if let Some(path) = key_file {
        config.encryption = Some(Arc::new(noise::NoiseKey::load(&path, &identity.mac)?));
    }
    #[cfg(feature = "simulated-peripherals")]
    let panel = match (peripherals, &voice) {
        (None, _) if ring_history.is_some() => {
            return Err("--ring-history needs --peripherals".into());
        }
        (None, _) => None,
        (Some(profile), Some(((voice, _), source))) if panel::allows(source) => {
            let directory = ring_history
                .as_deref()
                .ok_or("--peripherals needs --ring-history DIRECTORY")?;
            let (store, history) = history::Store::open(directory)?;
            let output = output.clone().unwrap_or_default();
            let diagnostics = Arc::new(diagnostics::Diagnostics::default());
            config.diagnostics = Some(Arc::clone(&diagnostics));
            Some(panel::Panel::new(
                profile,
                Arc::clone(voice),
                output,
                diagnostics,
                Health::restore(&history, Instant::now()),
                store,
            )?)
        }
        (Some(_), _) => return Err("--peripherals needs a simulated --voice".into()),
    };
    let (voice, console) = voice.map(|(source, _)| source).unzip();
    config.voice = voice;
    #[cfg(feature = "simulated-output")]
    {
        config.output = output.clone();
    }
    let mode = if config.encryption.is_some() {
        "Noise encryption"
    } else {
        "plaintext"
    };
    let server = api::Server::bind(listen, config)?;
    eprintln!(
        "serving the ESPHome native API as {} on {} with {mode}",
        identity.name,
        server.local_addr().map_err(|e| e.to_string())?
    );
    #[cfg(feature = "simulated-peripherals")]
    let console = match (console, panel) {
        (Some(console), Some(panel)) => Some(panel.run(console)?),
        (console, _) => console,
    };
    #[cfg(feature = "simulated-output")]
    let console = match output {
        Some(output) => Some(output::console(
            output,
            console.unwrap_or_else(|| Box::new(ignore)),
        )),
        None => console,
    };
    if let Some(console) = console {
        std::thread::Builder::new()
            .name("voice".into())
            .spawn(move || console(&mut io::stdin().lock()))
            .map_err(|e| format!("cannot start the voice console: {e}"))?;
    }
    server.run()
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.first().and_then(|a| a.to_str()) {
        Some("status") if args.len() == 1 => {
            let mem = fs::read_to_string("/proc/meminfo").unwrap_or_default();
            let uptime = fs::read_to_string("/proc/uptime").unwrap_or_default();
            println!("{}", report(&mem, &uptime));
            ExitCode::SUCCESS
        }
        Some("serve") => match serve(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("opendot-agent: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linux_snapshot() {
        let mem = "MemFree:  12 kB\nMemTotal:  512000 kB\nMemAvailable:  123456 kB\n";
        assert_eq!(memory_kib(mem, "MemTotal"), Some(512000));
        assert_eq!(memory_kib(mem, "MemAvailable"), Some(123456));
        assert_eq!(uptime_secs("123.45 452.31\n"), Some(123));
    }
    #[test]
    fn unavailable_metrics_are_not_zero() {
        assert!(
            report("", "")
                .ends_with(r#""uptime_s":null,"mem_total_kib":null,"mem_available_kib":null}"#)
        );
        assert_eq!(json_number(Some(0)), "0");
    }
    #[test]
    fn invalid_input() {
        assert_eq!(memory_kib("MemTotal: 100 MB", "MemTotal"), None);
        assert_eq!(uptime_secs("42.bad"), None);
    }

    fn refusal(args: &[&str]) -> String {
        let args: Vec<_> = args.iter().map(OsString::from).collect();
        serve(&args).unwrap_err()
    }

    #[test]
    fn no_build_opens_a_live_input() {
        for name in [
            "live",
            "ul9",
            "mic",
            "hw:0,0",
            "simulated",
            "simulated-ul9:live",
            "live-ul9",
            "/dev/snd/pcmC0D0c",
            "/dev/input/event0",
        ] {
            let refused = refusal(&["--voice", name]);
            assert!(refused.starts_with("unknown voice source"), "{refused}");
        }
    }

    #[cfg(not(feature = "simulated-peripherals"))]
    #[test]
    fn the_default_build_has_no_peripherals() {
        assert_eq!(
            refusal(&["--peripherals", "simulated-lp5036:20"]),
            "unknown option --peripherals"
        );
    }

    #[cfg(not(feature = "simulated-output"))]
    #[test]
    fn the_default_build_has_no_output() {
        assert_eq!(
            refusal(&["--output", "simulated"]),
            "unknown option --output"
        );
    }

    #[cfg(feature = "simulated-output")]
    #[test]
    fn the_output_is_simulated_and_needs_a_key() {
        for name in ["", "live", "hw:0,0", "/dev/snd/pcmC0D0p", "simulated:1"] {
            let refused = refusal(&["--output", name]);
            assert!(refused.starts_with("unknown output"), "{refused}");
        }
        assert_eq!(
            refusal(&["--mac", "02:00:00:00:00:01", "--output", "simulated"]),
            "refusing --output without --encryption-key-file"
        );
    }

    #[cfg(feature = "simulated-peripherals")]
    #[test]
    fn peripherals_are_simulated_and_need_a_simulated_voice() {
        let refused = refusal(&["--peripherals", "lp5036:20"]);
        assert!(refused.starts_with("unknown peripherals"), "{refused}");
        assert_eq!(
            refusal(&[
                "--mac",
                "02:00:00:00:00:01",
                "--peripherals",
                "simulated-lp5036:20"
            ]),
            "--peripherals needs a simulated --voice"
        );
        let simulated = [
            "--mac",
            "02:00:00:00:00:01",
            "--voice",
            "synthetic",
            "--peripherals",
            "simulated-lp5036:20",
        ];
        assert_eq!(
            refusal(&simulated),
            "--peripherals needs --ring-history DIRECTORY"
        );
        let refused = refusal(&[&simulated[..], &["--ring-history", "/proc/self"]].concat());
        assert!(refused.contains("--ring-history /proc/self"), "{refused}");
        assert_eq!(
            refusal(&["--mac", "02:00:00:00:00:01", "--ring-history", "/dev/shm"]),
            "--ring-history needs --peripherals"
        );
    }
}
