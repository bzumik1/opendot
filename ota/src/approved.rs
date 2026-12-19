use std::fmt;
use std::fs;
use std::path::Path;

use bootctl::identity::{BuildIdentity, SystemId, hex, unhex};

use crate::files::is_name;

pub const HEADER: &str = "opendot-ota-approved 1";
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
pub struct Approved {
    builds: Vec<Build>,
}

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

impl Approved {
    pub fn load(path: &Path) -> Result<Approved, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("approved builds: {e}"))?;
        Approved::parse(&text).map_err(|e| format!("approved builds: {e}"))
    }

    pub fn parse(text: &str) -> Result<Approved, &'static str> {
        let body = text
            .strip_prefix(HEADER)
            .and_then(|t| t.strip_prefix('\n'))
            .ok_or("bad first line")?;
        let mut approved = Approved::default();
        for line in body.lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            if fields[0] != "build" {
                return Err("not a build line");
            }
            approved.add(&fields[1..])?;
        }
        Ok(approved)
    }

    pub fn add(&mut self, fields: &[&str]) -> Result<(), &'static str> {
        let (version, package) = fields.split_first().ok_or("no version")?;
        if !is_name(version) {
            return Err("bad version");
        }
        let package = Package::from_fields(package)?;
        if self.version(version).is_some() || self.by_fit(&package.identity.fit_sha256).is_some() {
            return Err("the version or FIT is already registered");
        }
        self.builds.push(Build {
            version: (*version).to_owned(),
            package,
        });
        Ok(())
    }

    pub fn builds(&self) -> &[Build] {
        &self.builds
    }

    pub fn version(&self, version: &str) -> Option<&Build> {
        self.builds.iter().find(|b| b.version == version)
    }

    pub fn by_fit(&self, sha256: &[u8; 32]) -> Option<&Package> {
        self.builds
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
            "{HEADER}\nbuild {version} {fit_bytes} {} {system_bytes} {}\n",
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
            let parsed = Approved::parse(&line("1.0", fit, 1, system));
            assert_eq!(parsed.is_ok(), good, "{fit} {system}");
        }
    }

    #[test]
    fn a_build_is_approved_only_as_a_whole() {
        let approved = Approved::parse(&line("1.0", "100", 1, "4096")).unwrap();
        let good = approved.builds()[0].package;
        assert!(approved.holds(&good));
        assert_eq!(
            Package::from_fields(&good.to_string().split(' ').collect::<Vec<_>>()),
            Ok(good)
        );
        let mut other = [good; 4];
        other[0].fit_bytes += 1;
        other[1].identity.fit_sha256[0] ^= 1;
        other[2].identity.system.bytes += 4096;
        other[3].identity.system.sha256[0] ^= 1;
        assert!(other.iter().all(|p| !approved.holds(p)));
    }

    #[test]
    fn a_damaged_manifest_is_refused() {
        let good = line("1.0", "100", 1, "4096");
        let build = good.lines().nth(1).unwrap().to_owned();
        for bad in [
            String::new(),
            build.clone(),
            format!("{good}{build}\n"),
            format!("{good}{}\n", build.replace("1.0", "1.1")),
            format!("{good}\n"),
            good.replace("1.0", "../1.0"),
        ] {
            assert!(Approved::parse(&bad).is_err(), "{bad}");
        }
    }
}
