// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{Failure, Outcome, args::Args, hex, printable, read_limited, unhex};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

pub const SERVICE: &str = "00467768-6228-2272-4663-277478268000";
pub const SERVICE_DATA: u16 = 0x4677;
pub const CHARACTERISTICS: [(&str, &str, &str); 5] = [
    (
        "state",
        "00467768-6228-2272-4663-277478268001",
        "read, notify",
    ),
    (
        "error",
        "00467768-6228-2272-4663-277478268002",
        "read, notify",
    ),
    ("command", "00467768-6228-2272-4663-277478268003", "write"),
    (
        "result",
        "00467768-6228-2272-4663-277478268004",
        "read, notify",
    ),
    (
        "capabilities",
        "00467768-6228-2272-4663-277478268005",
        "read",
    ),
];

const SEND_WIFI: u8 = 1;
const IDENTIFY: u8 = 2;
const SSID_LIMIT: usize = 32;
const PASSWORD_MIN: usize = 8;
const PASSWORD_LIMIT: usize = 63;

type Parsed<T> = Result<T, String>;

pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, b| sum.wrapping_add(*b))
}

fn packet(command: u8, body: &[u8]) -> Parsed<Vec<u8>> {
    let len = u8::try_from(body.len()).map_err(|_| "the packet is too long")?;
    let mut out = vec![command, len];
    out.extend_from_slice(body);
    out.push(checksum(&out));
    Ok(out)
}

fn check_text(what: &str, text: &str, min: usize, max: usize) -> Parsed<()> {
    if !(min..=max).contains(&text.len()) {
        return Err(format!(
            "the {what} has {} bytes, but {min} to {max} are allowed",
            text.len()
        ));
    }
    if text.chars().any(char::is_control) {
        return Err(format!("the {what} contains a control character"));
    }
    Ok(())
}

pub fn wifi_packet(ssid: &str, password: &str) -> Parsed<Vec<u8>> {
    check_text("network name", ssid, 1, SSID_LIMIT)?;
    check_text("password", password, PASSWORD_MIN, PASSWORD_LIMIT)?;
    let mut body = vec![ssid.len() as u8];
    body.extend_from_slice(ssid.as_bytes());
    body.push(password.len() as u8);
    body.extend_from_slice(password.as_bytes());
    packet(SEND_WIFI, &body)
}

pub fn identify_packet() -> Vec<u8> {
    vec![IDENTIFY, 0, IDENTIFY]
}

fn unpack(bytes: &[u8]) -> Parsed<(u8, &[u8])> {
    let [command, len, rest @ ..] = bytes else {
        return Err("the packet is shorter than 3 bytes".into());
    };
    let Some((sum, body)) = rest.split_last() else {
        return Err("the packet is shorter than 3 bytes".into());
    };
    if usize::from(*len) != body.len() {
        return Err(format!(
            "the length byte says {len}, but {} bytes of data follow",
            body.len()
        ));
    }
    let expected = checksum(&bytes[..bytes.len() - 1]);
    if *sum != expected {
        return Err(format!(
            "the checksum is {sum:02x}, but {expected:02x} is right"
        ));
    }
    Ok((*command, body))
}

fn string<'a>(body: &mut &'a [u8]) -> Parsed<&'a str> {
    let (len, rest) = body.split_first().ok_or("a text field is missing")?;
    let (text, rest) = rest
        .split_at_checked(usize::from(*len))
        .ok_or("a text field is longer than the packet")?;
    *body = rest;
    std::str::from_utf8(text).map_err(|_| "a text field is not UTF-8".into())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Wifi { ssid: String, password: String },
    Identify,
    Other(u8),
}

pub fn parse_command(bytes: &[u8]) -> Parsed<Command> {
    let (command, mut body) = unpack(bytes)?;
    match command {
        SEND_WIFI => {
            let ssid = string(&mut body)?.to_owned();
            let password = string(&mut body)?.to_owned();
            if !body.is_empty() {
                return Err("there is data after the password".into());
            }
            Ok(Command::Wifi { ssid, password })
        }
        IDENTIFY if body.is_empty() => Ok(Command::Identify),
        IDENTIFY => Err("an identify packet carries no data".into()),
        other => Ok(Command::Other(other)),
    }
}

pub fn parse_result(bytes: &[u8]) -> Parsed<(u8, Vec<String>)> {
    let (command, mut body) = unpack(bytes)?;
    let mut texts = Vec::new();
    while !body.is_empty() {
        texts.push(string(&mut body)?.to_owned());
    }
    Ok((command, texts))
}

