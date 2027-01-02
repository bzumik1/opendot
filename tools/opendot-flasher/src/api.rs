use crate::core::bl2::First;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub code: String,
    pub text: String,
}

impl Stop {
    pub fn new(code: &str, text: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            text: text.into(),
        }
    }
}

impl fmt::Display for Stop {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} ({})", self.text, self.code)
    }
}

impl std::error::Error for Stop {}

pub type Outcome<T> = Result<T, Stop>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyMode {
    Import,
    NoUpdates,
    Generate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Forward,
    Rollback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Back {
    Write,
    Leave,
    Check,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    None,
    Fastboot,
    Serial,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Busy {
    pub label: String,
    pub done: u64,
    pub total: u64,
    pub danger: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Releases {
    pub a: String,
    pub b: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyState {
    pub mode: KeyMode,
    pub device_pub: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mirror {
    None,
    Kept,
    Lost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Stamped {
    Reported(&'static str),
    Pair { label: String, sequence: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scenario {
    Ready,
    Stamped,
    CopyBFirst,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trouble {
    Cut,
    Flip,
    CopyB,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Published {
    pub a: String,
    pub b: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fault {
    #[default]
    None,
    MissedWindow,
    Cable,
    PowerCut,
    OtherFirmware,
    NoStart,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DemoState {
    pub scenario: Scenario,
    pub trouble: Option<Trouble>,
    pub mac: String,
    pub published: Published,
    pub fault: Fault,
    pub speed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
pub enum Play {
    Files,
    Answer,
    Trouble {
        trouble: Option<Trouble>,
    },
    Restart {
        scenario: Scenario,
        #[serde(default)]
        fault: Fault,
        #[serde(default)]
        speed: Option<u32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub version: u32,
    pub host: &'static str,
    pub folder: String,
    pub second: Option<String>,
    pub nonce: String,
    pub at: String,
    pub mode: Mode,
    pub position: usize,
    pub rollback: Option<Back>,
    pub can_rollback: bool,
    pub can_go_back: bool,
    pub link: LinkKind,
    pub busy: Option<Busy>,
    pub error: Option<Stop>,
    pub log: Vec<String>,
    pub verified: Vec<String>,
    pub seq: Option<u32>,
    pub flasher: bool,
    pub versions: Vec<String>,
    pub approved: bool,
    pub uboots: Vec<String>,
    pub pair: bool,
    pub releases: Option<Releases>,
    pub keys: Option<KeyState>,
    pub key_files: Vec<String>,
    pub helper: Vec<String>,
    pub unconfirmed: Vec<String>,
    pub started: bool,
    pub mirror: Mirror,
    pub kept: bool,
    pub first: Option<First>,
    pub barred: bool,
    pub stamped: Option<Stamped>,
    pub seen: Option<LinkKind>,
    pub demo: Option<DemoState>,
    pub simple: Option<Simple>,
    pub language: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Screen {
    #[default]
    Check,
    Plug,
    Working,
    Backup,
    Second,
    Install,
    Done,
    Restore,
    Restored,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseState {
    #[default]
    None,
    Loading,
    Ready,
    Refused,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SimpleRelease {
    pub state: ReleaseState,
    pub name: Option<String>,
    pub done: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlugWhy {
    Connect,
    BackedUp,
    Checked,
    Start,
    Again,
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlugPhase {
    Unplug,
    Wait,
    Replug,
    Found,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Plug {
    pub why: PlugWhy,
    pub phase: PlugPhase,
    pub seconds: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Part {
    Loader,
    Flasher,
    Reading,
    ReadingAgain,
    Identify,
    WayBack,
    Copying,
    Preparing,
    Settings,
    System,
    Verify,
    DryRun,
    BootFiles,
    Closing,
    Starting,
    Restoring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SimpleWork {
    pub part: Part,
    pub done: u64,
    pub total: u64,
    pub overall: u32,
    pub writing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SimpleDisk {
    pub id: String,
    pub name: String,
    pub free: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Copied {
    #[default]
    None,
    Done,
    Declined,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProblemKind {
    Retry,
    Plug,
    Help,
    Restore,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimpleProblem {
    pub code: String,
    pub kind: ProblemKind,
    pub checks: Vec<String>,
    #[serde(default)]
    pub interrupted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReserveState {
    Checked,
    Unknown,
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SimpleResult {
    pub started: bool,
    pub reserve: ReserveState,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Simple {
    pub screen: Screen,
    pub stage: u32,
    pub rev: u64,
    pub release: SimpleRelease,
    pub plug: Option<Plug>,
    pub work: Option<SimpleWork>,
    pub disks: Vec<SimpleDisk>,
    pub copied: Copied,
    pub problem: Option<SimpleProblem>,
    pub result: Option<SimpleResult>,
    pub can_restore: bool,
    pub untouched: bool,
    pub restoring: bool,
    pub recovery: bool,
    pub resumed: bool,
    pub details: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "go", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Go {
    Check {
        confirm: Vec<String>,
    },
    Unplugged {
        #[serde(default)]
        sure: bool,
    },
    Backup,
    Second {
        disk: String,
    },
    SecondSkip,
    Install {
        ssid: String,
        password: String,
    },
    RestoreAsk,
    Restore {
        sure: bool,
    },
    RestoreCancel,
    Retry,
    Expert,
    Home,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct StepInput {
    pub confirm: Vec<String>,
    pub report: Option<String>,
    pub cut: bool,
    pub phrase: Option<String>,
    pub version_a: Option<String>,
    pub version_b: Option<String>,
    pub uboot_sha: Option<String>,
    pub uboot_sha_a: Option<String>,
    pub uboot_sha_b: Option<String>,
    pub mac: Option<String>,
    pub name: Option<String>,
    pub approver: Option<String>,
    pub off: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    Link {
        link: LinkKind,
    },
    Unlink,
    Boot,
    Step {
        at: String,
        input: StepInput,
    },
    Keys {
        at: String,
        mode: KeyMode,
        phrase: Option<String>,
    },
    Back {
        at: String,
    },
    Rollback {
        at: String,
        input: StepInput,
    },
    Reveal,
    Decline {
        at: String,
        phrase: String,
    },
    Demo {
        play: Play,
    },
    Simple {
        #[serde(default)]
        rev: u64,
        #[serde(rename = "do")]
        run: Go,
    },
    Language {
        code: String,
    },
}

pub trait Backend: Send + Sync {
    fn snapshot(&self) -> Snapshot;
    fn wait(&self, seen: u64, limit: Duration) -> u64;
    fn act(&self, action: Action) -> Outcome<Option<String>>;
    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()>;

    fn stop_waiting(&self) {}

    fn wifi_allowed(&self) -> bool {
        false
    }
    fn nudge(&self, _action: &Action) -> bool {
        false
    }
}

pub trait Port: Send {
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> io::Result<usize>;
}

pub trait UsbPipe: Send {
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
    fn receive(&mut self, length: usize, limit: Duration) -> io::Result<Vec<u8>>;
}

pub trait Watch: Send {
    fn windows(&self) -> Option<usize>;
}

struct Unwatched;

impl Watch for Unwatched {
    fn windows(&self) -> Option<usize> {
        None
    }
}

pub trait Hardware: Send + Sync {
    fn serial(&self) -> Outcome<Box<dyn Port>>;
    fn usb(&self) -> Outcome<Box<dyn UsbPipe>>;

    fn seen(&self) -> Option<LinkKind> {
        None
    }

    fn bl2(&self, _limit: Duration, _stop: &AtomicBool) -> Outcome<Box<dyn Port>> {
        Err(Stop::new(
            "E_LINK",
            "This build cannot start the Echo over USB.",
        ))
    }

    fn watch(&self) -> Box<dyn Watch> {
        Box::new(Unwatched)
    }
}
