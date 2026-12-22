// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{Failure, Finding, Level, Outcome, args::Args, has_problem, hex, read_limited, unhex};
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
};

pub const FIT_LIMIT: u64 = 12_697_600;
pub const SYSTEM_LIMIT: u64 = 131_088_384;
pub const BLOCK: u64 = 4096;
pub const VERSION_FILES: [&str; 6] = [
    "ORIGIN",
    FIT,
    IMAGE,
    MANIFEST,
    SYSTEM,
    "mt8519-amazon-cannoli-ro.dtb",
];

const FIT: &str = "cannoli-612.itb";
const IMAGE: &str = "cannoli-612-Image";
const MANIFEST: &str = "system-cannoli-base.manifest";
const SYSTEM: &str = "system-cannoli-base.sqfs";
const SUMS: &str = "SHA256SUMS";
const APPROVED: &str = "approved";
const SIGN_CONTEXT: &[u8] = b"opendot approved builds 1\0";
const APPROVED_HEADER: &str = "opendot-ota-approved 2";
const APPROVED_LIMIT: u64 = 16 << 10;
const TEXT_LIMIT: u64 = 1 << 20;
const FDT_MAGIC: [u8; 4] = [0xd0, 0x0d, 0xfe, 0xed];
const FILE_LIMIT: u64 = 256 << 20;

type Check<T> = Result<T, String>;

pub fn version_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
        && !name.contains("..")
        && !name.contains("--")
}

