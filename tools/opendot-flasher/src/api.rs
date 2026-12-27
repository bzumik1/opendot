use crate::core::bl2::First;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read};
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DemoState {
    pub scenario: Scenario,
    pub trouble: Option<Trouble>,
    pub mac: String,
    pub published: Published,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
pub enum Play {
    Files,
    Answer,
    Trouble { trouble: Option<Trouble> },
    Restart { scenario: Scenario },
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
}

pub trait Backend: Send + Sync {
    fn snapshot(&self) -> Snapshot;
    fn wait(&self, seen: u64, limit: Duration) -> u64;
    fn act(&self, action: Action) -> Outcome<Option<String>>;
    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()>;
}

pub trait Port: Send {
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> io::Result<usize>;
}

pub trait UsbPipe: Send {
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
    fn receive(&mut self, length: usize, limit: Duration) -> io::Result<Vec<u8>>;
}

pub trait Hardware: Send + Sync {
    fn serial(&self) -> Outcome<Box<dyn Port>>;
    fn usb(&self) -> Outcome<Box<dyn UsbPipe>>;

    fn seen(&self) -> Option<LinkKind> {
        None
    }
}
