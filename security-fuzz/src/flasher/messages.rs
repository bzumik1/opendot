use crate::source::Source;
use opendot_flasher::api::{Action, KeyMode, LinkKind, Play, Scenario, StepInput, Trouble};
use serde_json::{Map, Value, json};

const LINKS: [&str; 3] = ["none", "fastboot", "serial"];
const MODES: [&str; 3] = ["import", "no-updates", "generate"];
const SCENARIOS: [&str; 3] = ["ready", "stamped", "copy-b-first"];
const TROUBLES: [&str; 3] = ["cut", "flip", "copy-b"];
const PLAYS: [&str; 4] = ["files", "answer", "trouble", "restart"];
const INPUT: [&str; 13] = [
    "confirm",
    "report",
    "cut",
    "phrase",
    "versionA",
    "versionB",
    "ubootSha",
    "ubootShaA",
    "ubootShaB",
    "mac",
    "name",
    "approver",
    "off",
];
const WORDS: [&str; 48] = [
    "type",
    "link",
    "unlink",
    "boot",
    "step",
    "keys",
    "back",
    "rollback",
    "reveal",
    "none",
    "fastboot",
    "serial",
    "import",
    "no-updates",
    "generate",
    "at",
    "input",
    "mode",
    "phrase",
    "confirm",
    "report",
    "cut",
    "versionA",
    "versionB",
    "ubootSha",
    "mac",
    "name",
    "approver",
    "off",
    "version_a",
    "Link",
    "NoUpdates",
    "",
    "backup",
    "package",
    "id",
    "action",
    "auth",
    "token",
    "wifi",
    "decline",
    "demo",
    "play",
    "do",
    "trouble",
    "restart",
    "scenario",
    "stamped",
];

pub fn word(source: &mut Source) -> String {
    match source.byte() {
        0..8 => String::from_utf8_lossy(source.block()).into_owned(),
        other => WORDS[usize::from(other) % WORDS.len()].to_owned(),
    }
}

pub fn node(source: &mut Source, depth: usize) -> Value {
    match source.byte() % 16 {
        0 => Value::Null,
        1 => json!(source.bool()),
        2 => json!(source.number()),
        3 => json!(-(source.number() as i64 >> 1)),
        4 => json!(f64::from(source.number() as u32) / 8.0),
        5 if depth < 3 => (0..source.below(4))
            .map(|_| node(source, depth + 1))
            .collect(),
        6 | 7 if depth < 3 => Value::Object(
            (0..source.below(5))
                .map(|_| (word(source), node(source, depth + 1)))
                .collect(),
        ),
        8 => json!(source.below(9)),
        _ => json!(word(source)),
    }
}

fn input(source: &mut Source) -> Value {
    let mut out = Map::new();
    for name in INPUT {
        if source.bool() {
            continue;
        }
        let value = match name {
            "confirm" => (0..source.below(3)).map(|_| json!(word(source))).collect(),
            "cut" | "off" => json!(source.bool()),
            _ if source.byte() < 32 => Value::Null,
            _ => json!(word(source)),
        };
        out.insert(name.to_owned(), value);
    }
    Value::Object(out)
}

fn playing(source: &mut Source) -> Value {
    match source.pick(&PLAYS) {
        "trouble" if source.bool() => json!({"do": "trouble", "trouble": source.pick(&TROUBLES)}),
        "trouble" => json!({"do": "trouble", "trouble": null}),
        "restart" => json!({"do": "restart", "scenario": source.pick(&SCENARIOS)}),
        name => json!({"do": name}),
    }
}

pub fn sound(source: &mut Source) -> Value {
    let at = word(source);
    match source.below(10) {
        0 => json!({"type": "link", "link": source.pick(&LINKS)}),
        1 => json!({"type": "unlink"}),
        2 => json!({"type": "boot"}),
        3 => json!({"type": "step", "at": at, "input": input(source)}),
        4 => json!({"type": "keys", "at": at, "mode": source.pick(&MODES), "phrase": word(source)}),
        5 => json!({"type": "back", "at": at}),
        6 => json!({"type": "rollback", "at": at, "input": input(source)}),
        7 => json!({"type": "decline", "at": at, "phrase": word(source)}),
        8 => json!({"type": "demo", "play": playing(source)}),
        _ => json!({"type": "reveal"}),
    }
}

fn listed(value: Value) -> Value {
    match value {
        Value::Object(map) => map.into_iter().map(|(_, value)| value).collect(),
        other => other,
    }
}