fn sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn number(text: &str) -> Option<u64> {
    let n: u64 = text.parse().ok()?;
    (n.to_string() == text).then_some(n)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Manifest {
    pub bytes: u64,
    pub sha256: String,
}

pub fn parse_manifest(text: &str) -> Check<Manifest> {
    let body = text
        .strip_prefix("format 1\nslot-policy uboot\nbytes ")
        .ok_or("the manifest does not start with format 1 and slot-policy uboot")?;
    let (bytes, rest) = body
        .split_once("\nsha256 ")
        .ok_or("the manifest has no sha256 line after its size")?;
    let sha256 = rest
        .strip_suffix('\n')
        .filter(|s| sha256_hex(s))
        .ok_or("the manifest does not end with one SHA-256 line")?;
    Ok(Manifest {
        bytes: number(bytes).ok_or("the manifest has a bad size")?,
        sha256: sha256.into(),
    })
}

fn release_file(name: &str) -> bool {
    name.split_once('/')
        .is_some_and(|(version, file)| version_name(version) && VERSION_FILES.contains(&file))
}

pub fn parse_sums(text: &str, known: fn(&str) -> bool) -> Check<BTreeMap<String, String>> {
    let body = text
        .strip_suffix('\n')
        .ok_or("SHA256SUMS does not end with a newline")?;
    let mut out = BTreeMap::new();
    for (i, line) in body.split('\n').enumerate() {
        let (sum, name) = line
            .split_once("  ")
            .filter(|(sum, _)| sha256_hex(sum))
            .ok_or_else(|| format!("SHA256SUMS line {} is malformed", i + 1))?;
        let name = name.strip_prefix("./").unwrap_or(name);
        if !known(name) {
            return Err(format!("SHA256SUMS names an unexpected file: {name}"));
        }
        if out.insert(name.to_owned(), sum.to_owned()).is_some() {
            return Err(format!("SHA256SUMS names {name} twice"));
        }
    }
    Ok(out)
}

pub fn parse_origin(text: &str) -> Check<String> {
    let mut commits = text
        .split_inclusive('\n')
        .filter_map(|l| l.strip_suffix('\n'))
        .filter_map(|l| l.strip_prefix("commit "));
    commits
        .next()
        .filter(|c| c.len() == 40 && c.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .filter(|_| commits.next().is_none())
        .map(str::to_owned)
        .ok_or_else(|| "ORIGIN does not have exactly one line with a full commit hash".into())
}

#[derive(Debug, PartialEq, Eq)]
pub struct Build {
    pub version: String,
    pub fit_bytes: u64,
    pub fit_sha256: String,
    pub system_bytes: u64,
    pub system_sha256: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Approved {
    pub sequence: u64,
    pub builds: Vec<Build>,
    pub signed_bytes: usize,
    pub signature: [u8; 64],
}

pub fn parse_approved(text: &str) -> Check<Approved> {
    let bad = |what: &str| format!("the approved list has {what}");
    let at = text
        .rfind("\nsignature ")
        .ok_or_else(|| bad("no signature line"))?
        + 1;
    let signature = text[at..]
        .strip_prefix("signature ")
        .and_then(|s| s.strip_suffix('\n'))
        .filter(|s| !s.bytes().any(|b| b.is_ascii_uppercase()))
        .and_then(unhex)
        .and_then(|s| <[u8; 64]>::try_from(s).ok())
        .ok_or_else(|| bad("a malformed signature"))?;
    let mut lines = text[..at - 1].split('\n');
    if lines.next() != Some(APPROVED_HEADER) {
        return Err(bad("an unknown format"));
    }
    let sequence = lines
        .next()
        .and_then(|l| number(l.strip_prefix("sequence ")?))
        .filter(|n| *n > 0)
        .ok_or_else(|| bad("no valid sequence"))?;
    let mut builds = Vec::<Build>::new();
    for line in lines {
        let build = parse_build(line).ok_or_else(|| bad("a malformed build line"))?;
        if builds.iter().any(|b| b.version == build.version) {
            return Err(bad("the same version twice"));
        }
        if builds.iter().any(|b| b.fit_sha256 == build.fit_sha256) {
            return Err(bad("the same FIT twice"));
        }
        builds.push(build);
    }
    if builds.is_empty() {
        return Err(bad("no build"));
    }
    Ok(Approved {
        sequence,
        builds,
        signed_bytes: at,
        signature,
    })
}

fn parse_build(line: &str) -> Option<Build> {
    let fields: Vec<_> = line.strip_prefix("build ")?.split(' ').collect();
    let [version, fit_bytes, fit_sha256, system_bytes, system_sha256] = fields[..] else {
        return None;
    };
    let fit = number(fit_bytes)?;
    let system = number(system_bytes)?;
    let valid = version_name(version)
        && (1..=FIT_LIMIT).contains(&fit)
        && (1..=SYSTEM_LIMIT).contains(&system)
        && system.is_multiple_of(BLOCK)
        && sha256_hex(fit_sha256)
        && sha256_hex(system_sha256);
    valid.then(|| Build {
        version: version.into(),
        fit_bytes: fit,
        fit_sha256: fit_sha256.into(),
        system_bytes: system,
        system_sha256: system_sha256.into(),
    })
}

pub fn signature_valid(text: &str, list: &Approved, key: &[u8; 32]) -> bool {
    let Ok(key) = VerifyingKey::from_bytes(key) else {
        return false;
    };
    let mut message = SIGN_CONTEXT.to_vec();
    message.extend_from_slice(&text.as_bytes()[..list.signed_bytes]);
    key.verify_strict(&message, &Signature::from_bytes(&list.signature))
        .is_ok()
}

struct Hashed {
    bytes: u64,
    sha256: String,
}

fn open(path: &Path) -> Check<File> {
    let shown = path.display();
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    if !meta.file_type().is_file() {
        return Err(format!("{shown} is not a regular file"));
    }
    if meta.len() > FILE_LIMIT {
        return Err(format!("{shown} is larger than any file of a package"));
    }
    File::open(path).map_err(|e| format!("{shown}: {e}"))
}

fn text(path: &Path, limit: u64) -> Check<String> {
    let bytes = read_limited(open(path)?, limit).map_err(|e| format!("{}: {e}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{} is not text", path.display()))
}

fn hash(path: &Path) -> Check<Hashed> {
    let mut file = open(path)?;
    let mut sha = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    let mut bytes = 0;
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        sha.update(&buffer[..n]);
    }
    Ok(Hashed {
        bytes,
        sha256: hex(&sha.finalize()),
    })
}

fn head<const N: usize>(path: &Path, offset: u64) -> Check<[u8; N]> {
    let mut out = [0; N];
    let mut file = open(path)?;
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(&mut out))
        .map_err(|_| format!("{} is too short", path.display()))?;
    Ok(out)
}

fn check_fit(path: &Path, bytes: u64) -> Check<()> {
    if bytes > FIT_LIMIT {
        return Err(format!("the FIT is larger than {FIT_LIMIT} bytes"));
    }
    let start: [u8; 8] = head(path, 0)?;
    if start[..4] != FDT_MAGIC {
        return Err("the FIT does not start with the device tree magic".into());
    }
    let total = u32::from_be_bytes([start[4], start[5], start[6], start[7]]);
    if total < 40 || u64::from(total) > bytes {
        return Err("the FIT is shorter than its header says".into());
    }
    Ok(())
}

fn check_system(path: &Path, bytes: u64) -> Check<()> {
    if bytes > SYSTEM_LIMIT {
        return Err(format!("the system is larger than {SYSTEM_LIMIT} bytes"));
    }
    if head::<4>(path, 0)? != *b"hsqs" {
        return Err("the system is not a SquashFS image".into());
    }
    let used = u64::from_le_bytes(head(path, 40)?);
    if !bytes.is_multiple_of(BLOCK) || used > bytes || bytes - used >= BLOCK {
        return Err("the system is not padded to the next 4096 bytes".into());
    }
    Ok(())
}

fn entries(dir: &Path) -> Check<BTreeMap<String, bool>> {
    let shown = dir.display();
    fs::read_dir(dir)
        .map_err(|e| format!("{shown}: {e}"))?
        .map(|entry| {
            let entry = entry.map_err(|e| format!("{shown}: {e}"))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|n| format!("{shown} has a strange file name: {n:?}"))?;
            let kind = entry.file_type().map_err(|e| format!("{shown}: {e}"))?;
            if !kind.is_file() && !kind.is_dir() {
                return Err(format!("{name} is neither a file nor a directory"));
            }
            Ok((name, kind.is_dir()))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Release,
    Approved,
    Build,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Release => "release",
            Kind::Approved => "approved",
            Kind::Build => "build",
        }
    }
}

