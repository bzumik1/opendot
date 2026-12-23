// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    Failure, Finding, Level, Outcome, System,
    args::Args,
    has_problem, printable,
    transport::{self, PROBE, Source},
    unhex,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const KEYS: [&str; 24] = [
    "agent",
    "board",
    "boot.boot-reason",
    "boot.el",
    "boot.fail-count",
    "boot.fit-sha256",
    "boot.record-seq",
    "boot.slot",
    "boot.trial",
    "boot.uboot",
    "guard",
    "i2c",
    "inventory",
    "kernel",
    "key",
    "log.microphone",
    "log.ring",
    "reachable",
    "service",
    "system.bytes",
    "system.sha256",
    "system.slot",
    "system.slot-policy",
    "wifi",
];

pub struct Fields(BTreeMap<String, String>);

impl Fields {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = BTreeMap::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            if !KEYS.contains(&key) {
                return Err(format!("the report has an unknown line: {line:.60}"));
            }
            if out
                .insert(key.to_owned(), value.trim().to_owned())
                .is_some()
            {
                return Err(format!("the report has {key} twice"));
            }
        }
        Ok(Self(out))
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    fn string(&self, key: &str) -> Result<Option<String>, String> {
        let Some(value) = self.get(key) else {
            return Ok(None);
        };
        unhex(value)
            .and_then(|b| {
                let text = b.strip_suffix(&[0])?;
                let good = !text.is_empty() && text.iter().all(|c| (0x20..0x7f).contains(c));
                good.then(|| String::from_utf8_lossy(text).into_owned())
            })
            .map(Some)
            .ok_or_else(|| format!("{key} is malformed"))
    }

    fn cell(&self, key: &str) -> Result<Option<u32>, String> {
        let Some(value) = self.get(key) else {
            return Ok(None);
        };
        unhex(value)
            .and_then(|b| b.try_into().ok())
            .map(|b| Some(u32::from_be_bytes(b)))
            .ok_or_else(|| format!("{key} is malformed"))
    }
}

pub struct Reason {
    pub name: &'static str,
    pub level: Level,
    pub meaning: &'static str,
    pub fix: Option<&'static str>,
}

pub const REASONS: [Reason; 10] = [
    Reason {
        name: "normal",
        level: Level::Ok,
        meaning: "a normal start of the committed slot",
        fix: None,
    },
    Reason {
        name: "trial",
        level: Level::Info,
        meaning: "a one-time trial of the other slot",
        fix: Some(
            "Leave the power on. The trial needs a contact from outside within 300 s and a commit within 900 s, or the Echo returns to the old slot by itself",
        ),
    },
    Reason {
        name: "key",
        level: Level::Info,
        meaning: "a one-time trial that was asked for with Volume Up",
        fix: Some(
            "Save a report now: without a contact from outside this start ends after about 5 minutes, and it can never become permanent",
        ),
    },
    Reason {
        name: "trial-failed",
        level: Level::Warning,
        meaning: "the last trial was not committed, so the Echo went back to its old system",
        fix: Some("The Echo is fine. Find out why the new build failed before you allow it again"),
    },
    Reason {
        name: "trial-load-failed",
        level: Level::Warning,
        meaning: "the slot of the last trial could not be loaded, so the Echo went back",
        fix: Some("The Echo is fine. Install a build again into the other slot"),
    },
    Reason {
        name: "fallback",
        level: Level::Warning,
        meaning: "the committed slot failed too often, so the other slot was started",
        fix: Some(
            "Save a diagnostics report. Updates are refused until the running slot is adopted, and Home Assistant has no action for that",
        ),
    },
    Reason {
        name: "fallback-load-failed",
        level: Level::Problem,
        meaning: "the committed slot could not be loaded, so the other slot was started",
        fix: Some(
            "Do not cut the power needlessly: one good slot is left. Updates are refused in this state",
        ),
    },
    Reason {
        name: "manual",
        level: Level::Warning,
        meaning: "the slot was chosen by hand in the boot loader",
        fix: Some("Restart the Echo without holding a button; updates are refused in this state"),
    },
    Reason {
        name: "both-failing",
        level: Level::Problem,
        meaning: "both slots have failed too often",
        fix: Some(
            "Updates are refused in this state. Save a diagnostics report; the repair needs USB",
        ),
    },
    Reason {
        name: "no-record",
        level: Level::Warning,
        meaning: "the boot loader found no valid slot record and started slot A",
        fix: Some("Updates are refused until a first record is written over USB"),
    },
];

