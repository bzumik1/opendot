#[cfg(not(test))]
#[macro_use]
mod log;
#[cfg(feature = "announce")]
mod announce;
mod api;
#[cfg(feature = "simulated-output")]
mod console;
#[cfg(feature = "announce")]
mod http_source;
mod mdns;
mod noise;
#[cfg(feature = "simulated-output")]
mod output;
#[cfg(feature = "simulated-peripherals")]
mod panel;
#[cfg(feature = "simulated-output")]
mod pcm;
mod proto;
mod sensors;
mod stop;
mod voice;
#[cfg(feature = "simulated-voice-input")]
mod voice_input;
#[cfg(feature = "announce")]
mod wav;

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, BufRead},
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
    thread,
    time::Duration,
};

const MDNS_RETRY: Duration = Duration::from_secs(30);
const USAGE: &str = "Usage: opendot-agent status\n       opendot-agent serve [--listen ADDR] [--name NAME] [--interface IFACE | --mac MAC] [--encryption-key-file PATH]\n                            [--mdns IFACE [--mdns-listen ADDR]] [--voice synthetic] [--sensors SYSFS]";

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

fn voice_source(name: &str) -> Result<(Arc<voice::Voice>, Console), String> {
    if name == "synthetic" {
        return Ok(synthetic_voice());
    }
    #[cfg(feature = "simulated-voice-input")]
    if let Some(profile) = voice_input::profile(name) {
        return voice_input::simulated(profile);
    }
    Err(format!("unknown voice source {name:?}: use synthetic"))
}

#[cfg(feature = "announce")]
fn announcer(
    source: http_source::Origin,
    capture: Option<&std::path::Path>,
    output: Arc<output::Output>,
    voice: Option<Arc<voice::Voice>>,
) -> Result<Arc<announce::Player>, String> {
    let sink = announce::SoftwareSink::default();
    let sink: announce::Device = match capture {
        Some(path) => Box::new(announce::Capture::create(sink, path)?),
        None => Box::new(sink),
    };
    let input = voice.clone();
    let player = Arc::new(announce::Player::new(
        source,
        http_source::Limits::default(),
        sink,
        output,
        Box::new(move || input.as_ref().is_some_and(|voice| voice.listening())),
    ));
    if let Some(voice) = voice {
        let player = Arc::clone(&player);
        if !voice.on_start(move || player.interrupt()) {
            return Err("the voice satellite already stops another output".into());
        }
    }
    eprintln!("announce: playing from one approved loopback source, software output only");
    Ok(player)
}

#[cfg(feature = "simulated-output")]
fn ignore(input: &mut dyn BufRead) {
    let _ = io::copy(input, &mut io::sink());
}

