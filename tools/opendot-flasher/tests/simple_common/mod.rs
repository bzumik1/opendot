#![allow(dead_code, unused_imports)]

#[path = "../common/mod.rs"]
pub mod common;
pub mod cuts;

use common::{DEVICE, Hw, Mock, MockPipe, Usb, Wire, copy_tree};
use ed25519_dalek::{Signer, SigningKey};
pub use opendot_flasher::api::{
    Action, Backend, Go, Hardware, LinkKind, Outcome, PlugPhase, PlugWhy, Port, ProblemKind,
    ReleaseState, Screen, Simple, Stop, UsbPipe, Watch,
};
use opendot_flasher::core::access::Access;
use opendot_flasher::core::bytes::{hex, nonce, sha};
use opendot_flasher::core::keys::{api_key_file, noise_key, normal_mac};
use opendot_flasher::core::od1::Tuning;
use opendot_flasher::core::package::{Build, PACKAGE_FILES, approved_text};
use opendot_flasher::core::plan::Plan;
pub use opendot_flasher::core::plan::Slot;
use opendot_flasher::core::record::{NO_BUILD, build_id};
pub use opendot_flasher::core::record::{SlotRecord, record_image};
pub use opendot_flasher::core::release::{self, Fetch};
pub use opendot_flasher::core::simple::journal::SecondState;
pub use opendot_flasher::core::simple::journal::{self, Journal};
pub use opendot_flasher::core::simple::outside::{Answer, Clock, Disk, Disks, Login, Reach};
pub use opendot_flasher::core::simple::{CONFIRM, Outside, Phase, Setup, SimpleEngine};
use opendot_flasher::core::store::Digest;
use opendot_flasher::core::store::Store;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

pub const VOLUMES: [&str; 7] = [
    "boot_a", "boot_b", "system_a", "system_b", "cache", "uboot_a", "uboot_b",
];
pub const INSTALLER_LOG: &str = "opendot-ramtest: up
opendot-ramtest: watchdog open, fed every 5 s
opendot-ramtest: no deadman, the watchdog is fed until a reset
";
const DRY: &str = "slot=b act=BOOT fit=ok rec=2 fc=0";
const PASSWORD: &str = "a long passphrase";
pub const SSID: &str = "Test Network";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("os{}{}", &name[..1], &nonce()[..8]));
    fs::create_dir_all(&dir).unwrap();
    dir
}

static TEMPLATE: OnceLock<PathBuf> = OnceLock::new();
static MADE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

extern "C" fn sweep() {
    for path in MADE.lock().unwrap_or_else(|p| p.into_inner()).iter() {
        let _ = fs::remove_dir_all(path);
    }
}

fn keep_for_sweep(path: &Path) {
    let mut made = MADE.lock().unwrap_or_else(|p| p.into_inner());
    if made.is_empty() {
        unsafe { libc::atexit(sweep) };
    }
    made.push(path.to_path_buf());
}

fn device(args: &[&str], base: &Path) -> std::process::Output {
    Command::new("python3")
        .arg(DEVICE)
        .arg(args[0])
        .arg(base)
        .args(&args[1..])
        .output()
        .unwrap()
}

fn template() -> &'static Path {
    TEMPLATE.get_or_init(|| {
        let dir = scratch("template");
        keep_for_sweep(&dir);
        let base = dir.join("device");
        let made = device(&["factory"], &base);
        assert!(made.status.success(), "{:?}", made);
        fs::write(base.join("dmesg"), INSTALLER_LOG).unwrap();
        base
    })
}

fn fit(version: u32) -> Vec<u8> {
    let put =
        |out: &mut Vec<u8>, value: usize| out.extend_from_slice(&(value as u32).to_be_bytes());
    let name = b"anti-rollback-version\0";
    let mut structure = Vec::new();
    put(&mut structure, 1);
    put(&mut structure, 0);
    for value in [3, 4, 0, version as usize, 2, 9] {
        put(&mut structure, value);
    }
    let strings = 40 + structure.len();
    let mut out = Vec::new();
    for value in [
        0xd00d_feed,
        strings + name.len(),
        40,
        strings,
        0,
        17,
        16,
        0,
        name.len(),
        structure.len(),
    ] {
        put(&mut out, value);
    }
    out.extend_from_slice(&structure);
    out.extend_from_slice(name);
    out
}

pub fn release_files(base: &Path, serial: u32, key: u8) -> BTreeMap<String, Vec<u8>> {
    release_with(base, serial, key, "uboot")
}

pub fn release_with(base: &Path, serial: u32, key: u8, loader: &str) -> BTreeMap<String, Vec<u8>> {
    let package = base.join("package/0.9.1-a");
    let mut files: BTreeMap<&str, Vec<u8>> = BTreeMap::new();
    for name in PACKAGE_FILES {
        files.insert(name, fs::read(package.join(name)).unwrap());
    }
    let sums: String = PACKAGE_FILES
        .iter()
        .map(|name| format!("{}  0.9.1-a/{name}\n", sha(&files[name])))
        .collect();
    let digest = |name: &str| Digest {
        bytes: files[name].len() as u64,
        sha256: sha(&files[name]),
        full: String::new(),
    };
    let approver = [9u8; 32];
    let approved = approved_text(
        1,
        &[Build {
            version: "0.9.1-a".to_owned(),
            fit: digest("cannoli-612.itb"),
            system: digest("system-cannoli-base.sqfs"),
        }],
        &approver,
    );
    files.insert("ram-uboot", fit(2));
    files.insert("flasher", fs::read(base.join("flasher.itb")).unwrap());
    for (role, slot) in [("uboot_a", "a"), ("uboot_b", "b")] {
        let image = fs::read(base.join(format!("{loader}_{slot}.fit"))).unwrap();
        files.insert(role, image);
    }
    files.insert("sums", sums.into_bytes());
    files.insert("approved", approved.into_bytes());
    files.insert("reboot-arg", fs::read(base.join("helper")).unwrap());
    let listed: Vec<Value> = files
        .iter()
        .map(|(role, data)| {
            let name = if PACKAGE_FILES.contains(role) {
                (*role).to_owned()
            } else {
                format!("file-{role}")
            };
            json!({"role": role, "name": name, "bytes": data.len(), "sha256": sha(data)})
        })
        .collect();
    let document = json!({
        "version": 1,
        "product": "cannoli",
        "name": "1.0",
        "serial": serial,
        "files": listed,
        "approver": hex(&SigningKey::from_bytes(&approver).verifying_key().to_bytes()),
        "checked": {
            "uboot_a": sha(&files["uboot_a"]),
            "uboot_b": sha(&files["uboot_b"]),
            "system": sha(&files["system-cannoli-base.sqfs"]),
        },
    });
    let text = serde_json::to_vec(&document).unwrap();
    let signer = SigningKey::from_bytes(&[key; 32]);
    let signature = signer.sign(&[release::CONTEXT, &text].concat());
    let mut out: BTreeMap<String, Vec<u8>> = files
        .into_iter()
        .map(|(role, data)| {
            let name = if PACKAGE_FILES.contains(&role) {
                role.to_owned()
            } else {
                format!("file-{role}")
            };
            (name, data)
        })
        .collect();
    out.insert(release::JSON_NAME.to_owned(), text);
    out.insert(
        release::SIGNATURE_NAME.to_owned(),
        format!("{}\n", hex(&signature.to_bytes())).into_bytes(),
    );
    out
}