struct Boot {
    slot: Option<char>,
    committed: bool,
    json: Value,
    line: String,
}

fn identify(fields: &Fields, findings: &mut Vec<Finding>) -> bool {
    let board = fields.get("board");
    let known = board.is_some_and(|b| b.split_whitespace().any(|w| w == "amazon,cannoli"));
    if !known {
        let message = board.map_or_else(
            || "the report does not name a board, so it may not come from an Echo".into(),
            |b| format!("this is no Echo Dot 5 (cannoli); the board is {b}"),
        );
        findings.push(
            Finding::new(Level::Problem, "device", message)
                .fix("Check the address, the port or the file"),
        );
    }
    known
}

fn boot(fields: &Fields, findings: &mut Vec<Finding>) -> Boot {
    let absent = Boot {
        slot: None,
        committed: false,
        json: Value::Null,
        line: "unknown".into(),
    };
    if !fields.0.keys().any(|k| k.starts_with("boot.")) {
        findings.push(
            Finding::new(
                Level::Warning,
                "boot",
                "the boot loader left no OpenDot information, so slot and trial are unknown",
            )
            .fix("This is normal for a RAM test, for the stock boot loader and for other systems"),
        );
        return absent;
    }
    let read = || -> Result<_, String> {
        let need = |key: &str| format!("{key} is missing");
        let slot = match fields.string("boot.slot")?.as_deref() {
            Some("a") => 'a',
            Some("b") => 'b',
            Some(_) => return Err("boot.slot is neither a nor b".into()),
            None => return Err(need("boot.slot")),
        };
        let name = fields
            .string("boot.boot-reason")?
            .ok_or_else(|| need("boot.boot-reason"))?;
        let reason = REASONS
            .iter()
            .find(|r| r.name == name)
            .ok_or_else(|| format!("boot.boot-reason is unknown: {name}"))?;
        let trial = match fields.cell("boot.trial")? {
            Some(n @ (0 | 1)) => n == 1,
            Some(_) => return Err("boot.trial is neither 0 nor 1".into()),
            None => return Err(need("boot.trial")),
        };
        if trial != ["trial", "key"].contains(&reason.name) {
            return Err("boot.trial does not match boot.boot-reason".into());
        }
        let failures = fields.cell("boot.fail-count")?;
        if failures.is_some_and(|n| n > 15) {
            return Err("boot.fail-count is out of range".into());
        }
        let sequence = fields.cell("boot.record-seq")?;
        if reason.name == "no-record" && sequence.is_some_and(|n| n != 0) {
            return Err("boot.record-seq is set although there is no record".into());
        }
        let fit = fields.get("boot.fit-sha256");
        if fit.is_some_and(|f| unhex(f).is_none_or(|b| b.len() != 32)) {
            return Err("boot.fit-sha256 is malformed".into());
        }
        let uboot = fields.string("boot.uboot")?;
        let el = fields.cell("boot.el")?;
        Ok((slot, reason, trial, failures, sequence, fit, uboot, el))
    };
    let (slot, reason, trial, failures, sequence, fit, uboot, el) = match read() {
        Ok(all) => all,
        Err(message) => {
            findings.push(
                Finding::new(Level::Problem, "boot", message)
                    .fix("The report is damaged or the boot loader is not OpenDot's"),
            );
            return absent;
        }
    };
    let mut finding = Finding::new(
        reason.level,
        "boot",
        format!("slot {}: {}", slot.to_ascii_uppercase(), reason.meaning),
    );
    if let Some(fix) = reason.fix {
        finding = finding.fix(fix);
    }
    findings.push(finding);
    if let Some(n) = failures.filter(|n| *n > 0) {
        findings.push(Finding::new(
            Level::Warning,
            "fail-count",
            format!("the boot loader counted {n} failed starts"),
        ));
    }
    if fit.is_none() {
        findings.push(
            Finding::new(
                Level::Warning,
                "fit-digest",
                "this boot loader does not say which FIT it started, so no update can be committed",
            )
            .fix("A newer boot loader is part of the USB session"),
        );
    }
    let count = failures.map_or_else(|| "unknown".into(), |n| n.to_string());
    Boot {
        slot: Some(slot),
        committed: ["normal", "trial-failed", "trial-load-failed"].contains(&reason.name),
        line: format!(
            "slot {}, {}, failed starts: {count}",
            slot.to_ascii_uppercase(),
            reason.name
        ),
        json: json!({
            "slot": slot.to_string(),
            "reason": reason.name,
            "trial": trial,
            "fail_count": failures,
            "record_seq": sequence,
            "uboot": uboot,
            "exception_level": el,
            "fit_sha256": fit,
        }),
    }
}