pub struct Report {
    pub kind: Kind,
    pub findings: Vec<Finding>,
    pub signature: &'static str,
    pub sequence: Option<u64>,
    pub builds: Vec<Value>,
}

impl Report {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            findings: Vec::new(),
            signature: "none",
            sequence: None,
            builds: Vec::new(),
        }
    }

    fn add(&mut self, level: Level, id: &'static str, message: impl Into<String>) {
        self.findings.push(Finding::new(level, id, message));
    }

    fn check<T>(&mut self, id: &'static str, result: Check<T>) -> Option<T> {
        result
            .map_err(|message| self.add(Level::Problem, id, message))
            .ok()
    }
}

pub fn verify(dir: &Path, key: Option<&[u8; 32]>) -> Result<Report, Failure> {
    let meta = fs::metadata(dir).map_err(|e| Failure::failed(format!("{}: {e}", dir.display())))?;
    if !meta.is_dir() {
        return Err(Failure::usage(format!(
            "{} is a file; give the directory of the package",
            dir.display()
        )));
    }
    let top = entries(dir).map_err(Failure::failed)?;
    let mut report = if top.contains_key(APPROVED) {
        approved(dir, &top, key)
    } else if top.contains_key(MANIFEST) {
        single(dir, &top)
    } else if top.contains_key(SUMS) {
        release(dir, &top)
    } else {
        return Err(Failure::failed(format!(
            "{} is no OpenDot package: it has no {SUMS}, {APPROVED} or {MANIFEST}",
            dir.display()
        )));
    };
    if key.is_some() && report.kind != Kind::Approved {
        report.add(
            Level::Problem,
            "signature",
            "an approver key was given, but this package has no approval to check with it",
        );
    }
    Ok(report)
}

