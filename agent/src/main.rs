use std::{env, fs, process::ExitCode};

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

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 1 || args[0] != "status" {
        eprintln!("Usage: opendot-agent status");
        return ExitCode::from(2);
    }
    let mem = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let uptime = fs::read_to_string("/proc/uptime").unwrap_or_default();
    println!("{}", report(&mem, &uptime));
    ExitCode::SUCCESS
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
