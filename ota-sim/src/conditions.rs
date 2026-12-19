use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULTS: [(&str, &str); 11] = [
    ("link", "up"),
    ("address", "yes"),
    ("wpa_supplicant", "yes"),
    ("udhcpc", "yes"),
    ("sshd", "yes"),
    ("keepalive-errno", "0"),
    ("supervisor", "running"),
    ("reachable", "20"),
    ("boot-completed", "yes"),
    ("agent", "yes"),
    ("speed", "100"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conditions {
    pub link: u8,
    pub address: bool,
    pub wpa_supplicant: bool,
    pub udhcpc: bool,
    pub sshd: bool,
    pub keepalive_errno: u8,
    pub supervisor_runs: bool,
    pub reachable: Option<u32>,
    pub boot_completed: bool,
    pub agent: Option<u32>,
    pub speed: u32,
}

pub fn path(home: &Path) -> PathBuf {
    home.join("conditions")
}

fn text<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    pairs.map(|(k, v)| format!("{k} {v}\n")).collect()
}

fn yes(value: &str) -> Option<bool> {
    match value {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn seconds(value: &str) -> Option<Option<u32>> {
    match value {
        "never" => Some(None),
        value => value.parse().ok().map(Some),
    }
}

fn parse(text: &str) -> Option<Conditions> {
    let mut lines = text.lines();
    let mut values = [""; DEFAULTS.len()];
    for (value, (key, _)) in values.iter_mut().zip(DEFAULTS) {
        *value = lines.next()?.strip_prefix(key)?.strip_prefix(' ')?;
    }
    if lines.next().is_some() {
        return None;
    }
    let [
        link,
        address,
        wpa_supplicant,
        udhcpc,
        sshd,
        keepalive_errno,
        supervisor,
        reachable,
        boot_completed,
        agent,
        speed,
    ] = values;
    Some(Conditions {
        link: ["absent", "down", "up"]
            .iter()
            .position(|l| *l == link)?
            .try_into()
            .ok()?,
        address: yes(address)?,
        wpa_supplicant: yes(wpa_supplicant)?,
        udhcpc: yes(udhcpc)?,
        sshd: yes(sshd)?,
        keepalive_errno: keepalive_errno.parse().ok()?,
        supervisor_runs: match supervisor {
            "running" => true,
            "stalled" => false,
            _ => return None,
        },
        reachable: seconds(reachable)?,
        boot_completed: yes(boot_completed)?,
        agent: match yes(agent) {
            Some(up) => up.then_some(0),
            None => Some(agent.parse().ok()?),
        },
        speed: speed.parse().ok().filter(|s| (1..=1000).contains(s))?,
    })
}

pub fn create(home: &Path) -> std::io::Result<()> {
    fs::write(path(home), text(DEFAULTS.into_iter()))
}

pub fn load(home: &Path) -> Result<Conditions, String> {
    let path = path(home);
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text).ok_or_else(|| format!("{}: malformed", path.display()))
}

pub fn change(home: &Path, changes: &[(&str, &str)]) -> Result<(), String> {
    let path = path(home);
    let old = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut pairs: Vec<(&str, &str)> = old.lines().filter_map(|l| l.split_once(' ')).collect();
    for (key, value) in changes {
        let pair = pairs
            .iter_mut()
            .find(|(k, _)| k == key)
            .ok_or_else(|| format!("no condition {key}"))?;
        pair.1 = value;
    }
    let new = text(pairs.into_iter());
    parse(&new).ok_or_else(|| format!("malformed: {changes:?}"))?;
    let staged = path.with_extension("new");
    fs::write(&staged, new).map_err(|e| e.to_string())?;
    fs::rename(&staged, &path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_and_known_conditions_are_read() {
        let good = text(DEFAULTS.into_iter());
        let read = parse(&good).unwrap();
        assert_eq!((read.link, read.reachable), (2, Some(20)));
        for (from, to) in [
            ("link up", "link maybe"),
            ("agent yes\n", ""),
            ("agent yes", "agent yes\nagent no"),
            ("agent yes", "agent never"),
            ("speed 100", "speed 0"),
            ("speed 100\n", "speed 100\nmore 1\n"),
            ("reachable 20", "reachable"),
            ("supervisor running", "supervisor dead"),
        ] {
            assert_eq!(parse(&good.replace(from, to)), None, "{to}");
        }
        let never = good.replace("reachable 20", "reachable never");
        assert_eq!(parse(&never).unwrap().reachable, None);
        for (value, agent) in [("yes", Some(0)), ("no", None), ("845", Some(845))] {
            let read = parse(&good.replace("agent yes", &format!("agent {value}")));
            assert_eq!(read.unwrap().agent, agent);
        }
    }
}