pub fn state(value: u8) -> Option<(&'static str, &'static str)> {
    Some(match value {
        1 => (
            "authorization-required",
            "press the Action button briefly to allow the change",
        ),
        2 => ("authorized", "send the network name and password now"),
        3 => (
            "provisioning",
            "the Echo tries the network; wait up to 45 s",
        ),
        4 => ("provisioned", "the Echo has joined and saved the network"),
        _ => return None,
    })
}

pub fn error(value: u8) -> Option<(&'static str, &'static str)> {
    Some(match value {
        0 => ("none", "no error"),
        1 => ("invalid-packet", "the packet was malformed; build it again"),
        2 => ("unknown-command", "the device does not know this command"),
        3 => (
            "unable-to-connect",
            "wrong password, or the network is out of reach; the old settings stay",
        ),
        4 => (
            "not-authorized",
            "press the Action button briefly, then send within 60 s",
        ),
        255 => ("unknown", "the device reported an unknown error"),
        _ => return None,
    })
}

fn one(bytes: &[u8]) -> Parsed<u8> {
    match bytes {
        [value] => Ok(*value),
        _ => Err(format!("expected 1 byte, got {}", bytes.len())),
    }
}

fn named(
    what: &str,
    bytes: &[u8],
    names: fn(u8) -> Option<(&'static str, &'static str)>,
) -> Parsed<(Value, String)> {
    let value = one(bytes)?;
    let (name, meaning) = names(value).ok_or_else(|| format!("{value:#04x} is no known {what}"))?;
    Ok((
        json!({ "value": value, "name": name, "meaning": meaning }),
        format!("{what} {value:#04x}: {name}\n{meaning}\n"),
    ))
}

fn capabilities(value: u8) -> Parsed<&'static str> {
    match value {
        0 => Ok("no identify command"),
        1 => Ok("the device can identify itself"),
        _ => Err(format!("{value:#04x} has unknown capability bits")),
    }
}

pub fn parse(kind: &str, bytes: &[u8], show_password: bool) -> Parsed<(Value, String)> {
    match kind {
        "state" => named("state", bytes, state),
        "error" => named("error", bytes, error),
        "capabilities" => {
            let value = one(bytes)?;
            let meaning = capabilities(value)?;
            Ok((
                json!({ "value": value, "identify": value == 1 }),
                format!("capabilities {value:#04x}: {meaning}\n"),
            ))
        }
        "service-data" => {
            let [now, able, 0, 0, 0, 0] = bytes else {
                return Err("service data is 6 bytes, the last four of them zero".into());
            };
            let (name, meaning) = state(*now).ok_or_else(|| format!("{now:#04x} is no state"))?;
            let ability = capabilities(*able)?;
            Ok((
                json!({ "state": { "value": now, "name": name, "meaning": meaning }, "identify": *able == 1 }),
                format!(
                    "state {now:#04x}: {name}\n{meaning}\ncapabilities {able:#04x}: {ability}\n"
                ),
            ))
        }
        "result" => {
            let (command, texts) = parse_result(bytes)?;
            let mut human = format!("result of command {command:#04x}, checksum good\n");
            for text in &texts {
                human += &format!("  {}\n", printable(text));
            }
            if texts.is_empty() {
                human += "  no text; that is normal for OpenDot\n";
            }
            Ok((json!({ "command": command, "texts": texts }), human))
        }
        "command" => Ok(match parse_command(bytes)? {
            Command::Wifi { ssid, password } => {
                let shown = show_password.then_some(&password);
                (
                    json!({
                        "command": "wifi",
                        "ssid": ssid,
                        "password": shown,
                        "password_bytes": password.len(),
                    }),
                    format!(
                        "Wi-Fi settings, checksum good\n  network   {}\n  password  {}\n",
                        printable(&ssid),
                        shown.map_or_else(
                            || format!("hidden, {} bytes", password.len()),
                            |p| printable(p)
                        )
                    ),
                )
            }
            Command::Identify => (
                json!({ "command": "identify" }),
                "identify, checksum good\n".into(),
            ),
            Command::Other(n) => (
                json!({ "command": n }),
                format!("command {n:#04x}, checksum good; OpenDot does not know it\n"),
            ),
        }),
        _ => Err(format!("unknown kind {kind:?}")),
    }
}

const KINDS: [&str; 6] = [
    "state",
    "error",
    "capabilities",
    "service-data",
    "command",
    "result",
];