fn serve(args: &[OsString]) -> Result<(), String> {
    let signals = stop::Signals::block().map_err(|e| format!("cannot block signals: {e}"))?;
    let mut listen = api::DEFAULT_LISTEN.to_string();
    let mut name = None;
    let mut interface = None;
    let mut mac = None;
    let mut key_file = None;
    let mut voice = None;
    let mut mdns_interface = None;
    let mut mdns_listen = None;
    let mut sensors = None;
    #[cfg(feature = "simulated-peripherals")]
    let mut peripherals = None;
    #[cfg(feature = "simulated-output")]
    let mut output = None;
    #[cfg(feature = "announce")]
    let (mut announce_source, mut announce_capture) = (None, None);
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
            "--voice" => voice = Some((voice_source(&value)?, value)),
            "--sensors" => sensors = Some(PathBuf::from(value)),
            #[cfg(feature = "simulated-peripherals")]
            "--peripherals" => {
                peripherals = Some(panel::profile(&value).ok_or(format!(
                    "unknown peripherals {value:?}: use {}",
                    panel::PROFILES
                ))?);
            }
            "--mdns" => mdns_interface = Some(value),
            "--mdns-listen" => mdns_listen = Some(value),
            #[cfg(feature = "simulated-output")]
            "--output" if value == "simulated" => {
                output = Some(Arc::new(output::Output::default()));
            }
            #[cfg(feature = "simulated-output")]
            "--output" => return Err(format!("unknown output {value:?}: use simulated")),
            #[cfg(feature = "announce")]
            "--announce-source" => announce_source = Some(http_source::Origin::parse(&value)?),
            #[cfg(feature = "announce")]
            "--announce-capture" => announce_capture = Some(PathBuf::from(value)),
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    let listen: SocketAddr = listen
        .parse()
        .map_err(|_| format!("invalid listen address {listen:?}"))?;
    let mdns_listen = match (&mdns_interface, mdns_listen) {
        (None, Some(_)) => return Err("--mdns-listen needs --mdns".into()),
        (None, None) => None,
        (Some(_), text) => {
            let text = text.unwrap_or_else(|| mdns::DEFAULT_LISTEN.into());
            let addr: SocketAddr = text
                .parse()
                .map_err(|_| format!("invalid mDNS listen address {text:?}"))?;
            if key_file.is_none() {
                return Err(
                    "--mdns advertises the API on the network and needs --encryption-key-file"
                        .into(),
                );
            }
            if listen.ip().is_loopback() && !addr.ip().is_loopback() {
                return Err(format!(
                    "--mdns would advertise {listen}, which only this host can reach"
                ));
            }
            Some(addr)
        }
    };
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
        (None, _) => None,
        (Some(profile), Some(((voice, _), source))) if panel::allows(source) => {
            let output = output.clone().unwrap_or_default();
            Some(panel::Panel::new(profile, Arc::clone(voice), output)?)
        }
        (Some(_), _) => return Err("--peripherals needs a simulated --voice".into()),
    };
    let (voice, console) = voice.map(|(source, _)| source).unzip();
    let stopping = voice.clone();
    config.voice = voice;
    #[cfg(feature = "simulated-output")]
    {
        config.output = output.clone();
    }
    #[cfg(feature = "announce")]
    let mut announcing = None;
    #[cfg(feature = "announce")]
    if announce_source.is_some() || announce_capture.is_some() {
        let source = announce_source.ok_or("--announce-capture needs --announce-source")?;
        let output = output
            .clone()
            .ok_or("--announce-source needs --output simulated")?;
        if config.encryption.is_none() {
            return Err(api::OUTPUT_NEEDS_KEY.into());
        }
        let capture = announce_capture.as_deref();
        let player = announcer(source, capture, output, config.voice.clone())?;
        announcing = Some(Arc::clone(&player));
        config.player = Some(player);
    }
    if let Some(root) = sensors {
        config.sensors = Some(sensors::Sensors::start(root, sensors::TIMING)?);
    }
    let mode = if config.encryption.is_some() {
        "Noise encryption"
    } else {
        "plaintext"
    };
    let server = api::Server::bind(listen, config)?;
    signals
        .watch(stopping, move || {
            #[cfg(feature = "announce")]
            if let Some(player) = announcing {
                player.close();
            }
        })
        .map_err(|e| format!("cannot wait for signals: {e}"))?;
    let bound = server.local_addr().map_err(|e| e.to_string())?;
    if let (Some(interface), Some(addr)) = (mdns_interface, mdns_listen) {
        let advert = mdns::Advert::new(&identity, bound.port());
        eprintln!(
            "advertising {} over mDNS on {interface} ({addr})",
            advert.instance()
        );
        thread::Builder::new()
            .name("mdns".into())
            .spawn(move || {
                loop {
                    let watched = interface.clone();
                    match mdns::Responder::bind(
                        addr,
                        advert.clone(),
                        Box::new(move || mdns::interface_network(&watched)),
                    ) {
                        Ok(responder) => responder.run(),
                        Err(e) => {
                            eprintln!("mDNS: {e}; trying again in 30 s");
                            thread::sleep(MDNS_RETRY);
                        }
                    }
                }
            })
            .map_err(|e| format!("cannot start the mDNS thread: {e}"))?;
    }
    eprintln!(
        "serving the ESPHome native API as {} on {bound} with {mode}",
        identity.name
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
        thread::Builder::new()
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
    fn mdns_needs_a_key_and_a_reachable_api() {
        let run = |args: &[&str]| {
            let mut all: Vec<OsString> = vec!["--mac".into(), "02:00:00:00:00:01".into()];
            all.extend(args.iter().map(OsString::from));
            serve(&all).unwrap_err()
        };
        assert!(run(&["--mdns-listen", "127.0.0.1:5353"]).contains("needs --mdns"));
        assert!(run(&["--mdns", "wlan0"]).contains("needs --encryption-key-file"));
        assert!(
            run(&["--mdns", "wlan0", "--encryption-key-file", "/nonexistent"])
                .contains("only this host can reach")
        );
        assert!(
            run(&["--mdns", "wlan0", "--mdns-listen", "nowhere"])
                .contains("invalid mDNS listen address")
        );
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

    #[cfg(not(feature = "announce"))]
    #[test]
    fn a_build_without_the_feature_has_no_announcements() {
        for option in ["--announce-source", "--announce-capture"] {
            assert_eq!(refusal(&[option, "x"]), format!("unknown option {option}"));
        }
    }

    #[cfg(feature = "announce")]
    #[test]
    fn announcements_need_an_approved_source_and_a_simulated_output() {
        let source = "http://127.0.0.1:8000/announce/";
        let refused = refusal(&["--announce-source", "http://example.com:80/token/"]);
        assert!(!refused.contains("example") && !refused.contains("token"));
        let device = ["--mac", "02:00:00:00:00:01"];
        assert_eq!(
            refusal(&[&device[..], &["--announce-source", source]].concat()),
            "--announce-source needs --output simulated"
        );
        assert_eq!(
            refusal(&[&device[..], &["--announce-capture", "/nowhere/x"]].concat()),
            "--announce-capture needs --announce-source"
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
    }
}