fn bend(source: &mut Source, value: &mut Value) {
    let Value::Object(map) = value else {
        return;
    };
    match source.byte() % 8 {
        0 => {
            let at = source.below(map.len().max(1));
            if let Some(key) = map.keys().nth(at).cloned() {
                map.shift_remove(&key);
            }
        }
        1 => drop(map.insert(word(source), node(source, 1))),
        2 => {
            let at = source.below(map.len().max(1));
            if let Some(slot) = map.values_mut().nth(at) {
                *slot = node(source, 1);
            }
        }
        3 => {
            for name in ["input", "play"] {
                if let Some(slot) = map.get_mut(name) {
                    bend(source, slot);
                }
            }
        }
        4 => *value = listed(value.take()),
        5 => {
            for name in ["input", "play"] {
                if let Some(slot) = map.get_mut(name) {
                    *slot = listed(slot.take());
                }
            }
        }
        6 => {
            for name in ["link", "mode", "trouble", "scenario"] {
                if let Some(slot) = map.get_mut(name) {
                    *slot = json!({slot.as_str().unwrap_or("x"): node(source, 2)});
                }
            }
        }
        _ => {
            for name in ["type", "do"] {
                if let Some(slot) = map.get_mut(name) {
                    *slot = json!(source.below(9));
                }
            }
        }
    }
}

pub fn made(source: &mut Source) -> Value {
    if source.byte() < 24 {
        return node(source, 0);
    }
    let mut value = sound(source);
    for _ in 0..source.below(3) {
        bend(source, &mut value);
    }
    value
}

fn text(value: &Value) -> Option<Value> {
    value.is_string().then(|| value.clone())
}

fn maybe(value: Option<&Value>) -> Option<Value> {
    match value {
        None | Some(Value::Null) => Some(Value::Null),
        Some(value) => text(value),
    }
}

fn flag(value: Option<&Value>) -> Option<Value> {
    match value {
        None => Some(json!(false)),
        Some(value) => value.is_boolean().then(|| value.clone()),
    }
}

fn words(value: Option<&Value>) -> Option<Value> {
    match value {
        None => Some(json!([])),
        Some(Value::Array(list)) => list.iter().all(Value::is_string).then(|| json!(list)),
        Some(_) => None,
    }
}

fn kind(value: &Value, names: &[&str]) -> Option<Value> {
    match value {
        Value::String(name) => names.contains(&name.as_str()).then(|| value.clone()),
        Value::Object(map) if map.len() == 1 => {
            let (name, inner) = map.iter().next()?;
            let unit = inner.is_null() || inner.as_object().is_some_and(Map::is_empty);
            (names.contains(&name.as_str()) && unit).then(|| json!(name))
        }
        _ => None,
    }
}

fn step_input(value: &Value) -> Option<Value> {
    match value {
        Value::Object(map) if map.keys().all(|key| INPUT.contains(&key.as_str())) => {}
        Value::Array(list) if list.len() <= INPUT.len() => {}
        _ => return None,
    }
    let field = |name: &str| match value {
        Value::Object(map) => map.get(name),
        Value::Array(list) => list.get(INPUT.iter().position(|own| *own == name)?),
        _ => None,
    };
    let mut out = Map::new();
    for name in INPUT {
        let value = match name {
            "confirm" => words(field(name)),
            "cut" | "off" => flag(field(name)),
            _ => maybe(field(name)),
        };
        out.insert(name.to_owned(), value?);
    }
    Some(Value::Object(out))
}

fn tagged(
    raw: &Value,
    key: &str,
    fields: impl Fn(&str) -> Option<&'static [&'static str]>,
    read: impl Fn(&str, Option<&Value>) -> Option<Value>,
) -> Option<Value> {
    let (tag, names, rest): (&Value, Option<Vec<&str>>, Vec<&Value>) = match raw {
        Value::Object(map) => (
            map.get(key)?,
            Some(
                map.keys()
                    .map(String::as_str)
                    .filter(|own| *own != key)
                    .collect(),
            ),
            map.iter()
                .filter(|(own, _)| *own != key)
                .map(|(_, value)| value)
                .collect(),
        ),
        Value::Array(list) => (list.first()?, None, list[1..].iter().collect()),
        _ => return None,
    };
    let tag = tag.as_str()?;
    let fields = fields(tag)?;
    let mut out = Map::new();
    out.insert(key.to_owned(), json!(tag));
    if fields.is_empty() {
        return (names.is_some() || rest.is_empty()).then_some(Value::Object(out));
    }
    match &names {
        Some(names) if names.iter().any(|name| !fields.contains(name)) => return None,
        None if rest.len() != fields.len() => return None,
        _ => {}
    }
    for name in fields {
        let at = match &names {
            Some(names) => names.iter().position(|own| own == name),
            None => fields.iter().position(|own| own == name),
        };
        let value = at.and_then(|at| rest.get(at).copied());
        out.insert((*name).to_owned(), read(name, value)?);
    }
    Some(Value::Object(out))
}