pub(crate) fn command(mut args: Args, stdin: &mut dyn Read) -> Result<Outcome, Failure> {
    let action = args
        .positional()
        .ok_or_else(|| Failure::usage("give one of: wifi, identify, parse, info"))?;
    match action.as_str() {
        "wifi" => wifi(args, stdin),
        "identify" => {
            args.finish()?;
            let bytes = identify_packet();
            Ok(Outcome {
                ok: true,
                json: json!({ "command": "identify", "packet": hex(&bytes) }),
                human: format!("{}\n", hex(&bytes)),
            })
        }
        "parse" => parse_command_line(args, stdin),
        "info" => {
            args.finish()?;
            Ok(info())
        }
        other => Err(Failure::usage(format!("unknown improv action {other:?}"))),
    }
}

fn wifi(mut args: Args, stdin: &mut dyn Read) -> Result<Outcome, Failure> {
    let ssid = args
        .value("--ssid")?
        .ok_or_else(|| Failure::usage("give the network name with --ssid"))?;
    let from_stdin = args.flag(&["--password-stdin"]);
    let file = args.value("--password-file")?;
    let out = args.value("--out")?;
    let show = args.flag(&["--show-packet"]);
    args.finish()?;
    let input = match (from_stdin, file) {
        (true, None) => read_limited(stdin, 1024),
        (false, Some(path)) => File::open(path).and_then(|f| read_limited(f, 1024)),
        _ => {
            return Err(Failure::usage(
                "give the password with --password-stdin or --password-file FILE, never as an argument",
            ));
        }
    }
    .map_err(|e| Failure::failed(format!("cannot read the password: {e}")))?;
    let password =
        String::from_utf8(input).map_err(|_| Failure::usage("the password is not valid UTF-8"))?;
    let password = password.strip_suffix('\n').unwrap_or(&password);
    let password = password.strip_suffix('\r').unwrap_or(password);
    let bytes = wifi_packet(&ssid, password).map_err(Failure::usage)?;
    if let Some(path) = &out {
        write_private(path, &bytes).map_err(|e| Failure::failed(format!("{path}: {e}")))?;
    }
    let mut human = format!(
        "Improv Wi-Fi packet, {} bytes\n  network   {}\n  password  hidden, {} bytes\n  write to  {}\n",
        bytes.len(),
        printable(&ssid),
        password.len(),
        CHARACTERISTICS[2].1
    );
    if show {
        human += &format!("  packet    {}\n", hex(&bytes));
    }
    if let Some(path) = &out {
        human += &format!("  saved to  {}\n", printable(path));
    }
    human += if show || out.is_some() {
        "The packet contains the password in plain text. Delete it after use.\n"
    } else {
        "Add --out FILE or --show-packet to get the packet; it contains the password in plain text.\n"
    };
    Ok(Outcome {
        ok: true,
        json: json!({
            "command": "wifi",
            "ssid": ssid,
            "password_bytes": password.len(),
            "packet_bytes": bytes.len(),
            "packet": show.then(|| hex(&bytes)),
            "file": out,
            "characteristic": CHARACTERISTICS[2].1,
        }),
        human,
    })
}

