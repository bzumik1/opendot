// SPDX-License-Identifier: MIT OR Apache-2.0
mod args;
pub mod doctor;
mod help;
pub mod improv;
pub mod package;
pub mod recovery;
pub mod report;
pub mod transport;

use args::Args;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
};

pub const OK: u8 = 0;
pub const PROBLEM: u8 = 1;
pub const USAGE: u8 = 2;
pub const FAILED: u8 = 3;

pub const SCHEMA: u32 = 1;

#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: u8,
    pub message: String,
}

impl Failure {
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            code: USAGE,
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            code: FAILED,
            message: message.into(),
        }
    }
}

#[derive(Debug)]
pub struct Outcome {
    pub ok: bool,
    pub json: Value,
    pub human: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Info,
    Warning,
    Problem,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Info => "info",
            Level::Warning => "warning",
            Level::Problem => "problem",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub id: &'static str,
    pub message: String,
    pub fix: Option<String>,
}

impl Finding {
    pub fn new(level: Level, id: &'static str, message: impl Into<String>) -> Self {
        Self {
            level,
            id,
            message: message.into(),
            fix: None,
        }
    }

    pub fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    pub fn json(&self) -> Value {
        json!({
            "level": self.level.name(),
            "id": self.id,
            "message": self.message,
            "fix": self.fix,
        })
    }

    pub fn line(&self) -> String {
        let mut line = format!("[{}] {}\n", self.level.name(), printable(&self.message));
        if let Some(fix) = &self.fix {
            for part in fix.lines() {
                line += &format!("    {}\n", printable(part));
            }
        }
        line
    }
}

pub fn has_problem(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.level == Level::Problem)
}

pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if hidden(c) { '\u{fffd}' } else { c })
        .collect()
}

fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits = text
        .chars()
        .map(|c| c.to_digit(16).map(|d| d as u8))
        .collect::<Option<Vec<_>>>()?;
    let (pairs, rest) = digits.as_chunks::<2>();
    rest.is_empty()
        .then(|| pairs.iter().map(|[a, b]| a << 4 | b).collect())
}

pub fn read_limited(input: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    input.take(limit + 1).read_to_end(&mut out)?;
    if out.len() as u64 > limit {
        return Err(io::Error::other(format!("more than {limit} bytes")));
    }
    Ok(out)
}

pub struct System {
    pub host: Box<dyn doctor::Host>,
    pub connector: Box<dyn transport::Connector>,
    pub stdin: Box<dyn Read>,
    pub stdout: Box<dyn Write>,
    pub stderr: Box<dyn Write>,
}

impl System {
    pub fn new() -> Self {
        Self {
            host: Box::new(doctor::Computer),
            connector: Box::new(transport::Real),
            stdin: Box::new(io::stdin()),
            stdout: Box::new(io::stdout()),
            stderr: Box::new(io::stderr()),
        }
    }
}

impl Default for System {
    fn default() -> Self {
        Self::new()
    }
}

pub fn run(args: Vec<OsString>, system: &mut System) -> u8 {
    let wants_json = args.iter().any(|a| a == "--json");
    let mut command = None;
    let result = Args::new(args).and_then(|args| dispatch(args, system, &mut command));
    let (code, text, error) = match result {
        Ok(Reply::Text(text)) => (OK, text, None),
        Ok(Reply::Outcome(outcome)) => {
            let code = if outcome.ok { OK } else { PROBLEM };
            let text = if wants_json {
                envelope(command.as_deref(), outcome.ok, "result", outcome.json)
            } else {
                outcome.human
            };
            (code, text, None)
        }
        Err(failure) => {
            let kind = if failure.code == USAGE {
                "usage"
            } else {
                "failed"
            };
            let text = if wants_json {
                let error = json!({ "kind": kind, "message": failure.message });
                envelope(command.as_deref(), false, "error", error)
            } else {
                String::new()
            };
            let hint = match (kind, &command) {
                ("usage", Some(c)) => format!("\nTry: opendot-ctl {c} --help"),
                ("usage", None) => "\nTry: opendot-ctl --help".into(),
                _ => String::new(),
            };
            let message = format!("opendot-ctl: {}{hint}\n", printable(&failure.message));
            (failure.code, text, Some(message))
        }
    };
    if let Some(message) = error {
        let _ = system.stderr.write_all(message.as_bytes());
    }
    let written = system
        .stdout
        .write_all(text.as_bytes())
        .and_then(|()| system.stdout.flush());
    if written.is_err() && code == OK {
        return FAILED;
    }
    code
}

enum Reply {
    Text(String),
    Outcome(Outcome),
}

fn envelope(command: Option<&str>, ok: bool, key: &str, value: Value) -> String {
    let mut all = json!({
        "tool": "opendot-ctl",
        "schema": SCHEMA,
        "command": command,
        "ok": ok,
    });
    all[key] = value;
    format!("{all:#}\n")
}

fn dispatch(
    mut args: Args,
    system: &mut System,
    command: &mut Option<String>,
) -> Result<Reply, Failure> {
    let wants_json = args.flag(&["--json"]);
    let wants_help = args.flag(&["--help", "-h"]);
    if args.flag(&["--version", "-V"]) {
        args.finish()?;
        *command = Some("version".into());
        let version = env!("CARGO_PKG_VERSION");
        return Ok(Reply::Outcome(Outcome {
            ok: true,
            json: json!({ "version": version }),
            human: format!("opendot-ctl {version}\n"),
        }));
    }
    let Some(name) = args.positional() else {
        if wants_help {
            return Ok(help(None, wants_json, command));
        }
        args.finish()?;
        return Err(Failure::usage("no command given"));
    };
    if name == "help" {
        let topic = args.positional();
        args.finish()?;
        if let Some(topic) = topic.as_deref()
            && help::command(topic).is_none()
        {
            return Err(Failure::usage(format!("unknown command {topic:?}")));
        }
        return Ok(help(topic.as_deref(), wants_json, command));
    }
    if help::command(&name).is_none() {
        return Err(Failure::usage(format!("unknown command {name:?}")));
    }
    if wants_help {
        return Ok(help(Some(&name), wants_json, command));
    }
    *command = Some(name.clone());
    match name.as_str() {
        "doctor" => doctor::command(args, system.host.as_ref()),
        "verify-package" => package::command(args),
        "status" => report::command(args, system, false),
        "diagnostics" => report::command(args, system, true),
        "improv" => improv::command(args, system.stdin.as_mut()),
        _ => recovery::command(args),
    }
    .map(Reply::Outcome)
}

fn help(topic: Option<&str>, wants_json: bool, command: &mut Option<String>) -> Reply {
    let text = topic.and_then(help::command).unwrap_or(help::GENERAL);
    if !wants_json {
        return Reply::Text(text.to_owned());
    }
    *command = Some("help".into());
    Reply::Outcome(Outcome {
        ok: true,
        json: json!({ "topic": topic, "text": text, "commands": help::COMMANDS }),
        human: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip_and_refusals() {
        assert_eq!(unhex(&hex(&[0, 15, 255])), Some(vec![0, 15, 255]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("+1"), None);
        assert_eq!(unhex("é"), None);
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        let line = Finding::new(Level::Info, "x", "a\x1b[2Jb\rc").line();
        assert_eq!(line, "[info] a\u{fffd}[2Jb\u{fffd}c\n");
    }

    #[test]
    fn reads_stop_at_the_limit() {
        assert_eq!(read_limited(&b"1234"[..], 4).unwrap(), b"1234");
        assert!(read_limited(&b"12345"[..], 4).is_err());
    }
}
