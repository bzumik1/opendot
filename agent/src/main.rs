#[cfg(feature = "announce")]
mod announce;
mod api;
#[cfg(feature = "announce")]
mod http_source;
#[cfg(feature = "announce")]
mod media_player;
mod noise;
mod proto;
#[cfg(feature = "announce")]
mod wav;

use std::{env, ffi::OsString, fs, net::SocketAddr, path::PathBuf, process::ExitCode, sync::Arc};

const USAGE: &str = "Usage: opendot-agent status\n       opendot-agent serve [--listen ADDR] [--name NAME] [--interface IFACE | --mac MAC] [--encryption-key-file PATH]";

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
    let mut listen = api::DEFAULT_LISTEN.to_string();
    let mut name = None;
    let mut interface = None;
    let mut mac = None;
    let mut key_file = None;
    #[cfg(feature = "announce")]
    let mut announce_source = None;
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
            #[cfg(feature = "announce")]
            "--announce-source" => announce_source = Some(http_source::Origin::parse(&value)?),
            _ => return Err(format!("unknown option {flag}")),
        }
    }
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
    #[cfg(feature = "announce")]
    if let Some(origin) = announce_source {
        config.media = Some(Arc::new(announce::Player::new(
            origin,
            http_source::Limits::default(),
            announce::SoftwareSink::factory(),
        )));
        eprintln!("announcements enabled from the approved loopback source, software output only");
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
}
