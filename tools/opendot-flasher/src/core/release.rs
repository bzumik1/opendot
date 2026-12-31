use crate::api::{Outcome, Stop};
use crate::core::bytes::{self, Hasher, is_hex, sha, unhex};
use crate::core::package::{FIT, PACKAGE_FILES, SYSTEM, version_ok};
use crate::core::plan::Plan;
use crate::core::store::{Store, Writer, plain_digest};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::Digest as _;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;

pub const CONTEXT: &[u8] = b"opendot release 1\0";
pub const JSON_NAME: &str = "release.json";
pub const SIGNATURE_NAME: &str = "release.sig";
const JSON_LIMIT: u64 = 16384;
const SIGNATURE_LIMIT: u64 = 129;
const RAM_UBOOT_LIMIT: u64 = 2 << 20;
const SUMS_LIMIT: u64 = 1 << 20;
const APPROVED_LIMIT: u64 = 16384;
const SMALL_LIMIT: u64 = 65536;
const MANIFEST_LIMIT: u64 = 4096;
const OWN_ROLES: [&str; 7] = [
    "ram-uboot",
    "flasher",
    "uboot_a",
    "uboot_b",
    "sums",
    "approved",
    "reboot-arg",
];
const CURL: &str = "/usr/bin/curl";
const LATEST: &str = "https://github.com/bzumik1/opendot/releases/latest/download/";
const TAGGED: &str = "https://github.com/bzumik1/opendot/releases/download/";
const PROXY_VARIABLES: [&str; 7] = [
    "http_proxy",
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
];

fn refusal(message: impl Into<String>) -> Stop {
    Stop::new("E_RELEASE", message)
}