fn version(report: &mut Report, dir: &Path, name: &str, sums: Option<&BTreeMap<String, String>>) {
    let mut hashes = BTreeMap::new();
    for file in VERSION_FILES {
        let path = dir.join(file);
        if sums.is_none() && !path.exists() && file != SYSTEM {
            report.add(Level::Warning, "files", format!("{name}: {file} is absent"));
            continue;
        }
        let Some(hashed) = report.check("files", hash(&path)) else {
            continue;
        };
        if let Some(sums) = sums {
            match sums.get(&format!("{name}/{file}")) {
                Some(sum) if *sum == hashed.sha256 => {}
                Some(_) => {
                    let message = format!("{name}/{file} does not match its SHA-256");
                    report.add(Level::Problem, "digest", message);
                }
                None => {
                    let message = format!("{name}/{file} is not in {SUMS}");
                    report.add(Level::Problem, "digest", message);
                }
            }
        }
        hashes.insert(file, hashed);
    }
    let prefix = |e: String| format!("{name}: {e}");
    if let Some(fit) = hashes.get(FIT) {
        report.check("fit", check_fit(&dir.join(FIT), fit.bytes).map_err(prefix));
    }
    if let Some(system) = hashes.get(SYSTEM) {
        report.check(
            "system",
            check_system(&dir.join(SYSTEM), system.bytes).map_err(prefix),
        );
    }
    if let (Some(system), true) = (hashes.get(SYSTEM), hashes.contains_key(MANIFEST)) {
        let manifest = text(&dir.join(MANIFEST), TEXT_LIMIT).and_then(|t| parse_manifest(&t));
        if let Some(manifest) = report.check("manifest", manifest.map_err(prefix))
            && (manifest.bytes != system.bytes || manifest.sha256 != system.sha256)
        {
            let message = format!("{name}: the manifest describes another system image");
            report.add(Level::Problem, "manifest", message);
        }
    }
    let commit = hashes
        .contains_key("ORIGIN")
        .then(|| text(&dir.join("ORIGIN"), TEXT_LIMIT).and_then(|t| parse_origin(&t)))
        .and_then(|origin| report.check("origin", origin.map_err(prefix)));
    let describe = |file| {
        hashes
            .get(file)
            .map(|h| json!({ "bytes": h.bytes, "sha256": h.sha256 }))
    };
    report.builds.push(json!({
        "version": name,
        "commit": commit,
        "fit": describe(FIT),
        "system": describe(SYSTEM),
    }));
}

fn release(dir: &Path, top: &BTreeMap<String, bool>) -> Report {
    let mut report = Report::new(Kind::Release);
    let sums = text(&dir.join(SUMS), TEXT_LIMIT).and_then(|t| parse_sums(&t, release_file));
    let sums = report.check("sums", sums).unwrap_or_default();
    let mut versions = Vec::new();
    for (name, is_dir) in top {
        if *is_dir && version_name(name) {
            versions.push(name);
        } else if name != SUMS || *is_dir {
            report.add(Level::Problem, "files", format!("unexpected entry: {name}"));
        }
    }
    if versions.is_empty() {
        report.add(Level::Problem, "files", "the package has no version");
    }
    for name in &versions {
        let path = dir.join(name);
        if let Some(files) = report.check("files", entries(&path)) {
            for file in files
                .keys()
                .filter(|f| !VERSION_FILES.contains(&f.as_str()))
            {
                let message = format!("unexpected entry: {name}/{file}");
                report.add(Level::Problem, "files", message);
            }
        }
        version(&mut report, &path, name, Some(&sums));
    }
    let present: BTreeSet<_> = versions.iter().map(|v| v.as_str()).collect();
    for name in sums.keys() {
        if name
            .split_once('/')
            .is_none_or(|(v, _)| !present.contains(v))
        {
            report.add(
                Level::Problem,
                "files",
                format!("{name} is listed but absent"),
            );
        }
    }
    let mut fits = BTreeSet::new();
    let repeated = report
        .builds
        .iter()
        .filter_map(|b| b["fit"]["sha256"].as_str())
        .any(|sha| !fits.insert(sha));
    if repeated {
        report.add(Level::Problem, "fit", "two versions have the same FIT");
    }
    report
}

