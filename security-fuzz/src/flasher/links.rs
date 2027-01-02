use crate::source::Source;
use opendot_flasher::api::{Outcome, Stop, UsbPipe};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::fastboot::Fastboot;
use opendot_flasher::core::improv::{
    COMMAND, ERROR, Gatt, Limits, Notification, RESULT, STATE, device_name, parse_result,
    provision, wifi_packet,
};
use opendot_flasher::core::improv::{Nearby, SETTLE, find_echo};
use opendot_flasher::core::plan::Plan;
use opendot_flasher::core::store::BytesSource;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Answer = Result<Vec<u8>, io::ErrorKind>;

struct Pipe {
    answers: VecDeque<Answer>,
    sent: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl UsbPipe for Pipe {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.sent.lock().expect("whole").push(data.to_vec());
        Ok(())
    }

    fn receive(&mut self, length: usize, _limit: Duration) -> io::Result<Vec<u8>> {
        assert_eq!(length, 64);
        match self.answers.pop_front() {
            Some(Ok(data)) => Ok(data),
            Some(Err(kind)) => Err(kind.into()),
            None => Ok(Vec::new()),
        }
    }
}

fn answer(source: &mut Source, good: &str, out: &mut VecDeque<Answer>) {
    let choice = source.byte();
    let text = match choice {
        0..8 => format!("FAIL{good}"),
        8..16 => {
            out.push_back(Ok(b"INFOworking".to_vec()));
            format!("OKAY{good}")
        }
        16..20 => format!("DATA{good}"),
        20..24 => format!("okay{good}"),
        24..28 => return out.push_back(Ok(Vec::new())),
        28..32 => return out.push_back(Err(io::ErrorKind::TimedOut)),
        32..36 => return out.push_back(Err(io::ErrorKind::BrokenPipe)),
        36..44 => {
            let other = source.pick(&[
                "",
                "-",
                "0",
                "0x0",
                "cannoli2",
                "phase3-ram-linux-7",
                "2",
                "0X10",
                " 64 ",
                "slot=b act=BOOT fit=ok rec=7 fc=0",
                "slot=a act=BOOT fit=ok rec=7 fc=0",
                "slot=b act=BOOT fit=ok rec=7 fc=1",
                "act=BOOT fit=ok rec=7 fc=0 slot=b slot",
                "ffffffffffffffffff",
            ]);
            format!("OKAY{other}")
        }
        44..48 => format!("OKAY{good}\0\0\0"),
        48..52 => format!("OKAY{good}{}", "z".repeat(64)),
        52..56 => "OK".to_owned(),
        56..60 => {
            let mut raw = b"OKAY".to_vec();
            raw.extend_from_slice(source.block());
            return out.push_back(Ok(raw));
        }
        _ => format!("OKAY{good}"),
    };
    out.push_back(Ok(text.into_bytes()));
}

struct Model<'a> {
    plan: &'a Plan,
    answers: VecDeque<Answer>,
    sent: Vec<Vec<u8>>,
}

fn figure(text: &str) -> Option<u64> {
    let text = text.trim();
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
    match hex {
        Some(digits) => u64::from_str_radix(digits, 16).ok(),
        None => text.parse().ok(),
    }
}

