use std::fmt;
use std::io::{self, Read};
use std::path::Path;

use bootctl::confirm::{SIGNATURE_BYTES, Signature, VerifyingKey};
use bootctl::identity::{BuildIdentity, SystemId, hex, unhex};

use crate::files::is_name;
use crate::measure::read_only;

pub const HEADER: &str = "opendot-ota-approved 2";
pub const MAX_LIST_BYTES: usize = 16 * 1024;
const CONTEXT: &[u8] = b"opendot approved builds 1\0";
const SIGNATURE: &str = "signature ";
pub const MAX_FIT_BYTES: u32 = 12_697_600;
pub const MAX_SYSTEM_BYTES: u32 = 131_088_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Package {
    pub fit_bytes: u32,
    pub identity: BuildIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub version: String,
    pub package: Package,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Builds(Vec<Build>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approved {
    pub sequence: u64,
    pub builds: Builds,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListError {
    TooLong,
    NotSigned,
    BadSignature,
    Malformed(&'static str),
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ListError::TooLong => "too-long",
            ListError::NotSigned => "not-signed",
            ListError::BadSignature => "bad-signature",
            ListError::Malformed(_) => "malformed",
        })
    }
}

impl std::error::Error for ListError {}

impl Package {
    pub fn from_fields(fields: &[&str]) -> Result<Package, &'static str> {
        let [fit_bytes, fit, system_bytes, system] = fields[..] else {
            return Err("a build needs FIT_BYTES FIT_SHA256 SYSTEM_BYTES SYSTEM_SHA256");
        };
        let system = SystemId::from_manifest(&format!(
            "format 1\nslot-policy uboot\nbytes {system_bytes}\nsha256 {system}\n"
        ))
        .map_err(|_| "bad system identity")?;
        let package = Package {
            fit_bytes: fit_bytes.parse().map_err(|_| "bad FIT length")?,
            identity: BuildIdentity {
                fit_sha256: unhex(fit).ok_or("bad FIT SHA-256")?,
                system,
            },
        };
        if package.fit_bytes.to_string() != fit_bytes {
            return Err("bad FIT length");
        }
        if !package.identity.is_complete() {
            return Err("incomplete build identity");
        }
        if !(1..=MAX_FIT_BYTES).contains(&package.fit_bytes) || system.bytes > MAX_SYSTEM_BYTES {
            return Err("the build does not fit the slot");
        }
        Ok(package)
    }
}

impl fmt::Display for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {} {}",
            self.fit_bytes,
            hex(&self.identity.fit_sha256),
            self.identity.system.bytes,
            hex(&self.identity.system.sha256)
        )
    }
}

impl fmt::Display for Build {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "build {} {}", self.version, self.package)
    }
}

pub fn body(sequence: u64, builds: &Builds) -> String {
    let lines: String = builds.iter().map(|b| format!("{b}\n")).collect();
    format!("{HEADER}\nsequence {sequence}\n{lines}")
}

pub fn signed_message(body: &str) -> Vec<u8> {
    [CONTEXT, body.as_bytes()].concat()
}

pub fn with_signature(body: &str, signature: &[u8; SIGNATURE_BYTES]) -> Vec<u8> {
    format!("{body}{SIGNATURE}{}\n", hex(signature)).into_bytes()
}

pub fn carried(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match read_only(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let mut list = Vec::new();
    file.take(MAX_LIST_BYTES as u64 + 1)
        .read_to_end(&mut list)?;
    if list.len() > MAX_LIST_BYTES {
        return Err(io::Error::other("longer than its limit"));
    }
    Ok(Some(list))
}

fn parse(body: &str) -> Result<Approved, &'static str> {
    let mut lines = body
        .strip_suffix('\n')
        .ok_or("the last line is cut")?
        .split('\n');
    if lines.next() != Some(HEADER) {
        return Err("bad first line");
    }
    let number = lines
        .next()
        .and_then(|l| l.strip_prefix("sequence "))
        .ok_or("no sequence")?;
    let sequence: u64 = number.parse().map_err(|_| "bad sequence")?;
    if sequence == 0 || sequence.to_string() != number {
        return Err("bad sequence");
    }
    let mut builds = Builds::default();
    for line in lines {
        let fields: Vec<&str> = line.split(' ').collect();
        if fields[0] != "build" {
            return Err("not a build line");
        }
        builds.add(&fields[1..])?;
    }
    if builds.0.is_empty() {
        return Err("no build");
    }
    Ok(Approved { sequence, builds })
}