fn single(dir: &Path, top: &BTreeMap<String, bool>) -> Report {
    let mut report = Report::new(Kind::Build);
    let name = dir
        .file_name()
        .map_or_else(|| "build".into(), |n| n.to_string_lossy().into_owned());
    version(&mut report, dir, &name, None);
    if !top.contains_key(SUMS) {
        report.add(
            Level::Warning,
            "digest",
            format!("no {SUMS}: only the system image is bound to a digest, by its manifest"),
        );
        return report;
    }
    let sums = text(&dir.join(SUMS), TEXT_LIMIT).and_then(|t| parse_sums(&t, version_name));
    let Some(sums) = report.check("sums", sums) else {
        return report;
    };
    for (file, sum) in &sums {
        if let Some(hashed) = report.check("files", hash(&dir.join(file)))
            && hashed.sha256 != *sum
        {
            let message = format!("{name}/{file} does not match its SHA-256");
            report.add(Level::Problem, "digest", message);
        }
    }
    let unlisted: Vec<_> = top
        .iter()
        .filter(|(f, is_dir)| !**is_dir && f.as_str() != SUMS && !sums.contains_key(*f))
        .map(|(f, _)| f.as_str())
        .collect();
    if !unlisted.is_empty() {
        let message = format!("not in {SUMS}, so not checked: {}", unlisted.join(", "));
        report.add(Level::Warning, "digest", message);
    }
    report
}

fn approved(dir: &Path, top: &BTreeMap<String, bool>, key: Option<&[u8; 32]>) -> Report {
    let mut report = Report::new(Kind::Approved);
    report.signature = "invalid";
    let Some(body) = report.check("approved", text(&dir.join(APPROVED), APPROVED_LIMIT)) else {
        return report;
    };
    let Some(list) = report.check("approved", parse_approved(&body)) else {
        return report;
    };
    report.sequence = Some(list.sequence);
    match key {
        None => report.signature = "not-checked",
        Some(key) if signature_valid(&body, &list, key) => report.signature = "valid",
        Some(_) => report.add(
            Level::Problem,
            "signature",
            "the approval was not signed with this approver key",
        ),
    }
    for name in top.keys() {
        if ![APPROVED, "report", "builds"].contains(&name.as_str()) {
            report.add(Level::Warning, "files", format!("unexpected entry: {name}"));
        }
    }
    let builds = dir.join("builds");
    let mut named = BTreeSet::new();
    for build in &list.builds {
        for (sha, bytes, extension, check) in [
            (
                &build.fit_sha256,
                build.fit_bytes,
                "itb",
                check_fit as fn(&Path, u64) -> Check<()>,
            ),
            (
                &build.system_sha256,
                build.system_bytes,
                "sqfs",
                check_system,
            ),
        ] {
            let file = format!("{sha}.{extension}");
            if !named.insert(file.clone()) {
                continue;
            }
            let path = builds.join(&file);
            let Some(hashed) = report.check("files", hash(&path)) else {
                continue;
            };
            if hashed.sha256 != *sha || hashed.bytes != bytes {
                let message = format!("{}: {file} is not the approved file", build.version);
                report.add(Level::Problem, "digest", message);
            } else {
                let prefix = |e| format!("{}: {e}", build.version);
                report.check(extension, check(&path, bytes).map_err(prefix));
            }
        }
        report.builds.push(json!({
            "version": build.version,
            "commit": null,
            "fit": { "bytes": build.fit_bytes, "sha256": build.fit_sha256 },
            "system": { "bytes": build.system_bytes, "sha256": build.system_sha256 },
        }));
    }
    if let Some(files) = report.check("files", entries(&builds)) {
        for file in files.keys().filter(|f| !named.contains(*f)) {
            let message = format!("builds/{file} is not in the approved list");
            report.add(Level::Warning, "files", message);
        }
    }
    report
}