impl Model<'_> {
    fn reply(&mut self) -> Result<(String, String), &'static str> {
        loop {
            let data = match self.answers.pop_front() {
                Some(Ok(data)) if !data.is_empty() => data,
                _ => return Err("E_LINK"),
            };
            let line: Vec<char> = data.iter().take(64).map(|byte| *byte as char).collect();
            let kind: String = line.iter().take(4).collect();
            let value: String = line.iter().skip(4).collect();
            match kind.as_str() {
                "INFO" => {}
                "OKAY" | "FAIL" | "DATA" => {
                    return Ok((kind, value.trim_end_matches('\0').to_owned()));
                }
                _ => return Err("E_FASTBOOT"),
            }
        }
    }

    fn command(&mut self, line: &str) -> Result<String, &'static str> {
        self.sent.push(line.as_bytes().to_vec());
        match self.reply()? {
            (kind, value) if kind == "OKAY" => Ok(value),
            _ => Err("E_FASTBOOT"),
        }
    }

    fn gate(&mut self) -> Result<u64, &'static str> {
        let gate = &self.plan.device.gate;
        let (product, build, level) = (
            gate["product"].clone(),
            gate["opendot-build"].clone(),
            gate["opendot-el"].clone(),
        );
        if self.command("getvar:product")? != product {
            return Err("E_DEVICE");
        }
        if !self.command("getvar:opendot-build")?.starts_with(&build) {
            return Err("E_DEVICE");
        }
        if self.command("getvar:opendot-el")? != level {
            return Err("E_DEVICE");
        }
        figure(&self.command("getvar:max-download-size")?)
            .filter(|most| *most > 0)
            .ok_or("E_DEVICE")
    }

    fn boot(&mut self, image: &[u8]) -> Result<(), &'static str> {
        let most = self.gate()?;
        for name in ["getvar:opendot-ab", "getvar:opendot-oem"] {
            match self.command(name) {
                Err("E_LINK") => return Err("E_LINK"),
                Ok(value) if !value.is_empty() && value != "-" => return Err("E_POWER"),
                _ => {}
            }
        }
        if !self.plan.flasher_fits.contains(&sha(image)) {
            return Err("E_PACKAGE");
        }
        let size = image.len() as u64;
        if size > most || size > self.plan.limits.max_fit as u64 {
            return Err("E_SIZE");
        }
        let name = format!("{size:08x}");
        self.sent.push(format!("download:{name}").into_bytes());
        if self.reply()? != ("DATA".to_owned(), name) {
            return Err("E_FASTBOOT");
        }
        if !image.is_empty() {
            self.sent.push(image.to_vec());
        }
        if self.reply()?.0 != "OKAY" {
            return Err("E_FASTBOOT");
        }
        self.command("boot").map(|_| ())
    }

    fn dry_run(&mut self, seq: u32) -> Result<String, &'static str> {
        self.gate()?;
        self.command("oem board:ab-dryrun")?;
        let value = self.command("getvar:opendot-ab")?;
        let mut words = std::collections::BTreeMap::new();
        for word in value.split(' ') {
            let (key, held) = word.split_once('=').unwrap_or((word, ""));
            words.insert(key, held);
        }
        let seq = seq.to_string();
        let wanted = [
            ("slot", "b"),
            ("act", "BOOT"),
            ("fit", "ok"),
            ("rec", seq.as_str()),
            ("fc", "0"),
        ];
        if wanted
            .iter()
            .any(|(key, held)| words.get(key) != Some(held))
        {
            return Err("E_DRYRUN");
        }
        Ok(value)
    }
}