fn write_private(path: &str, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

fn parse_command_line(mut args: Args, stdin: &mut dyn Read) -> Result<Outcome, Failure> {
    let show = args.flag(&["--show-password"]);
    let kind = args
        .positional()
        .filter(|k| KINDS.contains(&k.as_str()))
        .ok_or_else(|| Failure::usage(format!("give one of: {}", KINDS.join(", "))))?;
    let text = args
        .positional()
        .ok_or_else(|| Failure::usage("give the bytes in hexadecimal, or - for standard input"))?;
    args.finish()?;
    let text = if text == "-" {
        let bytes = read_limited(stdin, 4096)
            .map_err(|e| Failure::failed(format!("cannot read standard input: {e}")))?;
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        text
    };
    let digits: String = text
        .split(|c: char| c.is_whitespace() || ":-,".contains(c))
        .map(|part| part.trim_start_matches("0x").trim_start_matches("0X"))
        .collect();
    let bytes = unhex(&digits)
        .filter(|b| !b.is_empty())
        .ok_or_else(|| Failure::usage("the bytes are not hexadecimal"))?;
    Ok(match parse(&kind, &bytes, show) {
        Ok((value, human)) => Outcome {
            ok: true,
            json: json!({ "kind": kind, "valid": true, "value": value }),
            human,
        },
        Err(reason) => Outcome {
            ok: false,
            json: json!({ "kind": kind, "valid": false, "reason": reason }),
            human: format!("[problem] {reason}\n"),
        },
    })
}

fn info() -> Outcome {
    let mut human = format!(
        "Improv via BLE\n\n  service       {SERVICE}\n  service data  {SERVICE_DATA:#06x}\n"
    );
    for (name, uuid, access) in CHARACTERISTICS {
        human += &format!("  {name:<13} {uuid}  ({access})\n");
    }
    let steps = [
        "Hold Action for 5 to 15 s and release it. The window opens for at most 5 minutes.",
        "Connect to the service and read the state: 1, authorization required.",
        "Press Action briefly. The state becomes 2, authorized, for 60 s.",
        "Write the packet from: opendot-ctl improv wifi",
        "The state becomes 3, provisioning, for up to 45 s.",
        "State 4 and a result mean success. Error 3 means that the old network stays.",
    ];
    human += "\n";
    for (i, step) in steps.iter().enumerate() {
        human += &format!("  {}. {step}\n", i + 1);
    }
    human += "\nImprov sends the password unencrypted: keep the window short and do it at home.\nThe default OpenDot image has no Improv service. Home Assistant does all of this by itself.\nThis tool opens no radio.\n";
    Outcome {
        ok: true,
        json: json!({
            "service": SERVICE,
            "service_data": format!("{SERVICE_DATA:#06x}"),
            "characteristics": CHARACTERISTICS
                .map(|(name, uuid, access)| json!({ "name": name, "uuid": uuid, "access": access })),
            "steps": steps,
        }),
        human,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_documented_packet() {
        let bytes = wifi_packet("home", "password").unwrap();
        assert_eq!(hex(&bytes), "010e04686f6d650870617373776f726437");
        assert_eq!(
            parse_command(&bytes),
            Ok(Command::Wifi {
                ssid: "home".into(),
                password: "password".into()
            })
        );
        assert_eq!(parse_command(&identify_packet()), Ok(Command::Identify));
    }

    #[test]
    fn limits_are_counted_in_bytes() {
        let p = "x".repeat(8);
        assert!(wifi_packet(&"é".repeat(16), &p).is_ok());
        for (ssid, password) in [
            ("", p.as_str()),
            (&"é".repeat(17), &p),
            ("a", "1234567"),
            ("a", &"x".repeat(64)),
            ("a\nb", &p),
            ("a\u{85}b", &p),
            ("a", "1234567\0"),
        ] {
            assert!(wifi_packet(ssid, password).is_err(), "{ssid:?}");
        }
        assert_eq!(
            wifi_packet(&"s".repeat(32), &"x".repeat(63)).unwrap().len(),
            100
        );
    }

    #[test]
    fn every_damaged_byte_is_noticed() {
        let good = wifi_packet("home", "password").unwrap();
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 1;
            assert!(parse_command(&bad).is_err(), "byte {i}");
            assert!(parse_command(&good[..i]).is_err(), "cut at {i}");
        }
    }

    #[test]
    fn results() {
        assert_eq!(parse_result(&[1, 0, 1]), Ok((1, vec![])));
        let body = packet(1, b"\x02ab\x00").unwrap();
        assert_eq!(parse_result(&body), Ok((1, vec!["ab".into(), "".into()])));
        assert!(parse_result(&packet(1, b"\x05ab").unwrap()).is_err());
        assert!(parse_result(&packet(1, b"\x01\xff").unwrap()).is_err());
    }

    #[test]
    fn a_password_shows_only_on_request() {
        let bytes = wifi_packet("home", "hunter2hunter2").unwrap();
        let (value, human) = parse("command", &bytes, false).unwrap();
        assert!(!value.to_string().contains("hunter2") && !human.contains("hunter2"));
        let (value, human) = parse("command", &bytes, true).unwrap();
        assert!(value.to_string().contains("hunter2") && human.contains("hunter2"));
    }

    #[test]
    fn single_byte_values() {
        for n in 1..=4 {
            assert!(parse("state", &[n], false).is_ok());
        }
        assert!(parse("state", &[0], false).is_err());
        assert!(parse("state", &[1, 1], false).is_err());
        assert!(parse("error", &[3], false).is_ok());
        assert!(parse("error", &[9], false).is_err());
        assert!(parse("capabilities", &[2], false).is_err());
        assert!(parse("service-data", &[2, 1, 0, 0, 0, 0], false).is_ok());
        assert!(parse("service-data", &[2, 1, 0, 0, 0, 1], false).is_err());
        assert!(parse("other", &[1], false).is_err());
    }
}
