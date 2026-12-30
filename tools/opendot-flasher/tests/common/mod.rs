#![allow(dead_code, unused_imports)]

pub use opendot_flasher::api::{
    Action, Back, Backend, Hardware, KeyMode, LinkKind, Mode, Outcome, Port, Snapshot, StepInput,
    Stop, UsbPipe,
};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::engine::Engine;
use opendot_flasher::core::keys::{Seed, public_hex, ssh_public};
use opendot_flasher::core::od1::Tuning;
use opendot_flasher::core::package::{Build, approved_text};
use opendot_flasher::core::plan::{Plan, Step, StepKind};
use opendot_flasher::core::store::Digest;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub const DEVICE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../web-flasher/testkit/device.py"
);

pub fn seed(n: u8) -> Seed {
    let bytes: Vec<u8> = (0..32u32)
        .map(|i| ((i * 7 + u32::from(n)) & 255) as u8)
        .collect();
    Seed::from_bytes(&bytes).unwrap()
}

static TEMPLATE: OnceLock<PathBuf> = OnceLock::new();

static SAVED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

extern "C" fn sweep() {
    if let Some(path) = TEMPLATE.get() {
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
    for path in SAVED.lock().unwrap().iter() {
        let _ = fs::remove_dir_all(path);
    }
}

fn unique(name: &str) -> PathBuf {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("opendot-r1-{}-{name}-{count}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn template() -> &'static Path {
    TEMPLATE.get_or_init(|| {
        let dir = unique("template");
        let base = dir.join("device");
        let mut init = Command::new("python3");
        init.args([DEVICE, "init"]).arg(&base);
        if let Some(kit) = std::env::var_os("OPENDOT_KIT_DIR") {
            init.arg(Path::new(&kit).join("opendot-flash.sh"));
        }
        let status = init.status().expect("python3 runs");
        assert!(status.success(), "device.py init failed");
        let tool = fs::read_to_string(base.join("root/bin/opendot-flash")).unwrap();
        let stand_in = std::env::var_os("OPENDOT_KIT_DIR").is_none();
        assert_eq!(tool.contains("device.py"), stand_in);
        unsafe { libc::atexit(sweep) };
        base
    })
}

pub fn copy_tree(from: &Path, to: &Path) {
    let status = Command::new("cp")
        .arg("-a")
        .arg(from)
        .arg(to)
        .status()
        .unwrap();
    assert!(status.success());
}

#[derive(Default)]
pub struct Wire {
    pub corrupt: Vec<(u64, bool)>,
    pub damage: Option<&'static str>,
    pub drop_after: Option<u64>,
    pub drop_when: Option<PathBuf>,
    pub sent: u64,
    pub received: u64,
    pub flipped: u32,
    pub longest: usize,
    pub log: Vec<u8>,
    column: usize,
}

pub struct PtyPort {
    fd: i32,
    child: Child,
    wire: Arc<Mutex<Wire>>,
}

impl PtyPort {
    fn open(base: &Path, wire: Arc<Mutex<Wire>>) -> io::Result<PtyPort> {
        let mut child = Command::new("python3")
            .args([DEVICE, "pty"])
            .arg(base)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut path = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut path)?;
        let path = std::ffi::CString::new(path.trim()).unwrap();
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(PtyPort { fd, child, wire })
    }

    fn cut(&mut self) {
        let _ = self.child.kill();
    }
}

impl Drop for PtyPort {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Port for PtyPort {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let mut copy = data.to_vec();
        let drop_now = {
            let mut wire = self.wire.lock().unwrap();
            wire.log.extend_from_slice(data);
            for byte in &copy {
                wire.column = if *byte == b'\n' { 0 } else { wire.column + 1 };
                wire.longest = wire.longest.max(wire.column);
            }
            let sent = wire.sent;
            let mut flips = 0;
            for (at, inbound) in &wire.corrupt {
                if !inbound && *at >= sent && *at - sent < copy.len() as u64 {
                    copy[(*at - sent) as usize] ^= 1;
                    flips += 1;
                }
            }
            if let Some(text) = wire.damage
                && let Some(at) = copy.windows(text.len()).position(|w| w == text.as_bytes())
            {
                copy[at + text.len() / 2] ^= 1;
                flips += 1;
                wire.damage = None;
            }
            wire.flipped += flips;
            wire.sent += copy.len() as u64;
            if wire.drop_when.as_ref().is_some_and(|path| path.exists()) {
                wire.drop_when = None;
                true
            } else {
                match wire.drop_after {
                    Some(limit) if wire.sent >= limit => {
                        wire.drop_after = None;
                        true
                    }
                    _ => false,
                }
            }
        };
        if drop_now {
            self.cut();
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged"));
        }
        let mut at = 0;
        while at < copy.len() {
            let n = unsafe { libc::write(self.fd, copy[at..].as_ptr().cast(), copy.len() - at) };
            if n < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::WouldBlock {
                    let mut p = libc::pollfd {
                        fd: self.fd,
                        events: libc::POLLOUT,
                        revents: 0,
                    };
                    unsafe { libc::poll(&mut p, 1, 100) };
                    continue;
                }
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            at += n as usize;
        }
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> io::Result<usize> {
        let mut p = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = limit.as_millis().min(i32::MAX as u128) as i32;
        let ready = unsafe { libc::poll(&mut p, 1, ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(0)
            } else {
                Err(error)
            };
        }
        if ready == 0 {
            return Ok(0);
        }
        let n = unsafe { libc::read(self.fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if n < 0 {
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(0),
                _ => Err(error),
            };
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed"));
        }
        let n = n as usize;
        let mut wire = self.wire.lock().unwrap();
        let received = wire.received;
        let mut flips = 0;
        for (at, inbound) in &wire.corrupt {
            if *inbound && *at >= received && *at - received < n as u64 {
                buffer[(*at - received) as usize] ^= 1;
                flips += 1;
            }
        }
        wire.flipped += flips;
        wire.received += n as u64;
        Ok(n)
    }
}

pub struct Mock {
    pub commands: Vec<String>,
    pub image: Vec<Vec<u8>>,
    pub vars: BTreeMap<String, String>,
    pub booted: bool,
    pub drop_at: Option<usize>,
    pub dry: String,
    expect: usize,
    answers: VecDeque<Vec<u8>>,
}

impl Mock {
    pub fn new() -> Mock {
        let vars = [
            ("product", "cannoli"),
            ("opendot-build", "phase3-ram-linux 1"),
            ("opendot-el", "3"),
            ("max-download-size", "0x01000000"),
            ("opendot-ab", "-"),
            ("opendot-oem", "-"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        Mock {
            commands: Vec::new(),
            image: Vec::new(),
            vars,
            booted: false,
            drop_at: None,
            dry: String::new(),
            expect: 0,
            answers: VecDeque::new(),
        }
    }

    pub fn image_bytes(&self) -> Vec<u8> {
        self.image.concat()
    }
}

pub type Usb = Arc<Mutex<Mock>>;

pub struct MockPipe(pub Usb);

impl UsbPipe for MockPipe {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let mut m = self.0.lock().unwrap();
        if m.expect > 0 {
            m.image.push(data.to_vec());
            m.expect = m.expect.saturating_sub(data.len());
            let got: usize = m.image.iter().map(Vec::len).sum();
            if m.drop_at.is_some_and(|at| got >= at) {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "disconnected"));
            }
            if m.expect == 0 {
                m.answers.push_back(b"OKAY".to_vec());
            }
            return Ok(());
        }
        let line = String::from_utf8_lossy(data).into_owned();
        m.commands.push(line.clone());
        if let Some(name) = line.strip_prefix("getvar:") {
            let value = m.vars.get(name).cloned().unwrap_or_default();
            m.answers.push_back(format!("OKAY{value}").into_bytes());
        } else if let Some(size) = line.strip_prefix("download:") {
            m.expect = usize::from_str_radix(size, 16).unwrap_or(0);
            m.answers.push_back(format!("DATA{size}").into_bytes());
        } else if line == "boot" {
            m.booted = true;
            m.answers.push_back(b"INFObooting".to_vec());
            m.answers.push_back(b"OKAY".to_vec());
        } else if line == "oem board:ab-dryrun" {
            let dry = m.dry.clone();
            m.vars.insert("opendot-ab".into(), dry);
            m.answers.push_back(b"OKAY".to_vec());
        } else {
            m.answers.push_back(b"FAILunknown command".to_vec());
        }
        Ok(())
    }

    fn receive(&mut self, _length: usize, limit: Duration) -> io::Result<Vec<u8>> {
        let answer = self.0.lock().unwrap().answers.pop_front();
        match answer {
            Some(answer) => Ok(answer),
            None => {
                std::thread::sleep(limit.min(Duration::from_millis(300)));
                Err(io::Error::new(io::ErrorKind::TimedOut, "no answer"))
            }
        }
    }
}

pub struct Hw {
    pub base: PathBuf,
    pub wire: Arc<Mutex<Wire>>,
    pub usb: Mutex<Usb>,
}

impl Hardware for Hw {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        PtyPort::open(&self.base, self.wire.clone())
            .map(|port| Box::new(port) as Box<dyn Port>)
            .map_err(|_| Stop::new("E_LINK", "The connection to the Echo was lost."))
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        Ok(Box::new(MockPipe(self.usb.lock().unwrap().clone())))
    }
}

pub struct Bench {
    pub root: PathBuf,
    pub base: PathBuf,
    pub session: PathBuf,
    pub pair: bool,
    pub second: Option<PathBuf>,
    pub plan: Arc<Plan>,
    pub hw: Arc<Hw>,
}

pub fn put(engine: &Engine, role: &str, data: &[u8]) -> Outcome<()> {
    engine.put_file(role, data.len() as u64, &mut &data[..])
}

pub fn step(engine: &Engine, at: &str, input: StepInput) -> Outcome<Option<String>> {
    engine.act(Action::Step {
        at: at.to_owned(),
        input,
    })
}

pub fn link(engine: &Engine, kind: LinkKind) -> Outcome<Option<String>> {
    engine.act(Action::Link { link: kind })
}

pub fn code<T: std::fmt::Debug>(result: Outcome<T>) -> String {
    match result {
        Ok(value) => panic!("expected a refusal, got {value:?}"),
        Err(stop) => stop.code,
    }
}

pub fn written(verified: &[String]) -> Vec<String> {
    verified
        .iter()
        .filter(|line| line.starts_with("VERIFIED "))
        .map(|line| line.split(' ').nth(1).unwrap().to_owned())
        .collect()
}

impl Bench {
    pub fn new() -> Bench {
        Bench::build(None)
    }

    pub fn new_pair() -> Bench {
        let mut bench = Bench::build(None);
        bench.pair = true;
        bench
    }

    pub fn fork(&self) -> Bench {
        Bench::build(Some(self))
    }

    fn build(from: Option<&Bench>) -> Bench {
        let root = unique("bench");
        let base = root.join("device");
        match from {
            Some(from) => {
                copy_tree(&from.base, &base);
                if from.session.exists() {
                    copy_tree(&from.session, &root.join("session"));
                }
                if let Some(second) = &from.second {
                    copy_tree(second, &root.join("second"));
                }
            }
            None => copy_tree(template(), &base),
        }
        let plan =
            Arc::new(Plan::parse(&fs::read_to_string(base.join("plan.json")).unwrap()).unwrap());
        let hw = Arc::new(Hw {
            base: base.clone(),
            wire: Arc::new(Mutex::new(Wire::default())),
            usb: Mutex::new(Arc::new(Mutex::new(Mock::new()))),
        });
        Bench {
            session: root.join("session"),
            pair: from.is_some_and(|b| b.pair),
            second: from.and_then(|b| b.second.as_ref().map(|_| root.join("second"))),
            root,
            base,
            plan,
            hw,
        }
    }

    pub fn tuning(&self) -> Tuning {
        Tuning {
            root: self.base.join("root").to_string_lossy().into_owned(),
            idle: Duration::from_secs(15),
            poll: Duration::from_millis(50),
            ..Tuning::default()
        }
    }

    pub fn engine(&self) -> Outcome<Engine> {
        Engine::open(
            self.session.clone(),
            self.second.clone(),
            self.hw.clone(),
            self.plan.clone(),
            self.tuning(),
        )
    }

    pub fn usb(&self) -> Usb {
        self.hw.usb.lock().unwrap().clone()
    }

    pub fn new_usb(&self) -> Usb {
        let fresh = Arc::new(Mutex::new(Mock::new()));
        *self.hw.usb.lock().unwrap() = fresh.clone();
        fresh
    }

    pub fn wire(&self) -> std::sync::MutexGuard<'_, Wire> {
        self.hw.wire.lock().unwrap()
    }

    pub fn sim(&self, args: &[&str]) -> String {
        let out = Command::new("python3")
            .arg(DEVICE)
            .arg(args[0])
            .arg(&self.base)
            .args(&args[1..])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn power(&self) {
        self.sim(&["power"]);
    }

    pub fn faults(&self, json: &str) {
        fs::write(self.base.join("faults.json"), json).unwrap();
    }

    pub fn original(&self, name: &str) -> Vec<u8> {
        fs::read(template().join("vol").join(name)).unwrap()
    }

    pub fn volume(&self, name: &str) -> Vec<u8> {
        fs::read(self.base.join("vol").join(name)).unwrap()
    }

    pub fn torn(&self, name: &str) -> bool {
        self.base.join("vol").join(format!("{name}.torn")).exists()
    }

    pub fn userdata(&self) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, root, out);
                } else {
                    let key = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    out.insert(key, fs::read(&path).unwrap());
                }
            }
        }
        let root = self.base.join("userdata");
        let mut out = BTreeMap::new();
        walk(&root, &root, &mut out);
        out
    }

    pub fn is_old(&self) {
        for volume in &self.plan.volumes {
            assert!(!self.torn(&volume.name), "{} torn", volume.name);
            assert!(
                self.volume(&volume.name) == self.original(&volume.name),
                "{} is the old content",
                volume.name
            );
        }
    }

    pub fn versions(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.base.join("package"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "SHA256SUMS")
            .collect();
        names.sort();
        names
    }

    pub fn approved(&self) -> Vec<u8> {
        let builds: Vec<Build> = self
            .versions()
            .into_iter()
            .map(|version| {
                let read = |file: &str| {
                    fs::read(self.base.join("package").join(&version).join(file)).unwrap()
                };
                let digest = |data: Vec<u8>| Digest {
                    bytes: data.len() as u64,
                    sha256: sha(&data),
                    full: String::new(),
                };
                Build {
                    fit: digest(read("cannoli-612.itb")),
                    system: digest(read("system-cannoli-base.sqfs")),
                    version,
                }
            })
            .collect();
        approved_text(7, &builds, seed(1).bytes()).into_bytes()
    }

    pub fn public_keys(&self) -> Vec<(String, Vec<u8>)> {
        vec![
            (
                "approver.pub".into(),
                format!("{}\n", public_hex(&seed(1))).into_bytes(),
            ),
            (
                "controller.pub".into(),
                format!("{}\n", public_hex(&seed(2))).into_bytes(),
            ),
            ("install.pub".into(), ssh_public(&seed(3)).into_bytes()),
            ("control.pub".into(), ssh_public(&seed(4)).into_bytes()),
        ]
    }

    pub fn mac(&self) -> String {
        fs::read_to_string(self.base.join("mac")).unwrap()
    }

    pub fn report(&self, engine: &Engine, trial: Option<&str>) -> String {
        let nonce = engine.snapshot().nonce;
        let mut args = vec!["boot", nonce.as_str()];
        if let Some(trial) = trial {
            args.push(trial);
        }
        self.sim(&args)
    }

    pub fn uboots(&self) -> Vec<(&'static str, Vec<u8>)> {
        let read = |file: &str| fs::read(self.base.join(file)).unwrap();
        if self.pair {
            vec![
                ("uboot_a", read("uboot_a.fit")),
                ("uboot_b", read("uboot_b.fit")),
            ]
        } else {
            vec![("uboot", read("uboot"))]
        }
    }

    pub fn uboot_sums(&self) -> StepInput {
        let mut input = StepInput::default();
        for (role, data) in self.uboots() {
            let sum = Some(sha(&data));
            match role {
                "uboot" => input.uboot_sha = sum,
                "uboot_a" => input.uboot_sha_a = sum,
                _ => input.uboot_sha_b = sum,
            }
        }
        input
    }

    pub fn files(&self, engine: &Engine) -> Outcome<()> {
        let from = self.base.join("package");
        for (role, data) in self.uboots() {
            put(engine, role, &data)?;
        }
        put(engine, "approved", &self.approved())?;
        put(
            engine,
            "package/SHA256SUMS",
            &fs::read(from.join("SHA256SUMS")).unwrap(),
        )?;
        for version in self.versions() {
            let mut names: Vec<_> = fs::read_dir(from.join(&version))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            for file in names {
                put(
                    engine,
                    &format!("package/{version}/{file}"),
                    &fs::read(from.join(&version).join(&file)).unwrap(),
                )?;
            }
        }
        Ok(())
    }

    pub fn drive(&self, engine: &Engine, until: Option<&str>) -> Outcome<()> {
        loop {
            let snap = engine.snapshot();
            let current = self.plan.step_at(snap.position, snap.pair).clone();
            if Some(current.id.as_str()) == until || current.kind == StepKind::Finish {
                return Ok(());
            }
            self.next(engine, &snap.at, &current)?;
        }
    }

    pub fn next(&self, engine: &Engine, at: &str, current: &Step) -> Outcome<()> {
        let act = |input: StepInput| step(engine, at, input);
        match current.kind {
            StepKind::Confirm => {
                act(StepInput {
                    confirm: current.confirm.clone().unwrap_or_default(),
                    ..Default::default()
                })?;
            }
            StepKind::Report => {
                let trial = match current.command {
                    Some(opendot_flasher::core::plan::TrialCommand::TryA) => Some("a"),
                    Some(opendot_flasher::core::plan::TrialCommand::TryBHelper) => Some("b"),
                    None => None,
                };
                act(StepInput {
                    report: Some(self.report(engine, trial)),
                    cut: current.cold,
                    ..Default::default()
                })?;
            }
            StepKind::Extract => {
                act(StepInput::default())?;
            }
            StepKind::Copy => {
                act(StepInput {
                    phrase: Some("ONE COPY".into()),
                    ..Default::default()
                })?;
            }
            StepKind::Package => {
                self.files(engine)?;
                let versions = self.versions();
                act(StepInput {
                    version_a: Some(versions[0].clone()),
                    version_b: Some(versions[1].clone()),
                    ..self.uboot_sums()
                })?;
            }
            StepKind::Keys => {
                if engine.snapshot().keys.is_none() {
                    for (name, data) in self.public_keys() {
                        put(engine, &format!("public/{name}"), &data)?;
                    }
                    engine.act(Action::Keys {
                        at: at.to_owned(),
                        mode: KeyMode::Import,
                        phrase: None,
                    })?;
                }
                act(StepInput {
                    mac: Some(self.mac()),
                    name: Some("kitchen".into()),
                    ..Default::default()
                })?;
            }
            StepKind::Dryrun => {
                let usb = self.new_usb();
                usb.lock().unwrap().dry = format!(
                    "rec={} fc=0 slot=b act=BOOT fit=ok",
                    engine.snapshot().seq.unwrap() + 3
                );
                link(engine, LinkKind::Fastboot)?;
                act(StepInput::default())?;
            }
            StepKind::Attach => {
                link(engine, LinkKind::Serial)?;
                act(StepInput::default())?;
            }
            _ => {
                if engine.snapshot().link != LinkKind::Serial {
                    link(engine, LinkKind::Serial)?;
                }
                act(StepInput::default())?;
            }
        }
        Ok(())
    }

    pub fn go_back(&self, engine: &Engine) -> Outcome<()> {
        let at = || engine.snapshot().at;
        if engine.snapshot().mode == opendot_flasher::api::Mode::Forward {
            engine.act(Action::Rollback {
                at: at(),
                input: StepInput {
                    phrase: Some("GO BACK".into()),
                    ..Default::default()
                },
            })?;
        }
        if engine.snapshot().rollback == Some(opendot_flasher::api::Back::Write) {
            if engine.snapshot().link != LinkKind::Serial {
                link(engine, LinkKind::Serial)?;
            }
            engine.act(Action::Rollback {
                at: at(),
                input: StepInput::default(),
            })?;
        }
        engine.act(Action::Rollback {
            at: at(),
            input: StepInput {
                report: Some(self.report(engine, None)),
                cut: true,
                ..Default::default()
            },
        })?;
        Ok(())
    }

    pub fn session_json(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.session.join("session.json")).unwrap()).unwrap()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub fn snap(engine: &Engine) -> Snapshot {
    engine.snapshot()
}

pub fn read_all(mut input: impl Read) -> Vec<u8> {
    let mut out = Vec::new();
    input.read_to_end(&mut out).unwrap();
    out
}

pub struct Stages {
    saved: Vec<(String, Bench)>,
}

impl Stages {
    pub fn build(ids: &[&str]) -> Stages {
        Stages::of(Bench::new(), ids)
    }

    pub fn build_pair(ids: &[&str]) -> Stages {
        Stages::of(Bench::new_pair(), ids)
    }

    fn of(bench: Bench, ids: &[&str]) -> Stages {
        let mut saved = Vec::new();
        for id in ids {
            {
                let engine = bench.engine().unwrap();
                bench.drive(&engine, Some(id)).unwrap();
            }
            let copy = bench.fork();
            SAVED.lock().unwrap().push(copy.root.clone());
            saved.push(((*id).to_owned(), copy));
        }
        Stages { saved }
    }

    pub fn from(&self, id: &str) -> Bench {
        let (_, bench) = self.saved.iter().find(|(name, _)| name == id).unwrap();
        bench.fork()
    }
}