pub fn fastboot(data: &[u8]) {
    let mut source = Source::new(data);
    let mut plan = super::plan().clone();
    let image = source.block().to_vec();
    if source.byte() >= 32 {
        plan.flasher_fits.push(sha(&image));
    }
    if source.byte() < 32 {
        plan.limits.max_fit = 8;
    }
    let dry = source.byte() < 96;
    let seq = if source.bool() { 7 } else { source.u32() };
    let gate = &plan.device.gate;
    let mut goods = vec![
        gate["product"].clone(),
        format!("{}{}", gate["opendot-build"], source.pick(&["", "-g1234"])),
        gate["opendot-el"].clone(),
        source.pick(&["0x8000000", "300", "16"]).to_owned(),
    ];
    if dry {
        goods.push(String::new());
        goods.push(format!("slot=b act=BOOT fit=ok rec={seq} fc=0"));
    } else {
        goods.push(source.pick(&["", "-"]).to_owned());
        goods.push(source.pick(&["", "-"]).to_owned());
        goods.push(format!("{:08x}", image.len()));
        goods.push(String::new());
        goods.push(String::new());
    }
    let mut answers = VecDeque::new();
    for good in &goods {
        answer(&mut source, good, &mut answers);
    }
    let sent = Arc::new(Mutex::new(Vec::new()));
    let pipe = Pipe {
        answers: answers.clone(),
        sent: sent.clone(),
    };
    let mut model = Model {
        plan: &plan,
        answers,
        sent: Vec::new(),
    };
    let shared = Arc::new(plan.clone());
    let mut link = Fastboot::new(Box::new(pipe), shared);
    if dry {
        let found = link.dry_run(seq).map_err(|stop| stop.code);
        let wanted = model.dry_run(seq).map_err(str::to_owned);
        assert_eq!(found, wanted);
    } else {
        let mut seen = Vec::new();
        let found = link
            .boot(&BytesSource(image.clone()), &mut |at| seen.push(at))
            .map_err(|stop| stop.code);
        let wanted = model.boot(&image).map_err(str::to_owned);
        assert_eq!(found, wanted);
        let sent = sent.lock().expect("whole");
        let loaded = sent.iter().any(|data| data.starts_with(b"download:"));
        let started = sent.iter().any(|data| data == b"boot");
        assert!(!loaded || plan.flasher_fits.contains(&sha(&image)));
        assert!(!loaded || image.len() <= plan.limits.max_fit);
        assert_eq!(started && found.is_err(), started && wanted.is_err());
        assert!(found.is_err() || (loaded && started));
    }
    assert_eq!(*sent.lock().expect("whole"), model.sent);
}

