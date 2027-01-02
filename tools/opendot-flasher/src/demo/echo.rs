use super::samples::{BL2_RECORD, FLASH_TOOL, LEB, OOB, PAGE, PEB, Samples, ubi_image, word};
use crate::api::{Hardware, LinkKind, Outcome, Port, Stop, Trouble, UsbPipe};
use crate::core::bytes::{hex, random, sha};
use crate::core::fdt::fdt_size;
use crate::core::plan::{Plan, Slot};
use crate::core::record::{SlotRecord, decode_record, read_record, squashfs_length};
use crate::core::uboot::{Stamp, inspect_pair, inspect_uboot};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

const LOG: [&str; 3] = [
    "opendot-ramtest: up",
    "opendot-ramtest: watchdog open, fed every 5 s",
    "opendot-ramtest: no deadman, the watchdog is fed until a reset",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Runs {
    Linux,
    Loader,
    Flasher,
}

#[derive(Clone)]
struct Content {
    data: Vec<u8>,
    torn: bool,
}

struct Job {
    lines: Vec<String>,
    code: i32,
    started: Instant,
    lasts: Duration,
    cut: bool,
    snap: bool,
}

struct Transfer {
    mark: String,
    file: String,
    sum: String,
    size: usize,
    body: String,
}

struct State {
    runs: Runs,
    generation: u64,
    boot: String,
    volumes: BTreeMap<String, Content>,
    settings: BTreeMap<String, Vec<u8>>,
    first: Option<Vec<u8>>,
    attached: bool,
    unit: Option<String>,
    rollback: Vec<String>,
    files: BTreeMap<String, Vec<u8>>,
    script: String,
    helper: Vec<u8>,
    job: Option<Job>,
    trialed: bool,
    trouble: Option<Trouble>,
    access: BTreeMap<String, Vec<u8>>,
    changed: bool,
    read: BTreeSet<(usize, usize)>,
    breaks: Vec<(String, u32)>,
    cuts: Vec<String>,
}

pub struct Echo {
    samples: Samples,
    pace: Duration,
    speed: Option<u32>,
    state: Mutex<State>,
}

type Said = Result<Vec<String>, String>;

fn boot_id() -> String {
    let raw = hex(&random(16));
    format!(
        "{}-{}-{}-{}-{}",
        &raw[..8],
        &raw[8..12],
        &raw[12..16],
        &raw[16..20],
        &raw[20..]
    )
}

fn pack(settings: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut out = b"simulated userdata/opendot\n".to_vec();
    for (name, data) in settings {
        out.extend(format!("{name} {}\n", hex(data)).bytes());
    }
    out
}

fn unpack(data: &[u8]) -> BTreeMap<String, Vec<u8>> {
    String::from_utf8_lossy(data)
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (name, value) = line.split_once(' ')?;
            Some((name.to_owned(), crate::core::bytes::unhex(value).ok()?))
        })
        .collect()
}

fn describe(record: Option<&SlotRecord>) -> String {
    match record {
        None => "cache: no valid record, U-Boot starts slot a".to_owned(),
        Some(found) => format!(
            "cache: sequence {}, active {}, bootable {}{}, flags {}, max_fail {}, builds {} {}",
            found.seq,
            found.active.letter(),
            if found.flags & 1 != 0 { "a" } else { "" },
            if found.flags & 2 != 0 { "b" } else { "" },
            found.flags,
            found.max_fail,
            found.build_a,
            found.build_b
        ),
    }
}

fn proof(volume: &str, bytes: usize, sum: &str) -> String {
    format!("VERIFIED {volume} {bytes} bytes {sum}, upd_marker 0, corrupted 0")
}

fn mark_of(line: &str, name: &str) -> Option<String> {
    let rest = line.split_once(name)?.1.strip_prefix("''")?;
    Some(
        rest.chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect(),
    )
}

fn log_lines(line: &str) -> usize {
    line.split_once("$(busybox dmesg ")
        .and_then(|(_, rest)| rest.split('\'').nth(1))
        .map_or(0, |text| {
            LOG.iter().filter(|entry| entry.contains(text)).count()
        })
}

impl State {
    fn content(&self, name: &str) -> &[u8] {
        match self.volumes.get(name) {
            Some(volume) if !volume.torn => &volume.data,
            _ => &[],
        }
    }

    fn record(&self) -> Option<SlotRecord> {
        let data = self.content("cache");
        [data, data.get(LEB..).unwrap_or_default()]
            .iter()
            .filter_map(|copy| decode_record(copy))
            .max_by_key(|record| record.seq)
    }

    fn torn(&self, name: &str) -> bool {
        self.volumes.get(name).is_some_and(|volume| volume.torn)
    }

    fn power(&mut self) {
        self.runs = Runs::Linux;
        self.generation += 1;
        self.boot = boot_id();
        self.attached = false;
        self.unit = None;
        self.rollback = Vec::new();
        self.files = BTreeMap::new();
        self.script = String::new();
        self.helper = Vec::new();
        self.job = None;
    }
}

struct Tool<'a> {
    plan: &'a Plan,
    state: &'a mut State,
    cut: bool,
    lines: Vec<String>,
}