fn guard(fields: &Fields, boot: &Boot, findings: &mut Vec<Finding>) {
    let Some(allowed) = fields.get("guard") else {
        findings.push(Finding::new(
            Level::Info,
            "guard",
            "this kernel has no UBI write guard; images without it keep the flash read-only instead",
        ));
        return;
    };
    let slots = match (boot.slot, boot.committed) {
        (Some('a'), true) => "cache boot_b system_b",
        (Some('b'), true) => "cache boot_a system_a",
        (Some(_), _) => "cache",
        (None, _) => "none",
    };
    findings.push(if allowed == slots {
        Finding::new(
            Level::Ok,
            "guard",
            format!("the write guard fits this start; it allows: {allowed}"),
        )
    } else if ["none", "cache"].contains(&allowed) && boot.slot.is_some() {
        Finding::new(
            Level::Warning,
            "guard",
            format!("the write guard allows less than this start should: {allowed}"),
        )
        .fix("Updates cannot work in this state; restart the Echo and look again")
    } else if boot.committed && allowed.strip_suffix(" userdata") == Some(slots) {
        Finding::new(
            Level::Warning,
            "guard",
            "the write guard also allows userdata, as only an experimental image does",
        )
    } else {
        Finding::new(
            Level::Problem,
            "guard",
            format!("the write guard should allow only: {slots}; it allows: {allowed}"),
        )
        .fix("Do not start an update; report this as a bug")
    });
}

fn service(fields: &Fields, findings: &mut Vec<Finding>) {
    findings.push(match fields.get("service") {
        Some("encrypted") => Finding::new(
            Level::Ok,
            "service",
            "the agent serves Home Assistant with encryption",
        ),
        Some("loopback") => Finding::new(
            Level::Warning,
            "service",
            "the agent runs without a key and answers only inside the Echo",
        )
        .fix("Home Assistant cannot find it. Install an API key: docs/home-assistant.md"),
        Some(_) => Finding::new(
            Level::Problem,
            "service",
            "the agent service is not serving",
        )
        .fix("Look at the lines of opendot-agent in /var/log/messages"),
        None => Finding::new(
            Level::Warning,
            "service",
            "the image has no OpenDot agent service",
        ),
    });
    if fields.get("key") == Some("absent") {
        findings.push(Finding::new(
            Level::Warning,
            "key",
            "no API key is installed",
        ));
    }
    if let Some(state) = fields.get("wifi").filter(|s| *s != "up") {
        findings.push(
            Finding::new(Level::Warning, "wifi", format!("Wi-Fi is {state}"))
                .fix("docs/troubleshooting.md, section: The Echo is gone"),
        );
    }
    if fields.get("wifi").is_none() {
        findings.push(Finding::new(
            Level::Warning,
            "wifi",
            "the report does not say whether Wi-Fi works",
        ));
    }
}