#[derive(Default)]
pub struct Server {
    pub files: Mutex<BTreeMap<String, Vec<u8>>>,
    pub offline: AtomicBool,
    pub raise: Mutex<Option<PathBuf>>,
}

impl Fetch for Server {
    fn pin(&self, _: Option<&str>) -> Outcome<()> {
        Ok(())
    }

    fn get(&self, name: &str, _: u64, sink: &mut dyn Write) -> Outcome<()> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(Stop::new("E_RELEASE", "no network"));
        }
        let data = self.files.lock().unwrap().get(name).cloned();
        let data = data.ok_or_else(|| Stop::new("E_RELEASE", "no such file"))?;
        if let Some(floor) = self.raise.lock().unwrap().as_ref() {
            private_dir(floor);
            private_file(&floor.join("release-serial"), b"9\n");
        }
        sink.write_all(&data)
            .map_err(|_| Stop::new("E_RELEASE", "not written"))
    }
}

#[derive(Default)]
pub struct Fast {
    pub offset: Mutex<Duration>,
    start: OnceLock<Instant>,
    pub person: Mutex<Weak<SimpleEngine>>,
    pub hands_off: AtomicBool,
    pub closing: AtomicBool,
    pub close_at_replug: AtomicBool,
    pub pulls: Mutex<Vec<u64>>,
    pub plugs: Mutex<Vec<PlugPhase>>,
    pub whys: Mutex<Vec<PlugWhy>>,
    pub revealed: Mutex<Option<Outcome<Option<String>>>>,
}

impl Fast {
    fn attend(&self) {
        let Some(engine) = self.person.lock().unwrap().upgrade() else {
            return;
        };
        if self.closing.load(Ordering::SeqCst) {
            engine.stop_waiting();
            return;
        }
        let Some(simple) = engine.snapshot().simple else {
            return;
        };
        if simple.screen == Screen::Done {
            let mut revealed = self.revealed.lock().unwrap();
            if revealed.is_none() {
                *revealed = Some(engine.act(Action::Reveal));
            }
        }
        if let Some(plug) = simple.plug {
            self.plugs.lock().unwrap().push(plug.phase);
            self.whys.lock().unwrap().push(plug.why);
        }
        if self.close_at_replug.load(Ordering::SeqCst)
            && simple
                .plug
                .is_some_and(|plug| plug.phase == PlugPhase::Replug)
        {
            engine.stop_waiting();
            return;
        }
        let asked = simple
            .plug
            .is_some_and(|plug| plug.phase == PlugPhase::Unplug);
        if !asked {
            return;
        }
        let mut pulls = self.pulls.lock().unwrap();
        if pulls.last() != Some(&simple.rev) {
            pulls.push(simple.rev);
        }
        drop(pulls);
        if self.hands_off.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        } else {
            engine.nudge(&Action::Simple {
                rev: simple.rev,
                run: Go::Unplugged { sure: false },
            });
        }
    }
}

impl Clock for Fast {
    fn now(&self) -> Instant {
        *self.start.get_or_init(Instant::now) + *self.offset.lock().unwrap()
    }

