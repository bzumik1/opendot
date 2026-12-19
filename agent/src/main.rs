#[cfg(not(test))]
#[macro_use]
mod log;
mod api;
mod mdns;
mod noise;
mod proto;
mod stop;
mod voice;

use std::{
    env, ffi::OsString, fs, net::SocketAddr, path::PathBuf, process::ExitCode, sync::Arc, thread,
    time::Duration,
};

const MDNS_RETRY: Duration = Duration::from_secs(30);
const USAGE: &str = "Usage: opendot-agent status\n       opendot-agent serve [--listen ADDR] [--name NAME] [--interface IFACE | --mac MAC] [--encryption-key-file PATH]\n                            [--mdns IFACE [--mdns-listen ADDR]] [--voice synthetic]";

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
            "--voice" if value == "synthetic" => {
                voice = Some(Arc::new(voice::Voice::synthetic()));
            }
            "--voice" => return Err(format!("unknown voice source {value:?}: use synthetic")),
            "--mdns" => mdns_interface = Some(value),
            "--mdns-listen" => mdns_listen = Some(value),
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
    config.voice = voice.clone();
    let mode = if config.encryption.is_some() {
        "Noise encryption"
    } else {
        "plaintext"
    };
    let server = api::Server::bind(listen, config)?;
    signals
        .watch(voice.clone())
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
    if let Some(voice) = voice {
        eprintln!(
            "voice: synthetic source, no microphone; commands on stdin: {}",
            voice::COMMANDS
        );
        std::thread::Builder::new()
            .name("voice".into())
            .spawn(move || voice::console(&voice, &mut std::io::stdin().lock()))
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
}