fn system(fields: &Fields, slot: Option<char>, findings: &mut Vec<Finding>) -> Value {
    let running = fields.get("system.slot");
    let digest = fields.get("system.sha256");
    if digest.is_none() {
        findings.push(Finding::new(
            Level::Warning,
            "system",
            "stage 1 did not publish which system it checked",
        ));
        return Value::Null;
    }
    if let (Some(slot), Some(running)) = (slot, running)
        && running != slot.to_string()
    {
        findings.push(Finding::new(
            Level::Problem,
            "system",
            format!("the boot loader started slot {slot}, but stage 1 checked slot {running}"),
        ));
    }
    json!({
        "slot": running,
        "slot_policy": fields.get("system.slot-policy"),
        "bytes": fields.get("system.bytes").and_then(|b| b.parse::<u64>().ok()),
        "sha256": digest,
    })
}

fn embedded(fields: &Fields, key: &'static str, findings: &mut Vec<Finding>) -> Value {
    let Some(text) = fields.get(key) else {
        return Value::Null;
    };
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() => value,
        _ => {
            findings.push(Finding::new(
                Level::Warning,
                "report",
                format!("the {key} line is no valid JSON"),
            ));
            Value::Null
        }
    }
}

fn hardware(fields: &Fields, findings: &mut Vec<Finding>) -> Value {
    let chips: Vec<_> = fields
        .get("i2c")
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    let pick = |names: [&'static str; 2]| names.into_iter().find(|n| chips.contains(n));
    let converter = pick(["tlv320adc5140", "ak5704"]);
    let ring = pick(["lp5036", "is31fl3246"]);
    let seen = converter == Some("tlv320adc5140") && ring == Some("lp5036");
    if converter.is_some() && ring.is_some() && !seen {
        findings.push(
            Finding::new(
                Level::Warning,
                "variant",
                "nobody has tested this combination of microphone converter and ring chip",
            )
            .fix("docs/hardware-variants.md lists what is known about each chip"),
        );
    }
    json!({
        "microphone_converter": converter,
        "ring_controller": ring,
        "combination_seen_on_hardware": (converter.is_some() && ring.is_some()).then_some(seen),
    })
}

fn sensors(inventory: &Value, findings: &mut Vec<Finding>) -> (Value, Value) {
    for part in ["ring", "light", "cpu", "input"] {
        if let Some(error) = inventory[part]["error"].as_str() {
            findings.push(Finding::new(
                Level::Warning,
                "sensors",
                format!("{part}: {error}"),
            ));
        }
    }
    let celsius = inventory["cpu"]["millidegrees"]
        .as_i64()
        .map(|m| m as f64 / 1000.0);
    let modules = inventory["ring"]["modules"].as_array();
    let lit = modules.map(|m| m.iter().filter(|m| module_lit(m)).count());
    let sensors = json!({
        "cpu_celsius": celsius,
        "light_visible_raw": inventory["light"]["visible_raw"],
        "light_infrared_raw": inventory["light"]["infrared_raw"],
        "buttons": inventory["input"]["phys"],
    });
    let ring = json!({
        "chip": inventory["ring"]["chip"],
        "modules": modules.map(Vec::len),
        "modules_set": lit,
    });
    (sensors, ring)
}

fn module_lit(module: &Value) -> bool {
    module["brightness"].as_u64().unwrap_or(0) > 0
        && module["multi_intensity"]
            .as_array()
            .is_some_and(|m| m.iter().any(|v| v.as_u64().unwrap_or(0) > 0))
}

fn microphone(fields: &Fields) -> (Value, String) {
    let last = fields.get("log.microphone");
    let line = match last {
        Some(text) => format!("unknown; last log line: microphone: {text}"),
        None => "unknown; no microphone service has logged anything".into(),
    };
    (
        json!({ "state": "unknown", "last_log": last, "reason": MUTE_NOTE }),
        line,
    )
}

const MUTE_NOTE: &str = "The polarity of the mute switch is not proven yet, so this tool never says that the microphone is off.";

pub fn interpret(fields: &Fields, source: &str, full: bool) -> Outcome {
    let mut findings = Vec::new();
    let identified = identify(fields, &mut findings);
    let boot = boot(fields, &mut findings);
    let system = system(fields, boot.slot, &mut findings);
    guard(fields, &boot, &mut findings);
    service(fields, &mut findings);
    let agent = embedded(fields, "agent", &mut findings);
    let inventory = embedded(fields, "inventory", &mut findings);
    let hardware = hardware(fields, &mut findings);
    let (sensors, ring) = sensors(&inventory, &mut findings);
    let (mute, mute_line) = microphone(fields);
    let ok = !has_problem(&findings);

    let show = |value: &Value| match value {
        Value::Null => "unknown".to_owned(),
        Value::String(s) => printable(s),
        other => other.to_string(),
    };
    let mut rows = vec![
        ("Boot", boot.line.clone()),
        ("Kernel", fields.get("kernel").unwrap_or("unknown").into()),
        (
            "System",
            system["sha256"]
                .as_str()
                .map_or_else(|| "unknown".into(), |s| format!("{s:.16}…")),
        ),
        (
            "Agent",
            match agent["version"].as_str() {
                Some(version) => format!(
                    "{version}, up {}",
                    agent["uptime_s"]
                        .as_u64()
                        .map_or_else(|| "unknown".into(), duration)
                ),
                None => "unknown".into(),
            },
        ),
        ("Mute", mute_line),
        (
            "LED ring",
            match (ring["chip"].as_str(), ring["modules_set"].as_u64()) {
                (Some(chip), Some(0)) => format!("{chip}, all modules off"),
                (Some(chip), Some(n)) => format!("{chip}, {n} modules on"),
                _ => "unknown".into(),
            },
        ),
        (
            "CPU",
            sensors["cpu_celsius"]
                .as_f64()
                .map_or_else(|| "unknown".into(), |c| format!("{c:.1} °C")),
        ),
        (
            "Light",
            sensors["light_visible_raw"]
                .as_u64()
                .map_or_else(|| "unknown".into(), |n| format!("{n} raw, not lux")),
        ),
    ];
    if full {
        rows.extend([
            ("Slot record", show(&boot.json["record_seq"])),
            ("Boot loader", show(&boot.json["uboot"])),
            ("FIT", show(&boot.json["fit_sha256"])),
            ("Converter", show(&hardware["microphone_converter"])),
            (
                "Free memory",
                agent["mem_available_kib"]
                    .as_u64()
                    .map_or_else(|| "unknown".into(), |k| format!("{} MiB", k / 1024)),
            ),
            (
                "Contact",
                fields.get("reachable").unwrap_or("unknown").into(),
            ),
            (
                "Ring log",
                fields.get("log.ring").unwrap_or("nothing").into(),
            ),
        ]);
    }
    let mut human = format!("OpenDot device report (from {source})\n\n");
    for (name, value) in &rows {
        human += &format!("  {name:<12} {}\n", printable(value));
    }
    human += "\n";
    let shown: Vec<_> = findings
        .iter()
        .filter(|f| full || f.level != Level::Ok)
        .collect();
    for finding in &shown {
        human += &finding.line();
    }
    if shown.is_empty() {
        human += "[ok] nothing to report\n";
    }
    if full {
        human += &format!(
            "\n{MUTE_NOTE}\nThe ring values are what the driver remembers, not light that somebody saw.\n"
        );
    }
    let mut out = json!({
        "source": source,
        "identified": identified,
        "kernel": fields.get("kernel"),
        "board": fields.get("board"),
        "boot": boot.json,
        "system": system,
        "write_guard": fields.get("guard"),
        "agent": agent,
        "service": fields.get("service"),
        "wifi": fields.get("wifi"),
        "api_key": fields.get("key"),
        "hardware": hardware,
        "sensors": sensors,
        "ring": ring,
        "microphone": mute,
        "findings": findings.iter().map(Finding::json).collect::<Vec<_>>(),
    });
    if full {
        out["report"] = json!(fields.0);
    }
    Outcome {
        ok,
        json: out,
        human,
    }
}

fn duration(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} h {minutes} min"),
        _ => format!("{days} d {hours} h"),
    }
}