fn play(raw: &Value) -> Option<Value> {
    tagged(
        raw,
        "do",
        |tag| match tag {
            "files" | "answer" => Some(&[]),
            "trouble" => Some(&["trouble"]),
            "restart" => Some(&["scenario"]),
            _ => None,
        },
        |name, value| match name {
            "scenario" => kind(value?, &SCENARIOS),
            _ => match value {
                None | Some(Value::Null) => Some(Value::Null),
                Some(value) => kind(value, &TROUBLES),
            },
        },
    )
}

pub fn model(raw: &Value) -> Option<Value> {
    tagged(
        raw,
        "type",
        |tag| match tag {
            "unlink" | "boot" | "reveal" => Some(&[]),
            "link" => Some(&["link"]),
            "step" | "rollback" => Some(&["at", "input"]),
            "keys" => Some(&["at", "mode", "phrase"]),
            "back" => Some(&["at"]),
            "decline" => Some(&["at", "phrase"]),
            "demo" => Some(&["play"]),
            _ => None,
        },
        |name, value| match name {
            "link" => kind(value?, &LINKS),
            "mode" => kind(value?, &MODES),
            "input" => step_input(value?),
            "phrase" => maybe(value),
            "play" => play(value?),
            _ => text(value?),
        },
    )
}

fn shaped(input: &StepInput) -> Value {
    json!({
        "confirm": input.confirm,
        "report": input.report,
        "cut": input.cut,
        "phrase": input.phrase,
        "versionA": input.version_a,
        "versionB": input.version_b,
        "ubootSha": input.uboot_sha,
        "ubootShaA": input.uboot_sha_a,
        "ubootShaB": input.uboot_sha_b,
        "mac": input.mac,
        "name": input.name,
        "approver": input.approver,
        "off": input.off,
    })
}

fn played(play: &Play) -> Value {
    match play {
        Play::Files => json!({"do": "files"}),
        Play::Answer => json!({"do": "answer"}),
        Play::Trouble { trouble } => json!({"do": "trouble", "trouble": trouble.map(|kind| {
            match kind {
                Trouble::Cut => "cut",
                Trouble::Flip => "flip",
                Trouble::CopyB => "copy-b",
            }
        })}),
        Play::Restart { scenario } => json!({"do": "restart", "scenario": match scenario {
            Scenario::Ready => "ready",
            Scenario::Stamped => "stamped",
            Scenario::CopyBFirst => "copy-b-first",
        }}),
    }
}

pub fn shape(action: &Action) -> Value {
    match action {
        Action::Link { link } => json!({"type": "link", "link": match link {
            LinkKind::None => "none",
            LinkKind::Fastboot => "fastboot",
            LinkKind::Serial => "serial",
        }}),
        Action::Unlink => json!({"type": "unlink"}),
        Action::Boot => json!({"type": "boot"}),
        Action::Step { at, input } => json!({"type": "step", "at": at, "input": shaped(input)}),
        Action::Keys { at, mode, phrase } => json!({"type": "keys", "at": at, "mode": match mode {
            KeyMode::Import => "import",
            KeyMode::NoUpdates => "no-updates",
            KeyMode::Generate => "generate",
        }, "phrase": phrase}),
        Action::Back { at } => json!({"type": "back", "at": at}),
        Action::Rollback { at, input } => {
            json!({"type": "rollback", "at": at, "input": shaped(input)})
        }
        Action::Reveal => json!({"type": "reveal"}),
        Action::Decline { at, phrase } => json!({"type": "decline", "at": at, "phrase": phrase}),
        Action::Demo { play } => json!({"type": "demo", "play": played(play)}),
    }
}

pub fn action(data: &[u8]) {
    let mut source = Source::new(data);
    let raw = made(&mut source);
    let found = serde_json::from_value::<Action>(raw.clone());
    assert_eq!(found.as_ref().ok().map(shape), model(&raw), "{raw}");
    let text = raw.to_string();
    let again: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(again, raw, "{text}");
    let direct = serde_json::from_str::<Action>(&text);
    assert_eq!(direct.ok().as_ref().map(shape), model(&raw), "{text}");
}