type Calls = Arc<Mutex<Vec<(&'static str, Vec<u8>)>>>;

struct Radio {
    first: Outcome<Vec<u8>>,
    notes: VecDeque<Option<(&'static str, Vec<u8>)>>,
    calls: Calls,
}

impl Gatt for Radio {
    fn subscribe(&mut self, uuid: &'static str) -> Outcome<()> {
        self.calls.lock().expect("whole").push((uuid, Vec::new()));
        Ok(())
    }

    fn read(&mut self, uuid: &'static str) -> Outcome<Vec<u8>> {
        assert_eq!(uuid, STATE);
        self.first.clone()
    }

    fn write(&mut self, uuid: &'static str, data: &[u8]) -> Outcome<()> {
        self.calls
            .lock()
            .expect("whole")
            .push((uuid, data.to_vec()));
        Ok(())
    }

    fn next(&mut self, limit: Duration) -> Outcome<Option<Notification>> {
        assert!(!limit.is_zero());
        match self.notes.pop_front() {
            Some(note) => Ok(note.map(|(uuid, data)| Notification { uuid, data })),
            None => Err(Stop::new("E_LINK", "gone")),
        }
    }
}

fn packet(ssid: &str, password: &str) -> Option<Vec<u8>> {
    let plain = |text: &str| {
        text.chars()
            .all(|sign| !matches!(u32::from(sign), 0..0x20 | 0x7f..0xa0))
    };
    let sound = (1..=32).contains(&ssid.len())
        && (8..=63).contains(&password.len())
        && plain(ssid)
        && plain(password);
    sound.then(|| {
        let mut out = vec![1, (ssid.len() + password.len() + 2) as u8, ssid.len() as u8];
        out.extend_from_slice(ssid.as_bytes());
        out.push(password.len() as u8);
        out.extend_from_slice(password.as_bytes());
        let sum = out.iter().fold(0u32, |sum, byte| sum + u32::from(*byte));
        out.push((sum % 256) as u8);
        out
    })
}

fn result(data: &[u8]) -> bool {
    let Some((sum, body)) = data.split_last() else {
        return false;
    };
    body.len() >= 2
        && body[0] == 1
        && usize::from(body[1]) == body.len() - 2
        && body.iter().map(|byte| u32::from(*byte)).sum::<u32>() % 256 == u32::from(*sum)
}

fn name(state: u8) -> &'static str {
    [
        "unknown",
        "authorization",
        "authorized",
        "provisioning",
        "provisioned",
    ]
    .get(usize::from(state))
    .copied()
    .unwrap_or("unknown")
}

fn note(source: &mut Source) -> Option<(&'static str, Vec<u8>)> {
    Some(match source.byte() % 16 {
        0 => return None,
        1 => (STATE, Vec::new()),
        2..6 => (STATE, vec![source.byte() % 6]),
        6 => (ERROR, vec![0]),
        7 => (ERROR, vec![source.byte()]),
        8 => (ERROR, Vec::new()),
        9 => (RESULT, source.block().to_vec()),
        10 => (RESULT, vec![1, 0, 1]),
        11 => (COMMAND, source.block().to_vec()),
        12 => (SERVICE_LIKE, vec![1]),
        _ => {
            let mut body = vec![1];
            let urls = source.block();
            let urls = &urls[..urls.len().min(200)];
            body.push(urls.len() as u8);
            body.extend_from_slice(urls);
            let sum = body.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
            body.push(sum);
            (RESULT, body)
        }
    })
}

const SERVICE_LIKE: &str = "00467768-6228-2272-4663-277478268009";

type Heard = Vec<(u8, bool, Option<String>)>;

fn finding(source: &mut Source) {
    let limit = Duration::from_secs(source.below(30) as u64 + 1);
    let mut polls: VecDeque<(Duration, Vec<Nearby<u8>>)> = VecDeque::new();
    let mut elapsed = Duration::ZERO;
    for _ in 0..source.below(12) {
        elapsed += Duration::from_millis(u64::from(source.u16() % 4000));
        let mut devices = Vec::new();
        for _ in 0..source.below(4) {
            let name = match source.byte() % 4 {
                0 => Some("OpenDot kitchen".to_owned()),
                1 => Some("Other".to_owned()),
                2 => Some("OpenDot \u{e9}".to_owned()),
                _ => None,
            };
            devices.push(Nearby {
                id: source.byte() % 3,
                offers_setup: source.bool(),
                name,
            });
        }
        polls.push_back((elapsed, devices));
    }
    let script: Vec<(Duration, Heard)> = polls
        .iter()
        .map(|(at, list)| {
            (
                *at,
                list.iter()
                    .map(|one| (one.id, one.offers_setup, one.name.clone()))
                    .collect(),
            )
        })
        .collect();
    let mut left = polls;
    let mut look = || {
        left.pop_front()
            .ok_or_else(|| Stop::new("E_WIFI", "script ended"))
    };
    let outcome = find_echo(limit, &mut look);
    let mut found: Vec<(u8, String)> = Vec::new();
    let mut expected: Option<Result<(u8, String), bool>> = None;
    for (at, list) in &script {
        for (id, offers, name) in list {
            let named = device_name(name.as_deref());
            if let (true, Some(name)) = (*offers, named)
                && !found.iter().any(|(known, _)| known == id)
            {
                found.push((*id, name));
            }
        }
        if found.len() > 1 {
            expected = Some(Err(true));
            break;
        }
        if *at >= limit || (*at > SETTLE && !found.is_empty()) {
            expected = Some(match found.pop() {
                Some(one) => Ok(one),
                None => Err(false),
            });
            break;
        }
    }
    match (outcome, expected) {
        (Ok(got), Some(Ok(want))) => assert_eq!(got, want),
        (Err(stop), Some(Err(_))) => assert_eq!(stop.code, "E_WIFI"),
        (Err(stop), None) => assert_eq!(stop.text, "script ended"),
        (got, want) => panic!("{:?} against {:?}", got.is_ok(), want),
    }
}

pub fn improv(data: &[u8]) {
    let mut source = Source::new(data);
    if source.byte() % 4 == 3 {
        return finding(&mut source);
    }
    let words = [
        "Home",
        " ",
        "net",
        "0123456789",
        "\u{e9}",
        "\u{7f}",
        "\t",
        "\u{85}",
        "\u{a0}",
        "pass",
        "wordword",
        "x",
        "OpenDot",
        "-5F",
        "\u{1f600}",
    ];
    let ssid = source.text(&words);
    let password = source.text(&words);
    let wanted = packet(&ssid, &password);
    let made = wifi_packet(&ssid, &password);
    assert_eq!(made.as_ref().ok(), wanted.as_ref());
    assert!(
        made.as_ref().is_ok_and(|made| result(made))
            || made.is_err_and(|stop| stop.code == "E_WIFI")
    );
    let raw = source.block().to_vec();
    assert_eq!(parse_result(&raw), result(&raw));
    if let Some(made) = &wanted {
        assert!(parse_result(made));
        let mut bent = made.clone();
        let at = source.below(bent.len());
        bent[at] ^= 1 << source.below(8);
        assert!(!parse_result(&bent));
    }
    let label = source.text(&words);
    let known = label.starts_with("OpenDot")
        && label.len() <= 32
        && label.bytes().all(|byte| (0x20..0x7f).contains(&byte));
    assert_eq!(device_name(Some(&label)), known.then(|| label.clone()));
    assert_eq!(device_name(None), None);
    let first = match source.byte() {
        0..16 => Err(Stop::new("E_LINK", "gone")),
        16..32 => Ok(Vec::new()),
        _ => Ok(vec![source.byte() % 6]),
    };
    let notes: VecDeque<_> = (0..source.below(8)).map(|_| note(&mut source)).collect();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut radio = Radio {
        first: first.clone(),
        notes: notes.clone(),
        calls: calls.clone(),
    };
    let mut states = Vec::new();
    let limits = Limits {
        authorize: Duration::from_secs(600),
        connect: Duration::from_secs(600),
    };
    let found = provision(
        &mut radio,
        &ssid,
        &password,
        &mut |state| states.push(state.to_owned()),
        limits,
    );
    let found = found.map_err(|stop| stop.code);
    let calls = calls.lock().expect("whole");
    let Some(made) = wanted else {
        assert_eq!(found, Err("E_WIFI".to_owned()));
        assert!(calls.is_empty() && states.is_empty());
        return;
    };
    let mut told = Vec::new();
    let mut written = false;
    let walk = || -> Result<(), &'static str> {
        let mut state = first.map_err(|_| "E_LINK")?.first().copied().unwrap_or(0);
        told.push(name(state));
        let (mut done, mut failure) = (false, false);
        let mut notes = notes.into_iter();
        let mut wait = |state: &mut u8, done: &mut bool, told: &mut Vec<&str>, second: bool| {
            loop {
                if if second { *done } else { *state != 1 } {
                    return Ok(());
                }
                if failure {
                    return Err("E_WIFI");
                }
                match notes.next().ok_or("E_LINK")? {
                    Some((STATE, data)) => {
                        let next = data.first().copied().unwrap_or(0);
                        if next != *state {
                            *state = next;
                            told.push(name(next));
                        }
                    }
                    Some((ERROR, data)) => failure = data.first().is_some_and(|code| *code != 0),
                    Some((RESULT, data)) if result(&data) => *done = true,
                    Some((RESULT, _)) => failure = true,
                    _ => {}
                }
            }
        };
        wait(&mut state, &mut done, &mut told, false)?;
        if state != 2 && state != 4 {
            return Err("E_WIFI");
        }
        written = true;
        wait(&mut state, &mut done, &mut told, true)
    };
    let wanted = walk().map_err(str::to_owned);
    assert_eq!(found, wanted);
    assert_eq!(states, told);
    let writes: Vec<_> = calls.iter().filter(|(_, data)| !data.is_empty()).collect();
    assert_eq!(writes.len(), usize::from(written));
    assert!(
        writes
            .iter()
            .all(|(uuid, data)| *uuid == COMMAND && *data == made)
    );
    let heard: Vec<_> = calls.iter().take(3).map(|(uuid, _)| *uuid).collect();
    assert_eq!(heard, [STATE, ERROR, RESULT]);
}