fn refuse<T>(message: impl Into<String>) -> Outcome<T> {
    Err(refusal(message))
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub role: String,
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checked {
    pub uboot_a: String,
    pub uboot_b: String,
    pub system: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    product: String,
    name: String,
    serial: u32,
    files: Vec<Item>,
    approver: String,
    checked: Checked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub name: String,
    pub serial: u32,
    pub files: Vec<Item>,
    pub approver: String,
    pub checked: Checked,
    pub digest: String,
}

impl Release {
    pub fn tag(&self) -> String {
        format!("v{}", self.name)
    }

    pub fn file(&self, role: &str) -> Option<&Item> {
        self.files.iter().find(|item| item.role == role)
    }
}

pub fn path_of(role: &str) -> String {
    format!("release/{role}")
}

fn file_name_ok(name: &str) -> bool {
    let raw = name.as_bytes();
    !raw.is_empty()
        && raw.len() <= 100
        && raw[0].is_ascii_alphanumeric()
        && raw
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !name.contains("..")
}

fn size_ok(plan: &Plan, item: &Item) -> Outcome<bool> {
    let capacity = |volume: &str| plan.capacity(volume).map(|size| size as u64);
    let limit = match item.role.as_str() {
        "ram-uboot" => RAM_UBOOT_LIMIT,
        "flasher" => plan.limits.max_fit as u64,
        "uboot_a" | "uboot_b" => return Ok(item.bytes == capacity(&item.role)?),
        "sums" => SUMS_LIMIT,
        "approved" => APPROVED_LIMIT,
        "reboot-arg" | "ORIGIN" => SMALL_LIMIT,
        "system-cannoli-base.manifest" => MANIFEST_LIMIT,
        FIT => (plan.limits.max_boot_fit as u64).min(capacity("boot_a")?),
        _ => capacity("system_a")?,
    };
    Ok(item.bytes >= 1 && item.bytes <= limit)
}

fn signed_by(plan: &Plan, json: &[u8], signature: &[u8]) -> bool {
    let line = signature.strip_suffix(b"\n").unwrap_or(signature);
    let Some(line) = std::str::from_utf8(line)
        .ok()
        .filter(|line| is_hex(line, 128))
    else {
        return false;
    };
    let Ok(Ok(signature)) = unhex(line).map(<[u8; 64]>::try_from) else {
        return false;
    };
    let message = [CONTEXT, json].concat();
    plan.release_keys.iter().any(|key| {
        let Ok(Ok(key)) = unhex(key).map(<[u8; 32]>::try_from) else {
            return false;
        };
        VerifyingKey::from_bytes(&key).is_ok_and(|key| {
            key.verify_strict(&message, &Signature::from_bytes(&signature))
                .is_ok()
        })
    })
}

fn check_files(plan: &Plan, files: &[Item]) -> Outcome<()> {
    let wanted: BTreeSet<&str> = OWN_ROLES.iter().chain(&PACKAGE_FILES).copied().collect();
    let mut roles = BTreeSet::new();
    let mut names = BTreeSet::new();
    for item in files {
        if !wanted.contains(item.role.as_str()) {
            return refuse("The release lists a file that this installer does not know.");
        }
        if !roles.insert(item.role.as_str()) {
            return refuse("The release lists a file twice.");
        }
        if !file_name_ok(&item.name) || !names.insert(item.name.to_ascii_lowercase()) {
            return refuse("The release holds a bad or repeated file name.");
        }
        if !is_hex(&item.sha256, 64) {
            return refuse("The release holds a bad SHA-256.");
        }
        if !size_ok(plan, item)? {
            return refuse(format!(
                "The release gives {} a size that does not fit.",
                item.role
            ));
        }
    }
    if roles != wanted {
        return refuse("The release does not list every file that is needed.");
    }
    Ok(())
}

pub fn open_release(plan: &Plan, json: &[u8], signature: &[u8]) -> Outcome<Release> {
    if plan.release_keys.is_empty() {
        return refuse(
            "There is no official OpenDot release for this installer yet, so the simple installation cannot install anything.",
        );
    }
    if json.len() as u64 > JSON_LIMIT || signature.len() as u64 > SIGNATURE_LIMIT {
        return refuse("The release description is too long.");
    }
    if !signed_by(plan, json, signature) {
        return refuse("The release is not signed by a key that this installer trusts.");
    }
    let Ok(document) = serde_json::from_slice::<Document>(json) else {
        return refuse("The release description has another format.");
    };
    if document.version != 1 {
        return refuse("The release description has another version.");
    }
    if document.product != "cannoli" {
        return refuse("This release is for another product.");
    }
    if !version_ok(&document.name) {
        return refuse("The release has a bad name.");
    }
    if document.serial < 1 || document.serial < plan.release_serial {
        return refuse("This release is older than this installer accepts.");
    }
    if !is_hex(&document.approver, 64) {
        return refuse("The release has a bad approver key.");
    }
    check_files(plan, &document.files)?;
    let release = Release {
        name: document.name,
        serial: document.serial,
        files: document.files,
        approver: document.approver,
        checked: document.checked,
        digest: sha(json),
    };
    let same = |role: &str, sum: &str| release.file(role).is_some_and(|item| item.sha256 == sum);
    if !same("uboot_a", &release.checked.uboot_a)
        || !same("uboot_b", &release.checked.uboot_b)
        || !same(SYSTEM, &release.checked.system)
    {
        return refuse("The release was checked with other files than the ones it lists.");
    }
    Ok(release)
}

pub trait Fetch {
    fn pin(&self, tag: Option<&str>) -> Outcome<()>;

    fn get(&self, name: &str, limit: u64, sink: &mut dyn Write) -> Outcome<()>;
}

pub struct Curl {
    program: PathBuf,
    tag: Mutex<Option<String>>,
}

impl Default for Curl {
    fn default() -> Curl {
        Curl {
            program: PathBuf::from(CURL),
            tag: Mutex::new(None),
        }
    }
}

fn arguments(url: &str, limit: u64) -> Vec<String> {
    [
        "--disable",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--location",
        "--max-redirs",
        "5",
        "--fail",
        "--silent",
        "--connect-timeout",
        "30",
        "--speed-limit",
        "1024",
        "--speed-time",
        "60",
        "--user-agent",
        "opendot-flasher",
        "--max-filesize",
        &limit.to_string(),
        url,
    ]
    .map(str::to_owned)
    .to_vec()
}

fn download_failed() -> Stop {
    refusal(
        "The release could not be downloaded. Check the Internet connection of this computer and try again.",
    )
}

impl Curl {
    fn url(&self, name: &str) -> Outcome<String> {
        if !file_name_ok(name) {
            return refuse("The release holds a bad or repeated file name.");
        }
        Ok(match self.tag.lock().expect("tag lock").as_ref() {
            Some(tag) => format!("{TAGGED}{tag}/{name}"),
            None => format!("{LATEST}{name}"),
        })
    }
}

fn pipe(mut from: impl Read, limit: u64, sink: &mut dyn Write) -> Outcome<()> {
    let mut buffer = vec![0u8; 65536];
    let mut count = 0u64;
    loop {
        let read = from.read(&mut buffer).map_err(|_| download_failed())?;
        if read == 0 {
            return Ok(());
        }
        count += read as u64;
        if count > limit {
            return refuse("A downloaded file is larger than the release says.");
        }
        sink.write_all(&buffer[..read])
            .map_err(|_| download_failed())?;
    }
}

impl Fetch for Curl {
    fn pin(&self, tag: Option<&str>) -> Outcome<()> {
        if tag.is_some_and(|tag| !tag.strip_prefix('v').is_some_and(version_ok)) {
            return refuse("The release has a bad name.");
        }
        *self.tag.lock().expect("tag lock") = tag.map(str::to_owned);
        Ok(())
    }

    fn get(&self, name: &str, limit: u64, sink: &mut dyn Write) -> Outcome<()> {
        let url = self.url(name)?;
        let mut command = Command::new(&self.program);
        command
            .args(arguments(&url, limit))
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for key in PROXY_VARIABLES {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let mut child = command.spawn().map_err(|_| download_failed())?;
        let output = child.stdout.take().expect("stdout is piped");
        let piped = pipe(output, limit, sink);
        if piped.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|_| download_failed())?;
        piped?;
        if status.success() {
            Ok(())
        } else {
            Err(download_failed())
        }
    }
}

struct Sink {
    writer: Writer,
    hash: Hasher,
    count: u64,
    stop: Option<Stop>,
}

impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if let Err(stop) = self.writer.write(data) {
            self.stop = Some(stop);
            return Err(std::io::Error::other("the session folder"));
        }
        self.hash.update(data);
        self.count += data.len() as u64;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn holds(store: &Store, item: &Item) -> Outcome<bool> {
    let Some(source) = store.open(&path_of(&item.role))? else {
        return Ok(false);
    };
    Ok(source.size() == item.bytes && plain_digest(source.as_ref())?.sha256 == item.sha256)
}

fn download(store: &Store, fetch: &dyn Fetch, item: &Item) -> Outcome<()> {
    let path = path_of(&item.role);
    store.remove(&path)?;
    let mut sink = Sink {
        writer: store.create(&path)?,
        hash: bytes::hasher(),
        count: 0,
        stop: None,
    };
    let fetched = fetch.get(&item.name, item.bytes, &mut sink);
    if let Some(stop) = sink.stop {
        return Err(stop);
    }
    fetched?;
    if sink.count != item.bytes || bytes::finish(sink.hash) != item.sha256 {
        return refuse(format!(
            "The downloaded {} is not the file of this release.",
            item.name
        ));
    }
    sink.writer.close()
}

fn fetch_small(fetch: &dyn Fetch, name: &str, limit: u64) -> Outcome<Vec<u8>> {
    let mut data = Vec::new();
    fetch.get(name, limit, &mut data)?;
    Ok(data)
}

pub fn fetch_release(
    plan: &Plan,
    store: &Store,
    fetch: &dyn Fetch,
    tell: &mut dyn FnMut(u64, u64),
) -> Outcome<Release> {
    if plan.release_keys.is_empty() {
        return open_release(plan, &[], &[]);
    }
    fetch.pin(None)?;
    let json = fetch_small(fetch, JSON_NAME, JSON_LIMIT)?;
    let signature = fetch_small(fetch, SIGNATURE_NAME, SIGNATURE_LIMIT)?;
    let release = open_release(plan, &json, &signature)?;
    fetch.pin(Some(&release.tag()))?;
    let total = release.files.iter().map(|item| item.bytes).sum();
    let mut done = 0u64;
    for item in &release.files {
        if !holds(store, item)? {
            download(store, fetch, item)?;
        }
        done += item.bytes;
        tell(done, total);
    }
    store.save(JSON_NAME, &json)?;
    store.save(SIGNATURE_NAME, &signature)?;
    Ok(release)
}

pub fn reopen(plan: &Plan, store: &Store) -> Outcome<Release> {
    let json = store.load(JSON_NAME, Some(JSON_LIMIT))?;
    let signature = store.load(SIGNATURE_NAME, Some(SIGNATURE_LIMIT))?;
    let release = open_release(plan, &json, &signature)?;
    recheck(store, &release)?;
    Ok(release)
}

pub fn recheck(store: &Store, release: &Release) -> Outcome<()> {
    for item in &release.files {
        if !holds(store, item)? {
            return refuse(format!(
                "{} in the session folder is missing or changed.",
                item.name
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fake(name: &str, body: &str) -> (Curl, PathBuf) {
        let folder = std::env::temp_dir().join(format!("curl-{name}-{}", bytes::nonce()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join("curl");
        std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let curl = Curl {
            program,
            ..Curl::default()
        };
        (curl, folder)
    }

    #[test]
    fn curl_gets_a_fixed_command_and_a_bare_environment() {
        let (curl, folder) = fake(
            "args",
            "printf '%s\\n' \"$@\" > \"$0.args\"; /usr/bin/env > \"$0.env\"; printf data",
        );
        assert_eq!(Curl::default().program, PathBuf::from("/usr/bin/curl"));
        let mut out = Vec::new();
        curl.get("release.json", 100, &mut out).unwrap();
        assert_eq!(out, b"data");
        let args = std::fs::read_to_string(folder.join("curl.args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(args[0], "--disable");
        for pair in [
            ["--proto", "=https"],
            ["--proto-redir", "=https"],
            ["--max-redirs", "5"],
            ["--user-agent", "opendot-flasher"],
            ["--max-filesize", "100"],
        ] {
            assert!(args.windows(2).any(|w| w == pair), "{pair:?}");
        }
        assert_eq!(
            args.last().unwrap(),
            &"https://github.com/bzumik1/opendot/releases/latest/download/release.json"
        );
        let env = std::fs::read_to_string(folder.join("curl.env")).unwrap();
        for line in env.lines() {
            let key = line.split('=').next().unwrap();
            assert!(
                PROXY_VARIABLES.contains(&key) || ["PWD", "SHLVL", "_", "OLDPWD"].contains(&key),
                "{key}"
            );
        }
        curl.pin(Some("v2.0")).unwrap();
        assert_eq!(
            curl.url("flasher.itb").unwrap(),
            "https://github.com/bzumik1/opendot/releases/download/v2.0/flasher.itb"
        );
        for bad in ["v", "2.0", "v../x", "va/b"] {
            assert!(curl.pin(Some(bad)).is_err(), "{bad}");
        }
        for bad in ["", "../x", "a/b", "a?b", "-o", "a b"] {
            assert!(curl.url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn curl_output_is_limited_and_failures_stop() {
        let (curl, _) = fake("endless", "exec /bin/cat /dev/zero");
        let mut out = Vec::new();
        let stop = curl.get("big", 1000, &mut out).unwrap_err();
        assert_eq!(stop.code, "E_RELEASE");
        assert!(stop.text.contains("larger"), "{}", stop.text);
        assert!(out.len() <= 1000);
        let (curl, _) = fake("fails", "printf half; exit 22");
        assert!(curl.get("x", 100, &mut Vec::new()).is_err());
        let curl = Curl {
            program: PathBuf::from("/nonexistent/curl"),
            ..Curl::default()
        };
        assert!(curl.get("x", 100, &mut Vec::new()).is_err());
    }
}