    fn sleep(&self, time: Duration) {
        *self.offset.lock().unwrap() += time;
        self.attend();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cut {
    Cable,
    Drop,
    Power,
    Dead,
}

#[derive(Default)]
pub struct World {
    pub running: Option<String>,
    pub cycles: usize,
    pub bl2_calls: usize,
    pub miss: Vec<usize>,
    pub cuts: Vec<(&'static str, Cut)>,
    pub cut_done: Vec<&'static str>,
    pub sent: Vec<String>,
    pub dry: Option<String>,
    pub no_flasher: bool,
    pub quiet: usize,
    pub wrong_key: bool,
    pub tamper: Option<(&'static str, String)>,
    pub tamper_from: usize,
    pub reports: usize,
    pub tried: usize,
    pub silent_after_try: bool,
    pub reach_down: bool,
    pub mute_after: Option<usize>,
    pub stays: bool,
    pub slow_return: bool,
    pub console: bool,
    pub wrong_key_at_send: bool,
    pub spoil: Option<(&'static str, &'static str)>,
    pub unknown_presence: bool,
    pub presence: VecDeque<Option<LinkKind>>,
    pub late_try: usize,
    pub tamper_until: Option<usize>,
    pub reads: usize,
    pub cut_after_reads: Option<(usize, Cut)>,
    pub windows: usize,
    pub returns: Vec<usize>,
    pub failed: Vec<usize>,
    pub blind: bool,
    pub changes: Option<(usize, &'static str)>,
    pub loader: bool,
}

struct Windows {
    world: Arc<Mutex<World>>,
    before: usize,
}

impl Watch for Windows {
    fn windows(&self) -> Option<usize> {
        let world = self.world.lock().unwrap();
        (!world.blind).then(|| world.windows - self.before)
    }
}

pub struct Echo {
    pub base: PathBuf,
    hw: Hw,
    pub world: Arc<Mutex<World>>,
    usb: Mutex<Usb>,
    pub disk: PathBuf,
    session: PathBuf,
}

fn generation(base: &Path) -> String {
    fs::read_to_string(base.join("generation")).unwrap_or_default()
}

fn power(base: &Path) {
    let done = device(&["power"], base);
    assert!(done.status.success(), "{done:?}");
}

fn finish_power_cut(base: &Path) {
    let end = Instant::now() + Duration::from_secs(10);
    while base.join("down").exists() {
        if Instant::now() > end {
            power(base);
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Bl2 {
    out: VecDeque<u8>,
    stage: usize,
    length: usize,
    got: Vec<u8>,
}

impl Port for Bl2 {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        match self.stage {
            0 => {
                self.out.push_back(0x5f);
                self.stage = 1;
            }
            1..=3 => {
                self.out.push_back(!data[0]);
                self.stage += 1;
            }
            4 => {
                self.out.push_back(0xd7);
                self.stage += 1;
            }
            5..=7 => {
                self.out.extend(data);
                if self.stage == 6 {
                    self.length = u32::from_be_bytes(data.try_into().unwrap()) as usize;
                }
                if self.stage == 7 {
                    self.out.extend([0, 0]);
                }
                self.stage += 1;
            }
            8 => {
                self.got.extend_from_slice(data);
                if self.got.len() >= self.length {
                    let (mut low, mut high) = (0, 0);
                    for pair in self.got.chunks(2) {
                        low ^= pair[0];
                        high ^= pair.get(1).copied().unwrap_or(0);
                    }
                    self.out.extend([high, low, 0, 0]);
                    self.stage += 1;
                }
            }
            9 => {
                self.out.push_back(0xd5);
                self.stage += 1;
            }
            _ => self.out.extend([0xff, 0xff, 0xff, 0xff, 0, 0]),
        }
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], _: Duration) -> io::Result<usize> {
        match self.out.pop_front() {
            Some(byte) => {
                buffer[0] = byte;
                Ok(1)
            }
            None => Ok(0),
        }
    }
}

#[derive(Default)]
struct Console {
    out: VecDeque<u8>,
}

impl Port for Console {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let text = String::from_utf8_lossy(data);
        for (mark, end) in [("echo OD1B''", ""), ("echo OD1P''", ".")] {
            if let Some((_, rest)) = text.split_once(mark) {
                let id: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
                let word = &mark[5..9];
                self.out.extend(format!("{word}{id}{end}\n").bytes());
            }
        }
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], _: Duration) -> io::Result<usize> {
        let count = buffer.len().min(self.out.len());
        for (slot, byte) in buffer.iter_mut().zip(self.out.drain(..count)) {
            *slot = byte;
        }
        Ok(count)
    }
}

struct Cable {
    inner: Box<dyn Port>,
    base: PathBuf,
    world: Arc<Mutex<World>>,
    lost: bool,
}

impl Port for Cable {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if self.lost {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let text = String::from_utf8_lossy(data).into_owned();
        let mut hit = None;
        {
            let mut world = self.world.lock().unwrap();
            if text.contains("od1.sh") {
                world.sent.push(text.clone());
            }
            world.reads += usize::from(text.contains(" nand "));
            let reads = world.reads;
            if text.contains(" hello")
                && let Some((_, cut)) = world.cut_after_reads.take_if(|(after, _)| reads >= *after)
            {
                hit = Some(cut);
            }
            if let Some(at) = world.cuts.iter().position(|(mark, _)| text.contains(mark)) {
                let (mark, cut) = world.cuts.remove(at);
                world.cut_done.push(mark);
                hit = Some(cut);
            }
            if let Some((_, file)) = world.spoil.filter(|(mark, _)| text.contains(mark)) {
                world.spoil = None;
                let uploaded = self.base.join("root").join(file);
                assert!(uploaded.is_file(), "{uploaded:?}");
                fs::write(uploaded, "spoiled\n").unwrap();
            }
        }
        match hit {
            None => self.inner.send(data),
            Some(Cut::Drop) => {
                self.inner.send(data)?;
                let started = self.base.join("root/run/od1/job/pid");
                let end = Instant::now() + Duration::from_secs(20);
                while !started.is_file() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(started.is_file(), "no job");
                self.lost = true;
                Err(io::ErrorKind::BrokenPipe.into())
            }
            Some(Cut::Cable) => {
                self.inner.send(data)?;
                std::thread::sleep(Duration::from_millis(1500));
                self.lost = true;
                Err(io::ErrorKind::BrokenPipe.into())
            }
            Some(Cut::Power) => {
                power(&self.base);
                self.lost = true;
                Err(io::ErrorKind::BrokenPipe.into())
            }
            Some(Cut::Dead) => {
                self.lost = true;
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
    }

    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> io::Result<usize> {
        if self.lost {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.inner.receive(buffer, limit)
    }
}

impl Echo {
    fn unseen_start(&self, planned: fn(&mut World) -> &mut Vec<usize>, call: usize) -> bool {
        let mut world = self.world.lock().unwrap();
        let calls = planned(&mut world);
        let Some(at) = calls.iter().position(|planned| *planned == call) else {
            return false;
        };
        calls.remove(at);
        world.windows += 1;
        true
    }

    fn flasher_alive(&self) -> bool {
        let world = self.world.lock().unwrap();
        world.running.as_deref() == Some(generation(&self.base).as_str())
    }
}

impl Hardware for Echo {
    fn watch(&self) -> Box<dyn Watch> {
        Box::new(Windows {
            world: self.world.clone(),
            before: self.world.lock().unwrap().windows,
        })
    }

    fn serial(&self) -> Outcome<Box<dyn Port>> {
        finish_power_cut(&self.base);
        if self.world.lock().unwrap().console {
            return Ok(Box::new(Console::default()));
        }
        let booted = self.usb.lock().unwrap().lock().unwrap().booted;
        if booted {
            self.usb.lock().unwrap().lock().unwrap().booted = false;
            let mut world = self.world.lock().unwrap();
            world.loader = false;
            if !world.no_flasher {
                world.running = Some(generation(&self.base));
            }
        }
        if !self.flasher_alive() {
            return Err(Stop::new("E_LINK", "no port"));
        }
        Ok(Box::new(Cable {
            inner: self.hw.serial()?,
            base: self.base.clone(),
            world: self.world.clone(),
            lost: false,
        }))
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        Ok(Box::new(MockPipe(self.usb.lock().unwrap().clone())))
    }

    fn seen(&self) -> Option<LinkKind> {
        if self.world.lock().unwrap().unknown_presence {
            return None;
        }
        if let Some(next) = self.world.lock().unwrap().presence.pop_front() {
            return next;
        }
        if self.world.lock().unwrap().stays {
            return Some(LinkKind::Serial);
        }
        if std::mem::take(&mut self.world.lock().unwrap().loader) {
            return Some(LinkKind::Fastboot);
        }
        let there = self.flasher_alive();
        if there {
            power(&self.base);
        }
        self.world.lock().unwrap().running = None;
        let next = self.world.lock().unwrap().bl2_calls + 1;
        if !there && self.unseen_start(|world| &mut world.returns, next) {
            power(&self.base);
        }
        Some(if there {
            LinkKind::Serial
        } else {
            LinkKind::None
        })
    }

    fn bl2(&self, limit: Duration, stop: &AtomicBool) -> Outcome<Box<dyn Port>> {
        let missed = {
            let mut world = self.world.lock().unwrap();
            world.bl2_calls += 1;
            world.windows += 1;
            world.miss.contains(&world.bl2_calls)
        };
        if limit == Duration::from_secs(60) {
            let end = Instant::now() + Duration::from_secs(20);
            while self.flasher_alive() {
                if stop.load(Ordering::SeqCst) || Instant::now() > end {
                    return Err(Stop::new("E_BL2", "not seen"));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        } else if self.flasher_alive() {
            power(&self.base);
        }
        finish_power_cut(&self.base);
        {
            let mut world = self.world.lock().unwrap();
            world.running = None;
            world.console = false;
        }
        let call = self.world.lock().unwrap().bl2_calls;
        if self.unseen_start(|world| &mut world.failed, call) {
            power(&self.base);
        }
        if let Some((at, name)) = self.world.lock().unwrap().changes
            && at == call
        {
            let volume = self.base.join("vol").join(name);
            let mut data = fs::read(&volume).unwrap();
            data[0] ^= 1;
            fs::write(volume, data).unwrap();
        }
        if missed {
            return Err(Stop::new("E_BL2", "not seen"));
        }
        let mut mock = Mock::new();
        let mut world = self.world.lock().unwrap();
        world.cycles += 1;
        world.loader = limit == Duration::from_secs(60);
        mock.dry = world.dry.clone().unwrap_or_else(|| DRY.to_owned());
        *self.usb.lock().unwrap() = Arc::new(Mutex::new(mock));
        Ok(Box::new(Bl2 {
            out: VecDeque::new(),
            stage: 0,
            length: 0,
            got: Vec::new(),
        }))
    }
}

pub fn tamper(line: &str, key: &str, value: &str) -> String {
    let (head, rest) = line.split_once("OPENDOT-REPORT 1 ").unwrap();
    let (body, _) = rest.trim_end().split_once(" sum=").unwrap();
    let body: Vec<String> = body
        .split(' ')
        .map(|word| match word.split_once('=') {
            Some((name, _)) if name == key => format!("{key}={value}"),
            _ => word.to_owned(),
        })
        .collect();
    let body = body.join(" ");
    format!(
        "{head}OPENDOT-REPORT 1 {body} sum={}",
        &sha(body.as_bytes())[..8]
    )
}

pub fn word(text: &str) -> String {
    format!("{}00", hex(text.as_bytes()))
}

impl Echo {
    fn try_a(&self) {
        let done = device(&["try-a"], &self.base);
        assert!(done.status.success(), "{done:?}");
    }
}

impl Reach for Echo {
    fn report(&self, login: &Login, command: &str) -> Outcome<Answer> {
        assert!(!login.key.is_empty() && !login.host_key.is_empty());
        let journal = fs::read_to_string(self.session.join(journal::NAME)).unwrap();
        let journal: Journal = serde_json::from_str(&journal).unwrap();
        let mac = journal.mac.unwrap().replace(':', "").to_lowercase();
        assert_eq!(login.names, [format!("opendot-{}.local", &mac[6..])]);
        {
            let mut world = self.world.lock().unwrap();
            if world.reach_down
                || (world.silent_after_try && world.tried > 0)
                || world.mute_after.is_some_and(|most| world.reports >= most)
            {
                return Ok(Answer::Silent);
            }
            if world.wrong_key {
                return Ok(Answer::WrongKey);
            }
            if world.quiet > 0 {
                world.quiet -= 1;
                return Ok(Answer::Silent);
            }
        }
        if self.flasher_alive() {
            return Ok(Answer::Silent);
        }
        let nonce = command
            .strip_prefix("n=")
            .and_then(|rest| rest.split_once(';'))
            .map(|(nonce, _)| nonce)
            .unwrap();
        let answer = device(&["boot", nonce], &self.base);
        if !answer.status.success() {
            return Ok(Answer::Silent);
        }
        let mut line = String::from_utf8(answer.stdout).unwrap().trim().to_owned();
        let late = self.world.lock().unwrap().late_try;
        if late > 0 && self.world.lock().unwrap().tried > 0 {
            self.world.lock().unwrap().late_try = late - 1;
            if late == 1 {
                self.try_a();
            }
        }
        let mut world = self.world.lock().unwrap();
        world.reports += 1;
        if let Some((key, value)) = &world.tamper
            && world.reports > world.tamper_from
            && world.tamper_until.is_none_or(|last| world.reports <= last)
        {
            line = tamper(&line, key, value);
        }
        Ok(Answer::Line(line))
    }

    fn send(&self, _: &Login, command: &str) -> Outcome<Answer> {
        assert!(command.contains("boot_id") && command.contains("try-a"));
        let journal = fs::read_to_string(self.session.join(journal::NAME)).unwrap();
        assert!(
            journal.contains("\"sent\":true"),
            "sent before it was saved"
        );
        if self.world.lock().unwrap().wrong_key_at_send {
            return Ok(Answer::WrongKey);
        }
        {
            let mut world = self.world.lock().unwrap();
            world.tried += 1;
            world.quiet = usize::from(world.slow_return);
        }
        if self.world.lock().unwrap().late_try == 0 {
            self.try_a();
        }
        Ok(Answer::Silent)
    }
}

impl Disks for Echo {
    fn list(&self, _: &Path) -> Vec<Disk> {
        vec![Disk {
            id: "stick".to_owned(),
            name: "Stick".to_owned(),
            free: 1 << 40,
            path: self.disk.clone(),
        }]
    }
}

type KillWhen = Box<dyn Fn(&Journal) -> bool + Send>;

pub struct Bench {
    pub root: PathBuf,
    pub base: PathBuf,
    pub session: PathBuf,
    pub plan: Arc<Plan>,
    pub echo: Arc<Echo>,
    pub server: Arc<Server>,
    pub clock: Arc<Fast>,
    pub kill_at: Arc<Mutex<Option<Phase>>>,
    kill_when: Arc<Mutex<Option<KillWhen>>>,
    pub every: Arc<Mutex<Option<BTreeSet<String>>>>,
    pub unsound: Arc<Mutex<Vec<String>>>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        if !std::thread::panicking() {
            let unsound = self.unsound.lock().unwrap();
            assert!(unsound.is_empty(), "{unsound:?}");
        }
    }
}

pub fn code<T: std::fmt::Debug>(result: Outcome<T>) -> String {
    match result {
        Ok(value) => panic!("expected a refusal, got {value:?}"),
        Err(stop) => stop.code,
    }
}

pub fn view(engine: &SimpleEngine) -> Simple {
    engine.snapshot().simple.unwrap()
}

pub fn go(engine: &SimpleEngine, run: Go) -> Outcome<Option<String>> {
    let rev = view(engine).rev;
    engine.act(Action::Simple { rev, run })
}

pub fn confirm(engine: &SimpleEngine) -> Outcome<Option<String>> {
    go(
        engine,
        Go::Check {
            confirm: CONFIRM.iter().map(|id| (*id).to_owned()).collect(),
        },
    )
}

pub fn install_form(engine: &SimpleEngine) -> Outcome<Option<String>> {
    go(
        engine,
        Go::Install {
            ssid: SSID.to_owned(),
            password: PASSWORD.to_owned(),
        },
    )
}

pub fn to_backup(engine: &SimpleEngine) {
    confirm(engine).unwrap();
    assert_eq!(view(engine).screen, Screen::Backup);
}

pub fn to_form(engine: &SimpleEngine) {
    to_backup(engine);
    go(engine, Go::Backup).unwrap();
    assert_eq!(view(engine).screen, Screen::Second);
    go(engine, Go::SecondSkip).unwrap();
    assert_eq!(view(engine).screen, Screen::Install);
}

pub fn restore(engine: &SimpleEngine) -> Outcome<Option<String>> {
    go(engine, Go::RestoreAsk)?;
    go(engine, Go::Restore { sure: true })
}

pub fn proceed(engine: &SimpleEngine) {
    for _ in 0..12 {
        if matches!(view(engine).screen, Screen::Done | Screen::Restored) {
            return;
        }
        step(engine);
    }
    panic!("no end: {:?}", view(engine));
}

impl Bench {
    pub fn new() -> Bench {
        let root = scratch("bench");
        let base = root.join("device");
        copy_tree(template(), &base);
        let disk = root.join("disk");
        fs::create_dir_all(&disk).unwrap();
        let disk = fs::canonicalize(&disk).unwrap();
        let mut plan = Plan::parse(&fs::read_to_string(base.join("plan.json")).unwrap()).unwrap();
        plan.release_keys = vec![hex(&SigningKey::from_bytes(&[5; 32])
            .verifying_key()
            .to_bytes())];
        let server = Arc::new(Server::default());
        *server.files.lock().unwrap() = release_files(&base, 3, 5);
        let echo = Arc::new(Echo {
            base: base.clone(),
            hw: Hw {
                base: base.clone(),
                wire: Arc::new(Mutex::new(Wire::default())),
                usb: Mutex::new(Arc::new(Mutex::new(Mock::new()))),
            },
            world: Arc::new(Mutex::new(World::default())),
            usb: Mutex::new(Arc::new(Mutex::new(Mock::new()))),
            disk,
            session: root.join("session"),
        });
        Bench {
            session: root.join("session"),
            base,
            root,
            plan: Arc::new(plan),
            echo,
            server,
            clock: Arc::new(Fast::default()),
            kill_at: Arc::new(Mutex::new(None)),
            kill_when: Arc::new(Mutex::new(None)),
            every: Arc::new(Mutex::new(None)),
            unsound: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        self.echo.world.lock().unwrap()
    }

    pub fn damage(&self, text: &'static str) {
        self.echo.hw.wire.lock().unwrap().damage = Some(text);
    }

    pub fn typed(&self, text: &str) -> usize {
        let wire = self.echo.hw.wire.lock().unwrap();
        String::from_utf8_lossy(&wire.log).matches(text).count()
    }

    pub fn started_normally(&self) {
        power(&self.base);
    }

    pub fn setup(&self) -> Setup {
        let kill = self.kill_at.clone();
        let kill_when = self.kill_when.clone();
        let every = self.every.clone();
        let disk = self.echo.disk.clone();
        let unsound = self.unsound.clone();
        let (session, at_save) = (self.session.clone(), self.root.join("at-save"));
        Setup {
            session: self.session.clone(),
            plan: self.plan.clone(),
            tuning: Tuning {
                root: self.base.join("root").to_string_lossy().into_owned(),
                idle: Duration::from_secs(15),
                poll: Duration::from_millis(50),
                ..Tuning::default()
            },
            outside: Outside {
                hardware: self.echo.clone(),
                fetch: self.server.clone(),
                reach: self.echo.clone(),
                clock: self.clock.clone(),
                disks: self.echo.clone(),
            },
            floor: self.root.join("data"),
            free_needed: 1,
            probe_bytes: 65536,
            observer: Some(Arc::new(move |store: &Store, phase| {
                let written = store.root().join(journal::NAME);
                let own = !store.root().starts_with(&disk);
                let saved = fs::read(&written).unwrap();
                if journal::parse(&saved).is_err() {
                    unsound
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&saved).into_owned());
                }
                if own
                    && kill_when
                        .lock()
                        .unwrap()
                        .take_if(|when| when(&serde_json::from_slice(&saved).unwrap()))
                        .is_some()
                {
                    panic!("killed in {phase:?}");
                }
                let mut kill = kill.lock().unwrap();
                if own && *kill == Some(phase) {
                    *kill = None;
                    drop(kill);
                    panic!("killed at {phase:?}");
                }
                drop(kill);
                let watching = every.lock().unwrap().is_some();
                let new = watching && {
                    let saved = format!("{own} {}", signature(&written));
                    every
                        .lock()
                        .unwrap()
                        .as_mut()
                        .is_some_and(|seen| seen.insert(saved))
                };
                if new {
                    let _ = fs::remove_dir_all(&at_save);
                    copy_tree(&session, &at_save);
                    panic!("killed after a save in {phase:?}");
                }
            })),
        }
    }

    pub fn engine(&self) -> Arc<SimpleEngine> {
        let open = || catch_unwind(AssertUnwindSafe(|| SimpleEngine::open(self.setup())));
        let engine = loop {
            if let Ok(opened) = open() {
                break Arc::new(opened.unwrap());
            }
        };
        *self.clock.person.lock().unwrap() = Arc::downgrade(&engine);
        engine
    }

    pub fn journal(&self) -> Journal {
        serde_json::from_slice(&fs::read(self.session.join(journal::NAME)).unwrap()).unwrap()
    }

    pub fn volume(&self, name: &str) -> Vec<u8> {
        fs::read(self.base.join("vol").join(name)).unwrap()
    }

    pub fn factory(&self, name: &str) -> Vec<u8> {
        fs::read(template().join("vol").join(name)).unwrap()
    }

    pub fn is_factory(&self) {
        for name in VOLUMES {
            assert!(self.volume(name) == self.factory(name), "{name} differs");
        }
        let user = self.base.join("userdata");
        for gone in [
            "techo5-linux",
            "techo5-linux.new",
            "opendot",
            "opendot.before.tar",
        ] {
            assert!(!user.join(gone).exists(), "{gone} is left");
        }
        assert!(user.join("data/factory.prop").is_file());
    }

    pub fn untouched(&self) {
        self.is_factory();
        let sent = self.world().sent.join("");
        for word in [
            "flash write",
            "flash access",
            "flash provision",
            "flash write-pair",
            "flash rollback system",
        ] {
            assert!(!sent.contains(word), "{word} was sent");
        }
    }

    pub fn is_installed(&self) {
        let release = self.server.files.lock().unwrap().clone();
        for (volume, file) in [
            ("system_a", "system-cannoli-base.sqfs"),
            ("system_b", "system-cannoli-base.sqfs"),
            ("boot_a", "cannoli-612.itb"),
            ("boot_b", "cannoli-612.itb"),
            ("uboot_a", "file-uboot_a"),
            ("uboot_b", "file-uboot_b"),
        ] {
            assert!(self.volume(volume).starts_with(&release[file]), "{volume}");
        }
        assert!(self.base.join("userdata/techo5-linux/wlan-mac").is_file());
        assert!(self.base.join("userdata/opendot/api.key").is_file());
    }
}

const SAME_IN_A_RUN: [&str; 4] = ["factory_list", "release", "unit", "volumes"];

pub fn signature(record: &Path) -> String {
    let data = fs::read(record).unwrap();
    let mut state: Value = serde_json::from_slice(&data).unwrap();
    let fields = state.as_object_mut().unwrap();
    fields.remove("revision");
    let capped = |value: &mut Value, most: u64| {
        if let Some(list) = value.as_array_mut() {
            let extra = list.len().saturating_sub(most as usize);
            list.drain(..extra);
        } else if let Some(count) = value.as_u64() {
            *value = Value::from(count.min(most));
        }
    };
    capped(&mut fields["cold_starts"], 3);
    capped(&mut fields["dump"], 3);
    capped(&mut fields["later"], 2);
    renamed(&mut state, &mut Vec::new());
    state.to_string()
}

fn renamed(value: &mut Value, seen: &mut Vec<String>) {
    match value {
        Value::Array(list) => list.iter_mut().for_each(|item| renamed(item, seen)),
        Value::Object(map) => map
            .iter_mut()
            .filter(|(key, _)| !SAME_IN_A_RUN.contains(&key.as_str()))
            .for_each(|(_, item)| renamed(item, seen)),
        Value::String(text) if differs_in_every_run(text) => {
            let at = seen.iter().position(|old| old == text).unwrap_or_else(|| {
                seen.push(text.clone());
                seen.len() - 1
            });
            *text = format!("#{at}");
        }
        _ => {}
    }
}

fn differs_in_every_run(text: &str) -> bool {
    let hex = |b: u8| b.is_ascii_hexdigit();
    (text.len() == 36 && text.bytes().all(|b| hex(b) || b == b'-'))
        || (text.len() == 64 && text.bytes().all(hex))
        || (text.len() == 17 && text.bytes().all(|b| hex(b) || b == b':'))
        || text.contains('/')
}

fn backed_up() -> &'static Path {
    static SESSION: OnceLock<PathBuf> = OnceLock::new();
    SESSION.get_or_init(|| {
        let dir = scratch("session");
        keep_for_sweep(&dir);
        let bench = Bench::new();
        let engine = bench.engine();
        to_backup(&engine);
        go(&engine, Go::Backup).unwrap();
        assert_eq!(view(&engine).screen, Screen::Second);
        drop(engine);
        let kept = dir.join("session");
        copy_tree(&bench.session, &kept);
        kept
    })
}

pub const OLD_BOOT: &str = "00000000-0000-0000-0000-000000000000";
pub const FIRST_BOOT: &str = "11111111-1111-1111-1111-111111111111";
pub const TRIAL_BOOT: &str = "22222222-2222-2222-2222-222222222222";

fn private_dir(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn private_file(path: &Path, data: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, data).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

impl Bench {
    pub fn boot_id(&self) -> String {
        fs::read_to_string(self.base.join("root/proc/sys/kernel/random/boot_id"))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn capacity(&self, volume: &str) -> usize {
        self.plan.capacity(volume).unwrap()
    }

    pub fn put_volume(&self, name: &str, data: &[u8]) {
        let mut full = data.to_vec();
        full.resize(self.capacity(name), 0xff);
        fs::write(self.base.join("vol").join(name), full).unwrap();
    }

    fn record(&self, seq: u32) -> Vec<u8> {
        let system = self.server.files.lock().unwrap()["system-cannoli-base.sqfs"].clone();
        let build = build_id(&system).unwrap();
        let record = SlotRecord {
            seq,
            active: Slot::B,
            flags: if seq == 1 { 6 } else { 7 },
            max_fail: 3,
            build_a: if seq == 1 {
                NO_BUILD.to_owned()
            } else {
                build.clone()
            },
            build_b: build,
        };
        record_image(&record, self.plan.leb()).unwrap()
    }

    fn write_volumes(&self, phase: Phase) {
        let release = self.server.files.lock().unwrap().clone();
        for (volume, file, step) in [
            ("system_b", "system-cannoli-base.sqfs", Phase::SystemB),
            ("boot_b", "cannoli-612.itb", Phase::BootB),
            ("system_a", "system-cannoli-base.sqfs", Phase::SystemA),
            ("boot_a", "cannoli-612.itb", Phase::BootA),
            ("uboot_a", "file-uboot_a", Phase::Pair),
            ("uboot_b", "file-uboot_b", Phase::Pair),
        ] {
            if phase > step {
                self.put_volume(volume, &release[file]);
            }
        }
        if phase == Phase::BootB {
            self.put_volume("boot_b", &[]);
        }
        if phase == Phase::BootA {
            self.put_volume("boot_a", &[]);
        }
        if phase > Phase::Record2 {
            self.put_volume("cache", &self.record(2));
        } else if phase > Phase::Record1 {
            self.put_volume("cache", &self.record(1));
        }
    }

    fn write_userdata(&self, phase: Phase) {
        let user = self.base.join("userdata");
        let unit = self.session.join("unit");
        if phase > Phase::Access {
            private_dir(&user.join("techo5-linux"));
            private_dir(&user.join("techo5-linux/dropbear"));
            for (name, to) in [
                ("wpa_supplicant.conf", "wpa_supplicant.conf"),
                ("authorized_keys", "authorized_keys"),
                (
                    "dropbear_ed25519_host_key",
                    "dropbear/dropbear_ed25519_host_key",
                ),
                ("wlan-mac", "wlan-mac"),
            ] {
                let data = fs::read(unit.join("access").join(name)).unwrap();
                private_file(&user.join("techo5-linux").join(to), &data);
            }
        }
        if phase > Phase::Provision {
            private_dir(&user.join("opendot"));
            let key = fs::read(unit.join("stage/api.key")).unwrap();
            private_file(&user.join("opendot/api.key"), &key);
            private_file(&user.join("opendot.before.tar"), &[0; 1024]);
        }
    }

    pub fn at(phase: Phase) -> Bench {
        let bench = Bench::new();
        bench.reach(phase);
        bench
    }

    pub fn reach(&self, phase: Phase) {
        copy_tree(backed_up(), &self.session);
        private_dir(&self.session);
        let record = fs::read(self.session.join(journal::NAME)).unwrap();
        let mut state: Journal = serde_json::from_slice(&record).unwrap();
        let restoring = matches!(phase, Phase::Restore | Phase::Cleanup | Phase::Restored);
        let at = if restoring { Phase::VerifyAll } else { phase };
        let boot = self.boot_id();
        state.phase = phase;
        state.second.state = if at > Phase::Second {
            SecondState::Declined
        } else {
            SecondState::None
        };
        state.cold_starts = vec![boot.clone()];
        state.accepting = None;
        if at < Phase::Read {
            state.dump = 0;
            state.unit = None;
            state.unit_locked = false;
        }
        if at > Phase::Accept {
            state.acceptance = Some(journal::Proof {
                boot_id: OLD_BOOT.to_owned(),
                order: journal::ORDER.to_owned(),
            });
            state.cold_starts = vec![OLD_BOOT.to_owned(), boot.clone()];
        }
        if at == Phase::Cycle2 {
            state.acceptance = Some(journal::Proof {
                boot_id: boot.clone(),
                order: journal::ORDER.to_owned(),
            });
            state.cold_starts = vec![boot.clone()];
        }
        state.accepting = state.acceptance.as_ref().map(|proof| proof.boot_id.clone());
        if at > Phase::Form {
            let access = Access::make(SSID, PASSWORD).unwrap();
            let store = Store::open_session(&self.session).unwrap();
            access.save(&store, "unit").unwrap();
            let mac = access.wlan_mac.trim().to_owned();
            let key = api_key_file(&normal_mac(&mac).unwrap(), &noise_key().unwrap());
            store.save("unit/stage/api.key", &key).unwrap();
            for path in journal::FILES {
                let data = store.load(path, None).unwrap();
                state.files.insert(path.to_owned(), sha(&data));
            }
            state.mac = Some(mac);
        }
        state.attached = at > Phase::Accept;
        state.written = at > Phase::Access;
        state.nand_start = at > Phase::Cycle4;
        match at {
            Phase::BootB => drop(state.damaged.insert("boot_b".to_owned())),
            Phase::BootA => drop(state.damaged.insert("boot_a".to_owned())),
            _ => {}
        }
        if at > Phase::Baseline {
            state.baseline = Some(journal::Sum {
                bytes: 1024,
                sha256: sha(&[0; 1024]),
            });
        }
        if at == Phase::Trial {
            state.trial = Some(journal::Trial {
                boot_before: FIRST_BOOT.to_owned(),
                ..journal::Trial::default()
            });
        }
        if at == Phase::Done {
            state.trial = Some(journal::Trial {
                boot_before: FIRST_BOOT.to_owned(),
                sent: true,
                boot_a: Some(TRIAL_BOOT.to_owned()),
                seen_a: true,
                back_b: true,
            });
            state.result = Some(journal::Ending {
                started: true,
                reserve: Some(journal::Reserve::Checked),
            });
        }
        if restoring {
            state.restore = Some(journal::Back {
                from: at,
                volumes_done: phase != Phase::Restore,
                redone: false,
                verified: phase != Phase::Restore,
            });
        }
        self.write_userdata(at);
        self.write_volumes(at);
        let done = device(&["ubidetach"], &self.base);
        assert!(done.status.success(), "{done:?}");
        private_file(
            &self.session.join(journal::NAME),
            &serde_json::to_vec(&state).unwrap(),
        );
        if phase < Phase::FirstReport {
            self.world().running = Some(generation(&self.base));
        }
    }

    pub fn slow_down(&mut self, command: &str) {
        self.before(command, "sleep 4");
    }

    pub fn before(&mut self, command: &str, action: &str) {
        let tool = self.base.join("root/bin/opendot-flash");
        let script = fs::read_to_string(&tool).unwrap();
        let (first, rest) = script.split_once('\n').unwrap();
        let script = format!("{first}\ncase \"$1 $2\" in \"{command}\") {action} ;; esac\n{rest}");
        fs::write(&tool, &script).unwrap();
        let mut plan = (*self.plan).clone();
        plan.flash_tools.push(sha(script.as_bytes()));
        self.plan = Arc::new(plan);
    }

    pub fn fault(&self, faults: Value) {
        fs::write(
            self.base.join("faults.json"),
            serde_json::to_vec(&faults).unwrap(),
        )
        .unwrap();
    }

    pub fn back_to_the_save(&self) {
        let at_save = self.root.join("at-save");
        if at_save.is_dir() {
            fs::remove_dir_all(&self.session).unwrap();
            fs::rename(at_save, &self.session).unwrap();
        }
    }

    pub fn kill_when(&self, when: impl Fn(&Journal) -> bool + Send + 'static) {
        *self.kill_when.lock().unwrap() = Some(Box::new(when));
    }

    pub fn kill(&self, phase: Phase) {
        *self.kill_at.lock().unwrap() = Some(phase);
    }

    pub fn sent(&self) -> String {
        self.world().sent.join("")
    }

    pub fn run_until(&self, engine: &SimpleEngine, phase: Phase) {
        self.kill(phase);
        for _ in 0..12 {
            if self.kill_at.lock().unwrap().is_none() {
                return;
            }
            step(engine);
        }
        panic!("{phase:?} not reached: {:?}", view(engine));
    }
}

pub fn step(engine: &SimpleEngine) {
    let now = view(engine);
    let result = match now.screen {
        Screen::Check => confirm(engine),
        Screen::Backup => go(engine, Go::Backup),
        Screen::Second => go(engine, Go::SecondSkip),
        Screen::Install => install_form(engine),
        Screen::Stopped => match now.problem.as_ref().map(|p| p.kind) {
            Some(ProblemKind::Retry) => go(engine, Go::Retry),
            Some(ProblemKind::Plug) => power_cycle(engine),
            _ => panic!("stopped: {now:?}"),
        },
        _ => panic!("unexpected screen: {now:?}"),
    };
    if let Err(stop) = result {
        eprintln!("step: {stop}");
    }
}

pub fn power_cycle(engine: &SimpleEngine) -> Outcome<Option<String>> {
    match go(engine, Go::Unplugged { sure: false }) {
        Err(stop) if stop.code == "E_CONFIRM" => {
            assert_eq!(stopped(engine).1, ProblemKind::Plug);
            go(engine, Go::Unplugged { sure: true })
        }
        other => other,
    }
}

pub fn follow(engine: &SimpleEngine) -> Outcome<Option<String>> {
    match stopped(engine).1 {
        ProblemKind::Retry => go(engine, Go::Retry),
        ProblemKind::Plug => power_cycle(engine),
        kind => panic!("the page offers {kind:?}: {:?}", view(engine)),
    }
}

pub fn stopped(engine: &SimpleEngine) -> (String, ProblemKind) {
    let now = view(engine);
    assert_eq!(now.screen, Screen::Stopped, "{now:?}");
    let problem = now.problem.unwrap();
    (problem.code, problem.kind)
}

impl Bench {
    pub fn edit_journal(&self, change: impl FnOnce(&mut Journal)) {
        let mut state = self.journal();
        change(&mut state);
        private_file(
            &self.session.join(journal::NAME),
            &serde_json::to_vec(&state).unwrap(),
        );
    }

    pub fn change_volume(&self, name: &str, data: &[u8]) {
        self.put_volume(name, data);
        let done = device(&["ubidetach"], &self.base);
        assert!(done.status.success(), "{done:?}");
    }

    pub fn nothing_written_since(&self, phase: Phase) {
        let sent = self.sent();
        for word in ["flash write", "flash provision", "flash access /"] {
            assert!(!sent.contains(word), "{word} was sent");
        }
        assert_eq!(self.journal().written, phase > Phase::Access);
    }

    pub fn nothing_written(&self) {
        let sent = self.sent();
        for word in [
            "flash write",
            "flash access",
            "flash provision",
            "flash rollback system",
        ] {
            assert!(!sent.contains(word), "{word} was sent");
        }
        assert!(!self.journal().written);
    }
}