impl Tool<'_> {
    fn say(&mut self, line: impl Into<String>) {
        self.lines.push(format!("opendot-flash: {}", line.into()));
    }

    fn capacity(&self, name: &str) -> usize {
        self.plan.capacity(name).unwrap_or(0)
    }

    fn whole(&self, name: &str, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        out.resize(self.capacity(name), 0xff);
        out
    }

    fn holds(&self, name: &str, data: &[u8]) -> bool {
        self.state.content(name) == self.whole(name, data)
    }

    fn sound(&self, name: &str) -> bool {
        !self.state.torn(name)
            && match inspect_uboot(self.plan, self.state.content(name)) {
                Ok(None) => true,
                Ok(Some(stamp)) => name.ends_with(stamp.slot.letter()),
                Err(_) => false,
            }
    }

    fn update(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        let mut next = data.to_vec();
        let trouble = self.state.trouble;
        if trouble == Some(Trouble::Cut) && !data.is_empty() {
            self.state.trouble = None;
            self.cut = true;
            next.truncate(data.len() / 2);
        }
        if trouble == Some(Trouble::Flip) && !data.is_empty() {
            self.state.trouble = None;
            next[3] ^= 1;
        }
        let whole = self.whole(name, &next);
        self.state.changed = true;
        self.state.volumes.insert(
            name.to_owned(),
            Content {
                data: whole,
                torn: self.cut,
            },
        );
        if self.cut {
            return Err("the power was cut".to_owned());
        }
        Ok(())
    }

    fn file(&self, path: &str, sum: &str) -> Result<Vec<u8>, String> {
        let name = path.rsplit_once("/files/").map_or(path, |(_, name)| name);
        let data = self.state.files.get(name).cloned().unwrap_or_default();
        if sha(&data) != sum {
            return Err(format!(
                "REFUSED: {path} does not have the expected SHA-256"
            ));
        }
        Ok(data)
    }

    fn store(&mut self, name: &str, data: &[u8], sum: &str) -> Result<(), String> {
        if name != "cache" && self.holds(name, data) {
            self.say(format!("{name} already holds this file, not written again"));
        } else {
            let blank = match name.strip_prefix("system_") {
                Some(slot) => Some(format!("boot_{slot}")),
                None => (name == "cache").then(|| name.to_owned()),
            };
            if let Some(blank) = blank {
                self.say(format!("emptying {blank}"));
                self.update(&blank, &[])?;
                self.say(format!("{blank} is empty, upd_marker 0"));
            }
            self.say(format!("writing {name} ({} bytes)", data.len()));
            self.update(name, data)?;
        }
        if !self.holds(name, data) {
            return Err(format!(
                "FAILED: the readback of {name} differs, or its upd_marker is not 0"
            ));
        }
        self.say(proof(name, data.len(), sum));
        Ok(())
    }

    fn status(&mut self) {
        self.say("MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard");
        self.say("ubi0: 40 blocks, 1 bad, ro_mode 0");
        for volume in &self.plan.volumes {
            let torn = u8::from(self.state.torn(&volume.name));
            self.say(format!(
                "volume {} {} upd_marker {torn} corrupted 0",
                volume.id, volume.name
            ));
        }
        let unit = sha(self.state.content("idme_nand"));
        self.say(format!("unit {unit}"));
        self.say(describe(self.state.record().as_ref()));
    }

    fn attach(&mut self, wanted: &str) -> Result<(), String> {
        let now = sha(self.state.content("idme_nand"));
        if now != wanted {
            return Err(format!(
                "FAILED: this is another unit, its fingerprint is {now}; UBI stays as it was"
            ));
        }
        self.state.attached = true;
        self.state.unit = Some(now);
        self.status();
        Ok(())
    }

    fn slot_gate(&mut self, name: &str) -> Result<(), String> {
        let Some(slot) = name
            .strip_prefix("boot_")
            .or_else(|| name.strip_prefix("system_"))
        else {
            return Ok(());
        };
        let found = self.state.record();
        self.say(describe(found.as_ref()));
        if found.map_or("a", |record| record.active.letter()) == slot {
            return Err(format!(
                "REFUSED: slot {slot} is the one U-Boot starts, write the other slot first"
            ));
        }
        Ok(())
    }

    fn write(&mut self, name: &str, path: &str, sum: &str) -> Result<(), String> {
        if !self.state.rollback.is_empty() {
            return Err(
                "REFUSED: a rollback is in progress, use: opendot-flash rollback".to_owned(),
            );
        }
        let data = self.file(path, sum)?;
        self.slot_gate(name)?;
        if name == "cache" {
            let fresh = read_record(&data, LEB);
            let present = self.state.record().map_or(0, |record| record.seq);
            if fresh.is_none_or(|record| record.seq <= present) {
                return Err("REFUSED: the new sequence is not above the present one".to_owned());
            }
        }
        self.store(name, &data, sum)
    }

    fn pair(&mut self, words: &[&str], writing: bool) -> Result<(), String> {
        let [first, one, second, other] = words else {
            return Err("REFUSED: four words are needed".to_owned());
        };
        let halves = [self.file(first, one)?, self.file(second, other)?];
        inspect_pair(self.plan, &halves[0], &halves[1])
            .map_err(|stop| format!("REFUSED: {}", stop.text))?;
        if writing {
            let mut order = ["uboot_a", "uboot_b"];
            if !self.sound("uboot_b") && self.sound("uboot_a") {
                order.reverse();
            }
            self.say(format!("order: {}", order.join(" ")));
            for name in order {
                let at = usize::from(name == "uboot_b");
                self.store(name, &halves[at], [one, other][at])?;
            }
        }
        for (name, data) in ["uboot_a", "uboot_b"].iter().zip(&halves) {
            if !self.holds(name, data) {
                return Err(format!(
                    "FAILED: {name} does not hold this file, or its upd_marker is not 0"
                ));
            }
        }
        self.say(format!(
            "VERIFIED PAIR uboot_a {one} uboot_b {other}, one build for both slots"
        ));
        Ok(())
    }

    fn verify(&mut self, name: &str, length: &str, sum: &str) -> Result<(), String> {
        let size: usize = length.parse().unwrap_or(0);
        let data = self.state.content(name);
        let head = data.get(..size).unwrap_or_default();
        if data.is_empty() || sha(head) != sum || data[size..].iter().any(|byte| *byte != 0xff) {
            return Err(format!(
                "FAILED: {name} does not hold this content, or its upd_marker is not 0"
            ));
        }
        self.say(proof(name, size, sum));
        Ok(())
    }

    fn baseline(&mut self, path: &str) -> Result<(), String> {
        let Some(first) = self.state.first.clone() else {
            return Err(
                "REFUSED: userdata holds no first backup, provision has changed nothing".to_owned(),
            );
        };
        self.keep(path, &first);
        self.say(format!(
            "first backup of userdata/opendot: SHA-256 {} {path}",
            sha(&first)
        ));
        Ok(())
    }

    fn keep(&mut self, path: &str, data: &[u8]) {
        if let Some((_, name)) = path.rsplit_once("/files/") {
            self.state.files.insert(name.to_owned(), data.to_vec());
        }
    }

    fn provision(&mut self, backup: &str) -> Result<(), String> {
        if self.state.first.is_none() {
            let saved = pack(&self.state.settings);
            self.keep(backup, &saved);
            self.say(format!(
                "saved the first backup of userdata/opendot, also on userdata: SHA-256 {} {backup}",
                sha(&saved)
            ));
            self.state.first = Some(saved);
        } else {
            self.baseline(backup)?;
        }
        let staged: Vec<(String, Vec<u8>)> = self
            .state
            .files
            .iter()
            .filter_map(|(name, data)| {
                Some((name.strip_prefix("stage/")?.to_owned(), data.clone()))
            })
            .collect();
        for (name, data) in staged {
            self.state.settings.insert(name.clone(), data);
            self.say(format!("VERIFIED userdata/opendot/{name}"));
        }
        self.say("VERIFIED techo5-linux unchanged");
        Ok(())
    }

    fn begin_factory(&mut self, path: &str, sum: &str) -> Result<(), String> {
        if !self.state.rollback.is_empty() {
            return Err("REFUSED: a rollback is already in progress".to_owned());
        }
        self.file(path, sum)?;
        let mut order = ["uboot_b", "uboot_a"];
        if !self.sound("uboot_a") && self.sound("uboot_b") {
            order.reverse();
        }
        self.state.rollback = [
            "system_b", "boot_b", "system_a", "boot_a", "cache", order[0], order[1], "userdata",
        ]
        .iter()
        .map(|name| format!("{name} factory"))
        .collect();
        self.say(format!(
            "factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, {}, {}, userdata",
            order[0], order[1]
        ));
        Ok(())
    }

    fn access(&mut self, folder: &str) -> Result<(), String> {
        let name = folder
            .rsplit_once("/files/")
            .map_or(folder, |(_, name)| name);
        let prefix = format!("{name}/");
        let staged: Vec<(String, Vec<u8>)> = self
            .state
            .files
            .iter()
            .filter_map(|(file, data)| Some((file.strip_prefix(&prefix)?.to_owned(), data.clone())))
            .collect();
        if staged.len() != 4 {
            return Err("REFUSED: the folder does not hold the four access files".to_owned());
        }
        for (file, data) in staged {
            let path = match file.as_str() {
                "dropbear_ed25519_host_key" => format!("dropbear/{file}"),
                _ => file,
            };
            self.say(format!("VERIFIED userdata/techo5-linux/{path}"));
            self.state.access.insert(path, data);
        }
        self.say("VERIFIED the rest of userdata unchanged");
        Ok(())
    }

    fn access_check(&mut self) -> Result<(), String> {
        if !self.state.settings.is_empty() || self.state.first.is_some() {
            return Err("REFUSED: userdata already holds opendot".to_owned());
        }
        if !self.state.access.is_empty() {
            return Err("REFUSED: userdata already holds techo5-linux".to_owned());
        }
        self.say("VERIFIED userdata has no opendot and no techo5-linux");
        Ok(())
    }

    fn access_undo(&mut self) -> Result<(), String> {
        if !self.state.settings.is_empty() || self.state.first.is_some() {
            return Err(
                "REFUSED: userdata still holds opendot or its first backup, take them back first with: opendot-flash rollback"
                    .to_owned(),
            );
        }
        self.state.access.clear();
        self.say("VERIFIED userdata has no techo5-linux, the rest of userdata unchanged");
        Ok(())
    }

    fn begin(&mut self) {
        let mut order = ["uboot_a", "uboot_b"];
        if !self.sound("uboot_b") && self.sound("uboot_a") {
            order.reverse();
        }
        let named = self.state.record().map_or(Slot::A, |record| record.active);
        let (named, spare) = (named.letter(), named.other().letter());
        self.state.rollback = vec![
            order[0].to_owned(),
            order[1].to_owned(),
            format!("system_{spare}"),
            format!("boot_{spare}"),
            format!("cache only {spare}"),
            format!("system_{named}"),
            format!("boot_{named}"),
            "cache saved".to_owned(),
            "userdata".to_owned(),
        ];
        self.say(describe(self.state.record().as_ref()));
        self.say(format!(
            "rollback order: {}, {}, slot {spare}, a record for slot {spare} only, slot {named}, the saved cache, userdata",
            order[0], order[1]
        ));
    }

    fn rollback(&mut self, name: &str, path: &str, sum: &str) -> Result<(), String> {
        let step = self.state.rollback.first().cloned().unwrap_or_default();
        if step.split(' ').next() != Some(name) {
            return Err(format!("REFUSED: the next rollback step is {step}"));
        }
        let data = self.file(path, sum)?;
        if name == "userdata" {
            if self.state.first.take().is_some_and(|first| first != data) {
                return Err(format!("REFUSED: {path} is not the first backup"));
            }
            self.state.settings = unpack(&data);
            self.say("VERIFIED userdata/opendot restored, techo5-linux unchanged");
        } else {
            self.store(name, &data, sum)?;
        }
        self.state.rollback.remove(0);
        match self.state.rollback.first().cloned() {
            Some(next) => self.say(format!("next rollback step: {next}")),
            None => self.say("rollback finished"),
        }
        Ok(())
    }

    fn run(&mut self, words: &[&str]) -> Result<(), String> {
        if words.first() != Some(&"attach") && !self.state.attached {
            return Err("REFUSED: ubi0 is not attached, run: opendot-flash attach".to_owned());
        }
        match words {
            ["attach", unit] => self.attach(unit),
            ["status"] => {
                self.status();
                Ok(())
            }
            ["detach"] => {
                self.state.attached = false;
                self.state.unit = None;
                self.say("ubi0 is detached; go on with block status for a bench check, or end the session with: reboot -f, then cut the power for 10 s");
                Ok(())
            }
            ["verify", name, length, sum] => self.verify(name, length, sum),
            ["write", name, path, sum] => self.write(name, path, sum),
            ["write-pair", rest @ ..] => self.pair(rest, true),
            ["verify-pair", rest @ ..] => self.pair(rest, false),
            ["provision", _, backup] => self.provision(backup),
            ["baseline", path] => self.baseline(path),
            ["access", "check"] => self.access_check(),
            ["access", "undo", _] => self.access_undo(),
            ["access", folder] => self.access(folder),
            ["rollback", "factory", path, sum] => self.begin_factory(path, sum),
            ["rollback", "begin"] => {
                self.begin();
                Ok(())
            }
            ["rollback", name, path, sum] => self.rollback(name, path, sum),
            _ => Err("REFUSED: the simulator does not know this command".to_owned()),
        }
    }
}