pub fn parse_key(text: &str) -> Option<[u8; 32]> {
    unhex(text.trim())?.try_into().ok()
}

pub(crate) fn command(mut args: Args) -> Result<Outcome, Failure> {
    let inline = args.value("--approver-key")?;
    let file = args.value("--approver-key-file")?;
    let dir = args
        .positional()
        .ok_or_else(|| Failure::usage("give the directory of the package"))?;
    args.finish()?;
    let key_text = match (inline, file) {
        (Some(_), Some(_)) => {
            return Err(Failure::usage(
                "give either --approver-key or --approver-key-file",
            ));
        }
        (Some(key), None) => Some(key),
        (None, Some(path)) => Some(
            File::open(&path)
                .and_then(|f| read_limited(f, 1024))
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .map_err(|e| Failure::failed(format!("{path}: {e}")))?,
        ),
        (None, None) => None,
    };
    let key = key_text
        .map(|t| {
            parse_key(&t)
                .ok_or_else(|| Failure::usage("the approver key is not 64 hexadecimal digits"))
        })
        .transpose()?;
    let report = verify(Path::new(&dir), key.as_ref())?;
    Ok(outcome(&dir, &report))
}

fn outcome(dir: &str, report: &Report) -> Outcome {
    let ok = !has_problem(&report.findings);
    let not_checked = match report.kind {
        Kind::Approved if report.signature == "valid" => vec!["fit-signature"],
        _ => vec!["approval-signature", "fit-signature"],
    };
    let mut human = format!(
        "{} package: {}\n",
        match report.kind {
            Kind::Release => "Release",
            Kind::Approved => "Approved",
            Kind::Build => "Unpacked build, not a",
        },
        crate::printable(dir)
    );
    if let Some(sequence) = report.sequence {
        human += &format!("Sequence: {sequence}\n");
    }
    human += "\n";
    for build in &report.builds {
        human += &format!(
            "  {}\n",
            crate::printable(build["version"].as_str().unwrap_or("?"))
        );
        if let Some(commit) = build["commit"].as_str() {
            human += &format!("    commit  {commit}\n");
        }
        for part in ["fit", "system"] {
            if let (Some(bytes), Some(sha)) = (
                build[part]["bytes"].as_u64(),
                build[part]["sha256"].as_str(),
            ) {
                human += &format!("    {part:<7} {sha}  {bytes} bytes\n");
            }
        }
    }
    human += "\n";
    for finding in &report.findings {
        human += &finding.line();
    }
    human += match (ok, report.kind, report.signature) {
        (false, ..) => "Result: NOT GOOD. Do not flash or publish this package.\n",
        (true, Kind::Approved, "valid") => {
            "Result: complete, and approved with the key you gave.\n"
        }
        (true, Kind::Build, _) => {
            "Result: the files fit together, but this is only an unpacked build.\n"
        }
        _ => {
            "Result: complete and undamaged. This does NOT show who made it: no signature was checked.\n"
        }
    };
    if ok && report.kind == Kind::Approved && report.signature == "not-checked" {
        human += "To check the approval, add --approver-key with the key you got from a source you trust,\nnever from the package itself.\n";
    }
    human += "The RSA signature inside the FIT is not checked here; tools/approve-package.sh checks it.\n";
    Outcome {
        ok,
        json: json!({
            "path": dir,
            "kind": report.kind.name(),
            "sequence": report.sequence,
            "approval_signature": report.signature,
            "not_checked": not_checked,
            "builds": report.builds,
            "findings": report.findings.iter().map(Finding::json).collect::<Vec<_>>(),
        }),
        human,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn sum(c: char) -> String {
        c.to_string().repeat(64)
    }

    #[test]
    fn version_names() {
        for good in ["1", "0.1.0", "a_b-c", &"x".repeat(64)] {
            assert!(version_name(good), "{good}");
        }
        for bad in ["", ".", "-a", "a/b", "a b", "a..b", "a--b", &"x".repeat(65)] {
            assert!(!version_name(bad), "{bad}");
        }
    }

    #[test]
    fn manifests() {
        let good = format!(
            "format 1\nslot-policy uboot\nbytes 4096\nsha256 {}\n",
            sum('a')
        );
        assert_eq!(parse_manifest(&good).unwrap().bytes, 4096);
        for bad in [
            good.replace("uboot", "stock-loader"),
            good.replace("4096", "04096"),
            good.replace("format 1", "format 2"),
            good.trim_end().to_owned(),
            format!("{good}x"),
            good.replace(&sum('a'), &sum('A')),
        ] {
            assert!(parse_manifest(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sums() {
        let line = |name: &str| format!("{}  {name}\n", sum('0'));
        let both = line("./1.0/ORIGIN") + &line("1.0/cannoli-612.itb");
        assert_eq!(parse_sums(&both, release_file).unwrap().len(), 2);
        for bad in [
            String::new(),
            line("./1.0/ORIGIN") + &line("1.0/ORIGIN"),
            line("../ORIGIN"),
            line("1.0/other"),
            line("/etc/passwd"),
            line("1.0/ORIGIN").trim_end().to_owned(),
            line("1.0/ORIGIN").replace("  ", " "),
        ] {
            assert!(parse_sums(&bad, release_file).is_err(), "{bad}");
        }
    }

    #[test]
    fn origins() {
        let commit = "a1".repeat(20);
        let one = format!("commit {commit}\n");
        for good in [one.clone(), format!("source x\n{one}lab-profile y\n")] {
            assert_eq!(parse_origin(&good), Ok(commit.clone()));
        }
        let crlf = one.replace('\n', "\r\n");
        for bad in [
            "",
            "commit a1\n",
            one.trim_end(),
            &crlf,
            &one.to_uppercase(),
            &one.repeat(2),
        ] {
            assert!(parse_origin(bad).is_err(), "{bad}");
        }
    }

    fn list(body: &str) -> (String, [u8; 32]) {
        let key = SigningKey::from_bytes(&[7; 32]);
        let mut message = SIGN_CONTEXT.to_vec();
        message.extend_from_slice(body.as_bytes());
        let signature = hex(&key.sign(&message).to_bytes());
        (
            format!("{body}signature {signature}\n"),
            key.verifying_key().to_bytes(),
        )
    }

    fn body() -> String {
        format!(
            "{APPROVED_HEADER}\nsequence 3\nbuild 1.0 100 {} 4096 {}\n",
            sum('a'),
            sum('b')
        )
    }

    #[test]
    fn a_signed_list_verifies_only_with_its_key_and_text() {
        let (good, key) = list(&body());
        let parsed = parse_approved(&good).unwrap();
        assert_eq!((parsed.sequence, parsed.builds.len()), (3, 1));
        assert!(signature_valid(&good, &parsed, &key));
        assert!(!signature_valid(&good, &parsed, &[9; 32]));
        assert!(!signature_valid(&good, &parsed, &[0; 32]));

        let changed = good.replace("sequence 3", "sequence 4");
        let parsed = parse_approved(&changed).unwrap();
        assert!(!signature_valid(&changed, &parsed, &key));
    }

    #[test]
    fn malformed_lists() {
        let good = body();
        for bad in [
            good.replace("approved 2", "approved 1"),
            good.replace("sequence 3", "sequence 0"),
            good.replace("sequence 3", "sequence 03"),
            good.replace(" 4096 ", " 4097 "),
            good.replace(" 100 ", " 12697601 "),
            good.replace("build 1.0", "build ../x"),
            format!("{good}\n"),
            format!("{APPROVED_HEADER}\nsequence 3\n"),
            good.clone() + good.lines().last().unwrap() + "\n",
            good.clone() + &good.lines().last().unwrap().replace("1.0", "1.1") + "\n",
        ] {
            assert!(parse_approved(&list(&bad).0).is_err(), "{bad}");
        }
        assert!(parse_approved(&good).is_err());
        assert!(parse_approved(&(list(&good).0 + "more\n")).is_err());
        assert!(parse_approved(list(&good).0.trim_end()).is_err());
    }
}