impl Approved {
    pub fn open(approver: &VerifyingKey, list: &[u8]) -> Result<Approved, ListError> {
        if list.len() > MAX_LIST_BYTES {
            return Err(ListError::TooLong);
        }
        let text = std::str::from_utf8(list).map_err(|_| ListError::NotSigned)?;
        let at = text
            .rfind(&format!("\n{SIGNATURE}"))
            .ok_or(ListError::NotSigned)?;
        let (body, last) = text.split_at(at + 1);
        let signature: [u8; SIGNATURE_BYTES] = last
            .strip_prefix(SIGNATURE)
            .and_then(|l| l.strip_suffix('\n'))
            .and_then(unhex)
            .ok_or(ListError::NotSigned)?;
        approver
            .verify_strict(&signed_message(body), &Signature::from_bytes(&signature))
            .map_err(|_| ListError::BadSignature)?;
        parse(body).map_err(ListError::Malformed)
    }
}

impl Builds {
    pub fn add(&mut self, fields: &[&str]) -> Result<(), &'static str> {
        let (version, package) = fields.split_first().ok_or("no version")?;
        if !is_name(version) {
            return Err("bad version");
        }
        let package = Package::from_fields(package)?;
        if self.version(version).is_some() || self.by_fit(&package.identity.fit_sha256).is_some() {
            return Err("the version or FIT is already registered");
        }
        self.0.push(Build {
            version: (*version).to_owned(),
            package,
        });
        Ok(())
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Build> {
        self.0.iter()
    }

    pub fn version(&self, version: &str) -> Option<&Build> {
        self.0.iter().find(|b| b.version == version)
    }

    pub fn by_fit(&self, sha256: &[u8; 32]) -> Option<&Package> {
        self.0
            .iter()
            .map(|b| &b.package)
            .find(|p| p.identity.fit_sha256 == *sha256)
    }

    pub fn holds(&self, package: &Package) -> bool {
        self.by_fit(&package.identity.fit_sha256) == Some(package)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(version: &str, fit_bytes: &str, fit: u8, system_bytes: &str) -> String {
        format!(
            "{HEADER}\nsequence 1\nbuild {version} {fit_bytes} {} {system_bytes} {}\n",
            hex(&[fit; 32]),
            hex(&[9; 32])
        )
    }

    #[test]
    fn the_limits_of_the_slot_are_exact() {
        for (fit, system, good) in [
            ("12697600", "131088384", true),
            ("12697601", "4096", false),
            ("1", "131092480", false),
            ("0", "4096", false),
            ("01", "4096", false),
            ("+1", "4096", false),
            ("1", "4097", false),
            ("1", "0", false),
        ] {
            let parsed = parse(&line("1.0", fit, 1, system));
            assert_eq!(parsed.is_ok(), good, "{fit} {system}");
        }
    }

    #[test]
    fn a_build_is_approved_only_as_a_whole() {
        let text = line("1.0", "100", 1, "4096");
        let approved = parse(&text).unwrap();
        assert_eq!(body(1, &approved.builds), text);
        let good = approved.builds.version("1.0").unwrap().package;
        assert!(approved.builds.holds(&good));
        assert_eq!(
            Package::from_fields(&good.to_string().split(' ').collect::<Vec<_>>()),
            Ok(good)
        );
        let mut other = [good; 4];
        other[0].fit_bytes += 1;
        other[1].identity.fit_sha256[0] ^= 1;
        other[2].identity.system.bytes += 4096;
        other[3].identity.system.sha256[0] ^= 1;
        assert!(other.iter().all(|p| !approved.builds.holds(p)));
    }

    #[test]
    fn a_damaged_manifest_is_refused() {
        let good = line("1.0", "100", 1, "4096");
        let build = good.lines().nth(2).unwrap().to_owned();
        for bad in [
            String::new(),
            build.clone(),
            format!("{good}{build}\n"),
            format!("{good}{}\n", build.replace("1.0", "1.1")),
            format!("{good}\n"),
            good.trim_end().to_owned(),
            good.replace('\n', "\r\n"),
            good.replace("1.0", "../1.0"),
            good.replace(" 2\n", " 1\n"),
            good.replace("sequence 1\n", ""),
            good.replace("sequence 1\n", "sequence 0\n"),
            good.replace("sequence 1\n", "sequence 01\n"),
            good.replace("sequence 1\n", "sequence +1\n"),
            good.replace("sequence 1\n", "sequence 18446744073709551616\n"),
            format!("{HEADER}\nsequence 1\n"),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }
}