impl Echo {
    pub fn new(samples: Samples, pace: Duration) -> Arc<Echo> {
        let volumes = samples
            .volumes
            .iter()
            .map(|(name, data)| {
                let content = Content {
                    data: data.clone(),
                    torn: false,
                };
                (name.clone(), content)
            })
            .collect();
        let settings = BTreeMap::from([("satellite.args".to_owned(), b"--volume 5\n".to_vec())]);
        let mut state = State {
            runs: Runs::Linux,
            generation: 0,
            boot: String::new(),
            volumes,
            settings,
            first: None,
            attached: false,
            unit: None,
            rollback: Vec::new(),
            files: BTreeMap::new(),
            script: String::new(),
            helper: Vec::new(),
            job: None,
            trialed: false,
            trouble: None,
            access: BTreeMap::new(),
            changed: false,
            read: BTreeSet::new(),
            breaks: Vec::new(),
            cuts: Vec::new(),
        };
        state.power();
        Arc::new(Echo {
            samples,
            pace,
            speed: None,
            state: Mutex::new(state),
        })
    }

    pub(super) fn factory(samples: Samples, speed: u32) -> Arc<Echo> {
        let volumes = samples
            .volumes
            .iter()
            .map(|(name, data)| {
                let content = Content {
                    data: data.clone(),
                    torn: false,
                };
                (name.clone(), content)
            })
            .collect();
        let echo = Echo::new(samples, Duration::ZERO);
        {
            let mut state = echo.lock();
            state.volumes = volumes;
            state.settings.clear();
        }
        let mut echo = Arc::into_inner(echo).expect("one owner");
        echo.speed = Some(speed.max(1));
        Arc::new(echo)
    }