pub(crate) fn command(mut args: Args, system: &mut System, full: bool) -> Result<Outcome, Failure> {
    if args.flag(&["--print-probe"]) {
        args.finish()?;
        return Ok(Outcome {
            ok: true,
            json: json!({ "script": PROBE }),
            human: PROBE.to_owned(),
        });
    }
    let mut sources = Vec::new();
    if let Some(path) = args.value("--file")? {
        sources.push(if path == "-" {
            Source::Stdin
        } else {
            Source::File(path)
        });
    }
    if let Some(url) = args.value("--http")? {
        sources.push(Source::Http(
            transport::parse_url(&url).map_err(Failure::usage)?,
        ));
    }
    if let Some(path) = args.value("--serial")? {
        sources.push(Source::Serial(path));
    }
    if let Some(target) = args.value("--ssh")? {
        if !transport::ssh_target(&target) {
            return Err(Failure::usage("the SSH target is malformed"));
        }
        sources.push(Source::Ssh(target));
    }
    args.finish()?;
    let [source] = &sources[..] else {
        return Err(Failure::usage(
            "give exactly one of: --file, --http, --serial, --ssh (or --print-probe)",
        ));
    };
    let bytes = system
        .connector
        .fetch(source, system.stdin.as_mut())
        .map_err(|e| Failure::failed(format!("{}: {e}", source.name())))?;
    let text = transport::extract(&bytes).ok_or_else(|| {
        Failure::failed(format!(
            "{}: no complete OpenDot report found; make one with the script of --print-probe",
            source.name()
        ))
    })?;
    let fields =
        Fields::parse(&text).map_err(|e| Failure::failed(format!("{}: {e}", source.name())))?;
    Ok(interpret(&fields, source.name(), full))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "kernel 6.12.120\nboard amazon,cannoli mediatek,mt8519\nboot.slot 6200\nboot.boot-reason 6e6f726d616c00\nboot.trial 00000000\nboot.fail-count 00000000\nboot.record-seq 0000000c\nguard cache boot_a system_a\nservice encrypted\nkey present\nwifi up\nsystem.slot b\nsystem.sha256 ab\n";

    fn run(text: &str) -> Outcome {
        interpret(&Fields::parse(text).unwrap(), "file", true)
    }

    fn levels(outcome: &Outcome, id: &str) -> Vec<String> {
        outcome.json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["id"] == id)
            .map(|f| f["level"].as_str().unwrap().to_owned())
            .collect()
    }

    fn encoded(text: &str) -> String {
        crate::hex(text.as_bytes()) + "00"
    }

    #[test]
    fn a_healthy_report() {
        let out = run(GOOD);
        assert!(out.ok, "{}", out.human);
        assert_eq!(out.json["boot"]["slot"], "b");
        assert_eq!(out.json["boot"]["record_seq"], 12);
        assert_eq!(levels(&out, "guard"), ["ok"]);
        assert_eq!(out.json["microphone"]["state"], "unknown");
    }

    #[test]
    fn every_reason_is_explained() {
        for reason in &REASONS {
            let trial = u8::from(["trial", "key"].contains(&reason.name));
            let sequence = if reason.name == "no-record" {
                "00"
            } else {
                "0c"
            };
            let guard = match reason.name {
                "normal" | "trial-failed" | "trial-load-failed" => "cache boot_a system_a",
                _ => "cache",
            };
            let text = GOOD
                .replace("6e6f726d616c00", &encoded(reason.name))
                .replace("trial 00000000", &format!("trial 0000000{trial}"))
                .replace("0000000c", &format!("000000{sequence}"))
                .replace("guard cache boot_a system_a", &format!("guard {guard}"));
            let out = run(&text);
            assert_eq!(
                levels(&out, "boot"),
                [reason.level.name()],
                "{}",
                reason.name
            );
            assert_eq!(out.ok, reason.level != Level::Problem);
        }
    }

    #[test]
    fn contradictions_are_problems() {
        for (from, to) in [
            ("boot.slot 6200", "boot.slot 6300"),
            ("boot.slot 6200", "boot.slot 62"),
            ("boot.slot 6200\n", ""),
            ("trial 00000000", "trial 00000001"),
            ("trial 00000000", "trial 00000002"),
            ("fail-count 00000000", "fail-count 00000010"),
            ("6e6f726d616c00", "6e6f00"),
            ("system.slot b", "system.slot a"),
            ("guard cache boot_a system_a", "guard cache boot_b system_b"),
            ("guard cache boot_a system_a", "guard uboot_a"),
            ("service encrypted", "service down"),
        ] {
            assert!(!run(&GOOD.replace(from, to)).ok, "{to}");
        }
    }

    #[test]
    fn only_a_cannoli_is_identified() {
        for foreign in [
            "",
            "kernel 6.1\n",
            "board other\n",
            "board amazon,cannoli2\n",
        ] {
            let out = run(foreign);
            assert!(!out.ok);
            assert_eq!(out.json["identified"], false);
            assert_eq!(levels(&out, "device"), ["problem"]);
        }
        let out = run("board amazon,cannoli mediatek,mt8519\nkernel 6.1\n");
        assert!(out.ok);
        assert_eq!(out.json["identified"], true);
        assert_eq!(out.json["boot"], Value::Null);
        assert_eq!(levels(&out, "boot"), ["warning"]);
    }

    #[test]
    fn the_guard_must_match_the_boot() {
        let guard = "guard cache boot_a system_a";
        let trial = GOOD
            .replace("6e6f726d616c00", &encoded("trial"))
            .replace("trial 00000000", "trial 00000001");
        for (text, allowed, level) in [
            (GOOD, "cache", "warning"),
            (GOOD, "none", "warning"),
            (GOOD, "cache boot_a system_a userdata", "warning"),
            (GOOD, "cache boot_a", "problem"),
            (GOOD, "cache boot_a system_a cache", "problem"),
            (&trial, "cache", "ok"),
            (&trial, "cache boot_a system_a", "problem"),
        ] {
            let out = run(&text.replace(guard, &format!("guard {allowed}")));
            assert_eq!(levels(&out, "guard"), [level], "{allowed}");
        }
        let unknown = "board amazon,cannoli\nguard";
        assert_eq!(levels(&run(&format!("{unknown} none")), "guard"), ["ok"]);
        assert!(!run(&format!("{unknown} cache")).ok);
    }

    #[test]
    fn missing_wifi_is_a_warning() {
        for to in ["", "wifi absent\n", "wifi down\n"] {
            let out = run(&GOOD.replace("wifi up\n", to));
            assert_eq!(levels(&out, "wifi"), ["warning"], "{to}");
        }
        assert!(levels(&run(GOOD), "wifi").is_empty());
    }

    #[test]
    fn reads_the_inventory() {
        let text = GOOD.to_owned()
            + r#"inventory {"ring":{"chip":"lp5036","modules":[{"brightness":9,"multi_intensity":[0,0,1]},{"brightness":9,"multi_intensity":[0,0,0]}]},"light":{"visible_raw":321,"infrared_raw":4},"cpu":{"error":"no cpu-thermal zone found"},"input":{"phys":"gpio-keys/input0"}}"#
            + "\ni2c is31fl3246 tlv320adc5140\nlog.microphone muted\n";
        let out = run(&text);
        assert_eq!(out.json["ring"]["modules_set"], 1);
        assert_eq!(out.json["sensors"]["light_visible_raw"], 321);
        assert_eq!(out.json["sensors"]["cpu_celsius"], Value::Null);
        assert_eq!(levels(&out, "sensors"), ["warning"]);
        assert_eq!(levels(&out, "variant"), ["warning"]);
        assert_eq!(out.json["microphone"]["state"], "unknown");
        assert_eq!(out.json["microphone"]["last_log"], "muted");
    }

    #[test]
    fn refuses_unknown_and_repeated_lines() {
        assert!(Fields::parse("mac 1").is_err());
        assert!(Fields::parse("kernel 1\nkernel 2").is_err());
    }

    #[test]
    fn the_probe_and_the_parser_know_the_same_keys() {
        for key in KEYS {
            let stem = key.split_once('.').map_or(key, |(_, last)| last);
            assert!(PROBE.contains(stem), "{key}");
        }
    }

    #[test]
    fn durations() {
        assert_eq!(duration(59), "0 min");
        assert_eq!(duration(3661), "1 h 1 min");
        assert_eq!(duration(90000), "1 d 1 h");
    }
}
