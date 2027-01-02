use crate::api::{Outcome, Stop};
use std::time::{Duration, Instant};

pub const SERVICE: &str = "00467768-6228-2272-4663-277478268000";
pub const STATE: &str = "00467768-6228-2272-4663-277478268001";
pub const ERROR: &str = "00467768-6228-2272-4663-277478268002";
pub const COMMAND: &str = "00467768-6228-2272-4663-277478268003";
pub const RESULT: &str = "00467768-6228-2272-4663-277478268004";

pub struct Notification {
    pub uuid: &'static str,
    pub data: Vec<u8>,
}

pub trait Gatt: Send {
    fn subscribe(&mut self, uuid: &'static str) -> Outcome<()>;
    fn read(&mut self, uuid: &'static str) -> Outcome<Vec<u8>>;
    fn write(&mut self, uuid: &'static str, data: &[u8]) -> Outcome<()>;
    fn next(&mut self, limit: Duration) -> Outcome<Option<Notification>>;
}

pub struct Limits {
    pub authorize: Duration,
    pub connect: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            authorize: Duration::from_secs(300),
            connect: Duration::from_secs(60),
        }
    }
}

const ERRORS: [&str; 5] = [
    "The Echo reported an unknown error.",
    "The Echo did not understand the request.",
    "The Echo does not know this command.",
    "The Echo could not join this Wi-Fi. Check the name and the password.",
    "Press the action button on the Echo first, then try again.",
];

fn state_name(state: u8) -> &'static str {
    match state {
        1 => "authorization",
        2 => "authorized",
        3 => "provisioning",
        4 => "provisioned",
        _ => "unknown",
    }
}

fn checksum(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte))
}

fn field(value: &str, least: usize, most: usize, what: &str) -> Outcome<Vec<u8>> {
    let data = value.as_bytes();
    if data.len() < least || data.len() > most {
        return Err(Stop::new(
            "E_WIFI",
            format!("{what} must have {least} to {most} bytes."),
        ));
    }
    if value
        .chars()
        .any(|c| (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)))
    {
        return Err(Stop::new(
            "E_WIFI",
            format!("{what} holds a control character."),
        ));
    }
    let mut out = vec![data.len() as u8];
    out.extend_from_slice(data);
    Ok(out)
}

pub fn wifi_packet(ssid: &str, password: &str) -> Outcome<Vec<u8>> {
    let mut payload = field(ssid, 1, 32, "The Wi-Fi name")?;
    payload.extend(field(password, 8, 63, "The Wi-Fi password")?);
    let mut body = vec![1, payload.len() as u8];
    body.extend(payload);
    let sum = checksum(&body);
    body.push(sum);
    Ok(body)
}

pub fn parse_result(data: &[u8]) -> bool {
    data.len() >= 3
        && data[0] == 1
        && data[1] as usize == data.len() - 3
        && checksum(&data[..data.len() - 1]) == data[data.len() - 1]
}

pub fn device_name(advertised: Option<&str>) -> Option<String> {
    let name = advertised?;
    let plain = name.bytes().all(|byte| (0x20..0x7f).contains(&byte));
    (name.starts_with("OpenDot") && name.len() <= 32 && plain).then(|| name.to_owned())
}

pub struct Nearby<K> {
    pub id: K,
    pub offers_setup: bool,
    pub name: Option<String>,
}

pub const SETTLE: Duration = Duration::from_secs(5);

pub fn find_echo<K: PartialEq>(
    limit: Duration,
    look: &mut dyn FnMut() -> Outcome<(Duration, Vec<Nearby<K>>)>,
) -> Outcome<(K, String)> {
    let mut found: Vec<(K, String)> = Vec::new();
    loop {
        let (elapsed, devices) = look()?;
        for device in devices.into_iter().filter(|device| device.offers_setup) {
            if let Some(name) = device_name(device.name.as_deref())
                && !found.iter().any(|(known, _)| *known == device.id)
            {
                found.push((device.id, name));
            }
        }
        if found.len() > 1 {
            return Err(Stop::new(
                "E_WIFI",
                "More than one OpenDot Echo offers the Wi-Fi setup service. Switch the others off and try again.",
            ));
        }
        if elapsed >= limit || (elapsed > SETTLE && !found.is_empty()) {
            return found.pop().ok_or_else(|| {
                Stop::new(
                    "E_WIFI",
                    "No Echo whose name starts with OpenDot was found by Bluetooth. Come closer and try again.",
                )
            });
        }
    }
}

pub fn provision(
    link: &mut dyn Gatt,
    ssid: &str,
    password: &str,
    on_state: &mut dyn FnMut(&str),
    limits: Limits,
) -> Outcome<()> {
    let mut packet = wifi_packet(ssid, password)?;
    let outcome = run(link, &packet, on_state, &limits);
    packet.fill(0);
    outcome
}

struct Progress {
    state: Option<u8>,
    done: bool,
    failure: Option<Stop>,
}

fn take(progress: &mut Progress, note: Notification, on_state: &mut dyn FnMut(&str)) {
    match note.uuid {
        STATE => {
            let state = note.data.first().copied().unwrap_or(0);
            if progress.state != Some(state) {
                progress.state = Some(state);
                on_state(state_name(state));
            }
        }
        ERROR => {
            let code = note.data.first().copied().unwrap_or(0) as usize;
            if code != 0 {
                let text = ERRORS
                    .get(code)
                    .copied()
                    .filter(|_| code < ERRORS.len())
                    .unwrap_or(ERRORS[0]);
                progress.failure = Some(Stop::new("E_WIFI", text));
            }
        }
        RESULT => {
            if parse_result(&note.data) {
                progress.done = true;
            } else {
                progress.failure = Some(Stop::new("E_WIFI", "The Echo sent a damaged answer."));
            }
        }
        _ => {}
    }
}

fn until(
    link: &mut dyn Gatt,
    progress: &mut Progress,
    on_state: &mut dyn FnMut(&str),
    ready: fn(&Progress) -> bool,
    limit: Duration,
    message: &str,
) -> Outcome<()> {
    let end = Instant::now() + limit;
    while !ready(progress) {
        if let Some(stop) = progress.failure.take() {
            return Err(stop);
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Stop::new("E_TIMEOUT", message));
        }
        if let Some(note) = link.next(left)? {
            take(progress, note, on_state);
        }
    }
    Ok(())
}

fn run(
    link: &mut dyn Gatt,
    packet: &[u8],
    on_state: &mut dyn FnMut(&str),
    limits: &Limits,
) -> Outcome<()> {
    let mut progress = Progress {
        state: None,
        done: false,
        failure: None,
    };
    link.subscribe(STATE)?;
    link.subscribe(ERROR)?;
    link.subscribe(RESULT)?;
    let first = link.read(STATE)?;
    take(
        &mut progress,
        Notification {
            uuid: STATE,
            data: first,
        },
        on_state,
    );
    if progress.state == Some(1) {
        until(
            link,
            &mut progress,
            on_state,
            |p| p.state != Some(1),
            limits.authorize,
            "The action button was not pressed in time.",
        )?;
    }
    if !matches!(progress.state, Some(2 | 4)) {
        return Err(Stop::new(
            "E_WIFI",
            "The Echo is busy with another request.",
        ));
    }
    link.write(COMMAND, packet)?;
    until(
        link,
        &mut progress,
        on_state,
        |p| p.done,
        limits.connect,
        "The Echo did not report a Wi-Fi connection in time.",
    )
}