    fn delay(&self, units: u32, millis: u64) {
        sleep(self.lasting(units, millis));
    }

    fn lasting(&self, units: u32, millis: u64) -> Duration {
        match self.speed {
            Some(speed) => Duration::from_millis(millis) / speed,
            None => self.pace * units,
        }
    }

    fn job_time(&self, words: &[&str]) -> Duration {
        let writes = matches!(words[0], "write" | "write-pair" | "provision" | "rollback");
        let millis = match words {
            ["write", name, ..] | ["rollback", name, ..] if name.starts_with("system_") => 8000,
            ["write", name, ..] if name.starts_with("boot_") => 4000,
            ["write-pair", ..] => 6000,
            ["rollback", ..] => 4000,
            ["verify-pair", ..] => 3000,
            ["write", ..] | ["provision", ..] | ["access", ..] => 2500,
            ["baseline", ..] => 1000,
            ["verify", ..] => 900,
            _ => 500,
        };
        self.lasting(if writes { 60 } else { 6 }, millis)
    }

    pub(super) fn runs(&self) -> Runs {
        self.lock().runs
    }

    pub(super) fn run_loader(&self) {
        let mut state = self.lock();
        state.power();
        state.runs = Runs::Loader;
    }

    pub fn break_at(&self, command: &str, after: u32) {
        self.lock().breaks.push((command.to_owned(), after));
    }

    pub fn cut_at(&self, command: &str) {
        self.lock().cuts.push(command.to_owned());
    }

    pub(super) fn access_file(&self, name: &str) -> Option<Vec<u8>> {
        self.lock().access.get(name).cloned()
    }

    pub(super) fn serial_port(self: &Arc<Self>) -> Outcome<Box<dyn Port>> {
        let state = self.lock();
        if state.runs != Runs::Flasher {
            return Err(Stop::new(
                "E_LINK",
                "No serial port of the flasher was found.",
            ));
        }
        Ok(Box::new(Line {
            echo: self.clone(),
            generation: state.generation,
            wire: Wire::default(),
        }))
    }

    pub(super) fn loader_pipe(self: &Arc<Self>) -> Outcome<Box<dyn UsbPipe>> {
        let state = self.lock();
        if state.runs != Runs::Loader {
            return Err(Stop::new("E_LINK", "No U-Boot was found."));
        }
        Ok(Box::new(Loader {
            echo: self.clone(),
            generation: state.generation,
            answers: VecDeque::new(),
            left: 0,
            image: Vec::new(),
            dry: String::new(),
        }))
    }

    pub fn samples(&self) -> &Samples {
        &self.samples
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn trouble(&self) -> Option<Trouble> {
        self.lock().trouble
    }

    pub fn set_trouble(&self, trouble: Option<Trouble>) {
        self.lock().trouble = trouble;
    }

    pub fn power(&self) {
        self.lock().power();
    }

    pub fn volume(&self, name: &str) -> Option<Vec<u8>> {
        let state = self.lock();
        let volume = state.volumes.get(name)?;
        (!volume.torn).then(|| volume.data.clone())
    }

    pub fn settings(&self) -> BTreeMap<String, Vec<u8>> {
        self.lock().settings.clone()
    }

    fn loader(
        &self,
        trouble: &mut Option<Trouble>,
        state: &State,
    ) -> Outcome<(&'static str, Option<Stamp>)> {
        let misc = state.content("misc");
        let priority = |at: usize| misc.get(BL2_RECORD + at).copied().unwrap_or(0) & 0x0f;
        let mut order = ["uboot_a", "uboot_b"];
        if priority(6) > priority(5) {
            order.reverse();
        }
        for name in order {
            let Ok(stamp) = inspect_uboot(&self.samples.plan, state.content(name)) else {
                continue;
            };
            if stamp.is_some() && name == "uboot_a" && *trouble == Some(Trouble::CopyB) {
                *trouble = None;
                continue;
            }
            return Ok((name, stamp));
        }
        Err(Stop::new(
            "E_DEMO",
            "The simulated Echo has no U-Boot that starts. On a real Echo this is the moment for the way back.",
        ))
    }

    pub fn start(&self, nonce: &str, trial: Option<Slot>) -> Outcome<String> {
        let mut state = self.lock();
        state.power();
        let mut trouble = state.trouble;
        let loader = self.loader(&mut trouble, &state)?;
        state.trouble = trouble;
        let record = state.record();
        let slot = record.as_ref().map_or(Slot::A, |record| record.active);
        let reason = if state.trialed {
            "trial-failed"
        } else {
            "normal"
        };
        state.trialed = trial.is_some();
        let slot = trial.unwrap_or(slot);
        let reason = if trial.is_some() { "trial" } else { reason };
        self.line_of(&state, loader, nonce, slot, reason, &self.samples.mac)
    }

    pub(super) fn report(&self, nonce: &str, trial: Option<Slot>, mac: &str) -> Outcome<String> {
        let state = self.lock();
        let record = state.record();
        let slot = trial.unwrap_or(record.as_ref().map_or(Slot::A, |record| record.active));
        let reason = if trial.is_some() { "trial" } else { "normal" };
        let loader = self.loader(&mut None, &state)?;
        self.line_of(&state, loader, nonce, slot, reason, mac)
    }

    fn line_of(
        &self,
        state: &State,
        (name, stamp): (&'static str, Option<Stamp>),
        nonce: &str,
        slot: Slot,
        reason: &str,
        mac: &str,
    ) -> Outcome<String> {
        let old = self
            .samples
            .plan
            .known_uboot
            .contains(&sha(state.content(name)));
        let record = state.record();
        let image = state.content(&format!("boot_{}", slot.letter()));
        let system = state.content(&format!("system_{}", slot.letter()));
        let whole = fdt_size(image).ok().and_then(|size| image.get(..size));
        let build = system
            .get(..96)
            .and_then(|head| squashfs_length(head).ok())
            .and_then(|length| system.get(..length))
            .map(|system| sha(system)[..16].to_owned());
        let named = record.as_ref().map(|record| match slot {
            Slot::A => record.build_a.clone(),
            Slot::B => record.build_b.clone(),
        });
        let (Some(whole), Some(build)) = (whole, build) else {
            return Err(Stop::new(
                "E_DEMO",
                "The simulated Echo has nothing to start in this slot. Use the way back.",
            ));
        };
        if named.is_some_and(|named| named != build) {
            return Err(Stop::new(
                "E_DEMO",
                "The simulated Echo did not start, its slot record names another system.",
            ));
        }
        let body = format!(
            "{nonce} slot={} reason={} trial={:08x} seq={:08x} fit={} uboot={} boot={} up=61 mac={}",
            word(slot.letter()),
            word(reason),
            u8::from(reason == "trial"),
            record.map_or(0, |record| record.seq),
            if old { "none".to_owned() } else { sha(whole) },
            stamp.map_or("none".to_owned(), |stamp| word(&stamp.id)),
            state.boot,
            sha(format!("{nonce}{mac}").as_bytes())
        );
        Ok(format!(
            "OPENDOT-REPORT 1 {body} sum={}",
            &sha(body.as_bytes())[..8]
        ))
    }

    fn flash(&self, state: &mut State, words: &[&str]) {
        let mut tool = Tool {
            plan: &self.samples.plan,
            state,
            cut: false,
            lines: Vec::new(),
        };
        let result = tool.run(words);
        if let Err(reason) = &result {
            tool.say(reason.clone());
        }
        let (lines, cut) = (tool.lines, tool.cut);
        state.job = Some(Job {
            lines,
            code: i32::from(result.is_err()),
            started: Instant::now(),
            lasts: self.job_time(words),
            cut,
            snap: false,
        });
    }

    fn image_now(&self, state: &State, pebs: usize) -> Vec<u8> {
        let contents = state
            .volumes
            .iter()
            .map(|(name, volume)| (name.clone(), volume.data.clone()))
            .collect();
        let marked = state
            .volumes
            .iter()
            .filter(|(_, volume)| volume.torn)
            .map(|(name, _)| name.clone())
            .collect();
        ubi_image(&self.samples.plan.volumes, &contents, &marked, pebs)
    }

    fn command(&self, state: &mut State, mark: &str, words: &[&str], wire: &mut Wire) -> Said {
        let number = |at: usize| -> Result<usize, String> {
            words
                .get(at)
                .and_then(|word| word.parse().ok())
                .ok_or_else(|| "E_ARGS number".to_owned())
        };
        let found = |state: &State, name: &str| -> Result<Vec<u8>, String> {
            state
                .files
                .get(name)
                .cloned()
                .ok_or_else(|| format!("E_NOFILE {name}"))
        };
        let job = match &state.job {
            None => "none",
            Some(job) if job.started.elapsed() < job.lasts => "running",
            Some(_) => "done",
        };
        let idle = |job: &str| {
            if job == "none" {
                Ok(())
            } else {
                Err(format!("E_BUSY {job}"))
            }
        };
        let kept = |state: &mut State, name: &str, data: Vec<u8>| {
            let line = format!("{} {}", data.len(), sha(&data));
            state.files.insert(name.to_owned(), data);
            line
        };
        Ok(vec![match words {
            ["hello"] => format!(
                "OK boot={} mem=350000 flash={} attached={} rolling={} job={job}",
                state.boot,
                sha(FLASH_TOOL),
                u8::from(state.attached),
                state
                    .rollback
                    .first()
                    .map_or("none".to_owned(), |step| step.replace(' ', "+")),
            ),
            ["mtd"] => {
                let last = self.samples.flash.len() - 1;
                let mut lines: Vec<String> = self
                    .samples
                    .flash
                    .iter()
                    .enumerate()
                    .map(|(index, part)| {
                        format!(
                            "MTD {index} {} {PEB} {PAGE} {OOB} {} {}",
                            part.size(),
                            if index == last { "0x400" } else { "0x0" },
                            part.name
                        )
                    })
                    .collect();
                lines.push("OK".to_owned());
                return Ok(lines);
            }
            ["stat", name, ..] => {
                let data = found(state, name)?;
                let limit = if words.len() > 2 {
                    number(2)?
                } else {
                    data.len()
                };
                let head = data
                    .get(..limit)
                    .ok_or_else(|| format!("E_SIZE {}", data.len()))?;
                format!("OK {} {}", data.len(), sha(head))
            }
            ["put", name, _, _, sum] => {
                let have = state.files.get(*name).map_or(0, Vec::len);
                if have != number(2)? {
                    return Err(format!("E_OFFSET {have}"));
                }
                wire.transfer = Some(Transfer {
                    mark: mark.to_owned(),
                    file: (*name).to_owned(),
                    sum: (*sum).to_owned(),
                    size: number(3)?,
                    body: String::new(),
                });
                "READY".to_owned()
            }
            ["get", name, _, _] => {
                let data = found(state, name)?;
                let (from, length) = (number(2)?, number(3)?);
                let part = data
                    .get(from..from + length)
                    .ok_or_else(|| format!("E_SIZE {}", data.len()))?;
                self.delay(2, 40);
                wire.say(mark, &format!("DATA {length} {}", sha(part)));
                for line in part.chunks(57) {
                    wire.raw(&STANDARD.encode(line));
                }
                "OK".to_owned()
            }
            ["rm", name] => {
                let inside = format!("{name}/");
                state
                    .files
                    .retain(|file, _| file != name && !file.starts_with(&inside));
                "OK".to_owned()
            }
            ["nand", _, _, _] => {
                idle(job)?;
                let index = number(1)?;
                let again = !state.read.insert((index, number(2)?));
                self.delay(6, if again { 300 } else { 1000 });
                let part = self.samples.flash.get(index).ok_or("E_ARGS mtd")?;
                let live = (self.speed.is_some() && index + 1 == self.samples.flash.len())
                    .then(|| self.image_now(state, part.size() / PEB));
                let whole = live.as_ref().unwrap_or(&part.raw);
                let raw = |bytes: usize| bytes / PAGE * (PAGE + OOB);
                let (from, length) = (raw(number(2)?), raw(number(3)?));
                let data = whole
                    .get(from..from + length)
                    .ok_or("E_READ range")?
                    .to_vec();
                format!("OK {}", kept(state, "chunk", data))
            }
            ["flash", rest @ ..] if !rest.is_empty() => {
                idle(job)?;
                self.flash(state, rest);
                "OK".to_owned()
            }
            ["poll"] => {
                let Some(own) = &state.job else {
                    return Ok(vec!["OK none - 0".to_owned()]);
                };
                let part =
                    own.started.elapsed().as_secs_f64() / own.lasts.as_secs_f64().max(f64::EPSILON);
                let shown = ((own.lines.len() as f64 * part) as usize).min(own.lines.len());
                let last = match shown {
                    0 => String::new(),
                    count => own.lines[count - 1].chars().take(200).collect(),
                };
                let state = if job == "done" {
                    format!("OK done {} {}", own.code, own.lines.len())
                } else {
                    format!("OK running - {shown}")
                };
                return Ok(vec![format!("LOG {last}"), state]);
            }
            ["log"] => {
                let lines = state
                    .job
                    .as_ref()
                    .map(|job| job.lines.clone())
                    .unwrap_or_default();
                let data = format!("{}\n", lines.join("\n")).into_bytes();
                format!("OK {}", kept(state, "log", data))
            }
            ["reap"] => {
                state.job = None;
                state.files.remove("log");
                "OK".to_owned()
            }
            ["presave"] => {
                idle(job)?;
                let ota = u8::from(state.settings.contains_key("ota/device.seed"));
                let data = pack(&state.settings);
                let line = kept(state, "presave.tar", data);
                format!("OK {line} {ota} {}", self.samples.mac)
            }
            ["helper"] => {
                let data = self.samples.helper.clone();
                format!("OK {}", kept(state, "reboot_arg", data))
            }
            ["reboot"] => {
                idle(job)?;
                if state.attached {
                    return Err("E_BUSY attached".to_owned());
                }
                wire.off = true;
                "OK".to_owned()
            }
            _ => return Err(format!("E_ARGS {}", words.join(" "))),
        }])
    }

    fn obey(&self, state: &mut State, mark: &str, words: &[&str], wire: &mut Wire) -> Said {
        let joined = words.join(" ");
        if let Some(at) = state.cuts.iter().position(|cut| joined.starts_with(cut)) {
            state.cuts.remove(at);
            state.trouble = Some(Trouble::Cut);
        }
        let mut broken = false;
        if let Some(at) = state
            .breaks
            .iter()
            .position(|(command, _)| joined.starts_with(command.as_str()))
        {
            if state.breaks[at].1 == 0 {
                state.breaks.remove(at);
                broken = true;
            } else {
                state.breaks[at].1 -= 1;
            }
        }
        let said = self.command(state, mark, words, wire);
        if broken {
            match (words.first(), state.job.as_mut()) {
                (Some(&"flash"), Some(job)) => job.snap = true,
                _ => wire.dead = true,
            }
        }
        said
    }

    fn line(&self, state: &mut State, line: &str, wire: &mut Wire) {
        if let Some(mut transfer) = wire.transfer.take() {
            if line != "." {
                transfer
                    .body
                    .push_str(line.strip_prefix(':').unwrap_or(line));
                wire.transfer = Some(transfer);
                return;
            }
            self.delay(1, 20);
            let data = STANDARD.decode(&transfer.body).unwrap_or_default();
            if data.len() != transfer.size || sha(&data) != transfer.sum {
                wire.say(&transfer.mark, "ERR E_HASH sum");
                return;
            }
            let file = state.files.entry(transfer.file).or_default();
            file.extend(data);
            let size = file.len();
            wire.say(&transfer.mark, &format!("OK {size}"));
            return;
        }
        if let Some(mark) = mark_of(line, "OD1B") {
            wire.raw(&format!("OD1B{mark}"));
        } else if let Some(mark) = mark_of(line, "OD1P") {
            wire.raw(&format!("OD1P{mark}.{}", sha(FLASH_TOOL)));
        } else if let Some(mark) = mark_of(line, "OD1W") {
            wire.raw(&format!("OD1W{mark}.{}", log_lines(line)));
        } else if let Some(mark) = mark_of(line, "OD1S") {
            let sum = if state.helper.is_empty() {
                String::new()
            } else {
                sha(&state.helper)
            };
            wire.raw(&format!("OD1S{mark}.{sum}"));
        } else if let Some(mark) = mark_of(line, "OD1C") {
            if line.starts_with("mkdir ") {
                state.script.clear();
            } else if let Some(rest) = line.strip_prefix("printf %s ") {
                state.script.push_str(rest.split(' ').next().unwrap_or(""));
            } else if line.starts_with("busybox base64 -d ") {
                state.helper = STANDARD.decode(&state.script).unwrap_or_default();
            }
            wire.raw(&format!("OD1C{mark}.0"));
        } else if let Some((_, rest)) = line.split_once("/od1.sh ") {
            let words: Vec<&str> = rest.split(' ').collect();
            let [mark, sum, words @ ..] = words.as_slice() else {
                return;
            };
            if sha(words.join(" ").as_bytes())[..8] != **sum {
                wire.say(mark, "ERR E_LINE sum");
                return;
            }
            match self.obey(state, mark, words, wire) {
                Ok(lines) => lines.iter().for_each(|line| wire.say(mark, line)),
                Err(reason) => wire.say(mark, &format!("ERR {reason}")),
            }
        }
    }
}

#[derive(Default)]
struct Wire {
    out: VecDeque<u8>,
    partial: Vec<u8>,
    transfer: Option<Transfer>,
    off: bool,
    dead: bool,
}

impl Wire {
    fn raw(&mut self, line: &str) {
        self.out.extend(line.bytes());
        self.out.push_back(b'\n');
    }

    fn say(&mut self, mark: &str, line: &str) {
        self.raw(&format!("OD1 {mark} {line}"));
    }
}

struct Line {
    echo: Arc<Echo>,
    generation: u64,
    wire: Wire,
}

impl Line {
    fn gone() -> io::Error {
        io::Error::new(
            io::ErrorKind::BrokenPipe,
            "the simulated Echo has restarted",
        )
    }
}

impl Port for Line {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if self.wire.dead {
            return Err(Self::gone());
        }
        let echo = self.echo.clone();
        let mut state = echo.lock();
        for byte in data {
            match byte {
                3 => {
                    self.wire.partial.clear();
                    self.wire.transfer = None;
                }
                b'\n' => {
                    if state.generation != self.generation {
                        return Err(Self::gone());
                    }
                    let line = std::mem::take(&mut self.wire.partial);
                    let line = String::from_utf8_lossy(&line).into_owned();
                    echo.line(&mut state, &line, &mut self.wire);
                    let cut = state
                        .job
                        .as_ref()
                        .is_some_and(|job| job.cut && job.started.elapsed() * 2 >= job.lasts);
                    if cut {
                        state.power();
                        self.wire.out.clear();
                        return Err(Self::gone());
                    }
                    if let Some(job) = state.job.as_mut()
                        && job.snap
                        && job.started.elapsed() * 2 >= job.lasts
                    {
                        job.snap = false;
                        self.wire.dead = true;
                    }
                    if self.wire.dead {
                        self.wire.out.clear();
                        return Err(Self::gone());
                    }
                }
                other => self.wire.partial.push(*other),
            }
        }
        if self.wire.off {
            state.power();
        }
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> io::Result<usize> {
        if self.wire.dead {
            return Err(Self::gone());
        }
        if self.wire.out.is_empty() {
            if self.echo.lock().generation != self.generation {
                return Err(Self::gone());
            }
            sleep(limit.min(Duration::from_millis(5)));
            return Ok(0);
        }
        let count = self.wire.out.len().min(buffer.len());
        for (slot, byte) in buffer.iter_mut().zip(self.wire.out.drain(..count)) {
            *slot = byte;
        }
        Ok(count)
    }
}

struct Loader {
    echo: Arc<Echo>,
    generation: u64,
    answers: VecDeque<String>,
    left: usize,
    image: Vec<u8>,
    dry: String,
}

impl Loader {
    fn answer(&mut self, line: &str) {
        let plan = &self.echo.samples.plan;
        let reply = if let Some(name) = line.strip_prefix("getvar:") {
            match name {
                "max-download-size" => "OKAY0x4000000".to_owned(),
                "opendot-ab" => format!("OKAY{}", self.dry),
                "opendot-oem" => "OKAY".to_owned(),
                _ => match plan.device.gate.get(name) {
                    Some(value) => format!("OKAY{value}"),
                    None => "FAILunknown variable".to_owned(),
                },
            }
        } else if let Some(size) = line.strip_prefix("download:") {
            self.left = usize::from_str_radix(size, 16).unwrap_or(0);
            self.image.clear();
            format!("DATA{size}")
        } else if line == "boot" {
            if plan.flasher_fits.contains(&sha(&self.image)) {
                let mut state = self.echo.lock();
                state.runs = Runs::Flasher;
                "OKAY".to_owned()
            } else {
                "FAILbad image".to_owned()
            }
        } else if line == "oem board:ab-dryrun" {
            self.echo.delay(0, 2000);
            let record = self.echo.lock().record();
            self.dry = record.map_or("rec=0 fc=0 slot=a act=BOOT fit=ok".to_owned(), |record| {
                format!(
                    "rec={} fc=0 slot={} act=BOOT fit=ok",
                    record.seq,
                    record.active.letter()
                )
            });
            "OKAY".to_owned()
        } else {
            "FAILunknown command".to_owned()
        };
        self.answers.push_back(reply);
    }

    fn present(&self) -> io::Result<()> {
        if self.echo.lock().generation != self.generation {
            return Err(Line::gone());
        }
        Ok(())
    }
}

impl UsbPipe for Loader {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.present()?;
        if self.left > 0 {
            self.echo.delay(2, 200);
            self.image.extend(data);
            self.left = self.left.saturating_sub(data.len());
            if self.left == 0 {
                self.answers.push_back("OKAY".to_owned());
            }
            return Ok(());
        }
        let line = String::from_utf8_lossy(data).into_owned();
        self.answer(&line);
        Ok(())
    }

    fn receive(&mut self, _length: usize, _limit: Duration) -> io::Result<Vec<u8>> {
        self.present()?;
        Ok(self
            .answers
            .pop_front()
            .map(String::into_bytes)
            .unwrap_or_default())
    }
}

pub struct Bench(pub Arc<Echo>);

impl Hardware for Bench {
    fn seen(&self) -> Option<LinkKind> {
        Some(if self.0.lock().runs == Runs::Flasher {
            LinkKind::Serial
        } else {
            LinkKind::Fastboot
        })
    }

    fn serial(&self) -> Outcome<Box<dyn Port>> {
        let state = self.0.lock();
        if state.runs != Runs::Flasher {
            return Err(Stop::new(
                "E_LINK",
                "No serial port of the flasher was found. The simulated Echo shows one only after the flasher has been loaded, so connect to U-Boot and load the flasher first.",
            ));
        }
        Ok(Box::new(Line {
            echo: self.0.clone(),
            generation: state.generation,
            wire: Wire::default(),
        }))
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        let mut state = self.0.lock();
        if state.runs == Runs::Flasher {
            return Err(Stop::new(
                "E_LINK",
                "The simulated Echo already runs the flasher. Connect to the running flasher instead.",
            ));
        }
        state.power();
        state.runs = Runs::Loader;
        Ok(Box::new(Loader {
            echo: self.0.clone(),
            generation: state.generation,
            answers: VecDeque::new(),
            left: 0,
            image: Vec::new(),
            dry: String::new(),
        }))
    }
}
