use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use bootctl::confirm::{DeviceKey, VerifyingKey};
use bootctl::identity::{BuildIdentity, SystemId, unhex};

use crate::files::is_name;

pub const HEADER: &str = "opendot-ota-registry 1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub version: String,
    pub identity: BuildIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transport {
    Simulation(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub key: DeviceKey,
    pub transport: Transport,
    pub offer: String,
    pub versions: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry {
    builds: Vec<Build>,
    devices: Vec<Device>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    Unreadable(String),
    Header,
    Line(usize, &'static str),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Unreadable(e) => write!(f, "registry: {e}"),
            RegistryError::Header => write!(f, "registry: the first line is not '{HEADER}'"),
            RegistryError::Line(n, what) => write!(f, "registry line {n}: {what}"),
        }
    }
}

impl std::error::Error for RegistryError {}

fn parse_build(fields: &[&str]) -> Result<Build, &'static str> {
    let [version, fit, bytes, sha256] = fields[..] else {
        return Err("build needs VERSION FIT_SHA256 SYSTEM_BYTES SYSTEM_SHA256");
    };
    if !is_name(version) {
        return Err("bad version");
    }
    let system = SystemId::from_manifest(&format!(
        "format 1\nslot-policy uboot\nbytes {bytes}\nsha256 {sha256}\n"
    ))
    .map_err(|_| "bad system identity")?;
    let identity = BuildIdentity {
        fit_sha256: unhex(fit).ok_or("bad FIT SHA-256")?,
        system,
    };
    if !identity.is_complete() {
        return Err("incomplete build identity");
    }
    Ok(Build {
        version: version.to_owned(),
        identity,
    })
}

fn parse_device(fields: &[&str], builds: &[Build]) -> Result<Device, &'static str> {
    let [id, key, transport, offer, versions] = fields[..] else {
        return Err("device needs ID PUBLIC_KEY TRANSPORT OFFER VERSION,...");
    };
    if !is_name(id) {
        return Err("bad device id");
    }
    let key: DeviceKey = unhex(key).ok_or("bad public key")?;
    VerifyingKey::from_bytes(&key).map_err(|_| "bad public key")?;
    let socket = transport
        .strip_prefix("simulation:")
        .ok_or("the only transport that exists is simulation:/SOCKET")?;
    if !socket.starts_with('/') {
        return Err("the socket path is not absolute");
    }
    let versions: Vec<String> = versions.split(',').map(str::to_owned).collect();
    for (i, v) in versions.iter().enumerate() {
        if !builds.iter().any(|b| b.version == *v) {
            return Err("a version without a build line before it");
        }
        if versions[..i].contains(v) {
            return Err("a version listed twice");
        }
    }
    if !versions.iter().any(|v| v == offer) {
        return Err("the offer is not among the versions");
    }
    Ok(Device {
        id: id.to_owned(),
        key,
        transport: Transport::Simulation(PathBuf::from(socket)),
        offer: offer.to_owned(),
        versions,
    })
}

impl Registry {
    pub fn load(path: &Path) -> Result<Registry, RegistryError> {
        let text =
            fs::read_to_string(path).map_err(|e| RegistryError::Unreadable(e.to_string()))?;
        Registry::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Registry, RegistryError> {
        let mut registry = Registry::default();
        let mut lines = text.lines().enumerate();
        if lines.next().map(|(_, l)| l) != Some(HEADER) {
            return Err(RegistryError::Header);
        }
        for (index, line) in lines {
            registry
                .add(line)
                .map_err(|what| RegistryError::Line(index + 1, what))?;
        }
        Ok(registry)
    }

    fn add(&mut self, line: &str) -> Result<(), &'static str> {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields[0] {
            "build" => {
                let build = parse_build(&fields[1..])?;
                if self
                    .builds
                    .iter()
                    .any(|b| b.version == build.version || b.identity == build.identity)
                {
                    return Err("the version or identity is already registered");
                }
                self.builds.push(build);
            }
            "device" => {
                let device = parse_device(&fields[1..], &self.builds)?;
                if self.devices.iter().any(|d| {
                    d.id == device.id || d.key == device.key || d.transport == device.transport
                }) {
                    return Err("the device id, key or transport is already registered");
                }
                self.devices.push(device);
            }
            _ => return Err("neither build nor device"),
        }
        Ok(())
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn build(&self, device: &Device, version: &str) -> Option<&Build> {
        let allowed = device.versions.iter().any(|v| v == version);
        self.builds.iter().find(|b| allowed && b.version == version)
    }

    pub fn version_of(&self, device: &Device, identity: &BuildIdentity) -> Option<&str> {
        self.builds
            .iter()
            .find(|b| b.identity == *identity && device.versions.contains(&b.version))
            .map(|b| b.version.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::confirm::SigningKey;
    use bootctl::identity::hex;

    fn key(n: u8) -> String {
        hex(&SigningKey::from_bytes(&[n; 32]).verifying_key().to_bytes())
    }

    fn build(version: &str, n: u8) -> String {
        format!(
            "build {version} {} 8192 {}\n",
            hex(&[n; 32]),
            hex(&[n + 1; 32])
        )
    }

    fn parse(body: &str) -> Result<Registry, RegistryError> {
        Registry::parse(&format!("{HEADER}\n{body}"))
    }

    #[test]
    fn devices_select_only_their_own_registered_builds() {
        let body = format!(
            "{}{}{}device one {} simulation:/s/1 1.0 1.0,1.1\ndevice two {} simulation:/s/2 1.2 1.2\n",
            build("1.0", 1),
            build("1.1", 3),
            build("1.2", 5),
            key(1),
            key(2)
        );
        let r = parse(&body).unwrap();
        let one = r.device("one").unwrap();
        assert_eq!(r.build(one, "1.1").unwrap().version, "1.1");
        for refused in ["1.2", "1.3", "", "../1.0", "/etc/passwd", "1.0,1.1"] {
            assert_eq!(r.build(one, refused), None);
        }
        let foreign = r.build(r.device("two").unwrap(), "1.2").unwrap().identity;
        assert_eq!(r.version_of(one, &foreign), None);
        assert_eq!(r.device("three"), None);
    }

    #[test]
    fn a_damaged_registry_is_refused() {
        let good = build("1.0", 1);
        for body in [
            format!("{good}{good}"),
            format!("{good}{}", build("1.1", 1)),
            build("../1.0", 1),
            "build 1.0 00 8192 00\n".to_owned(),
            format!("{good}device a {} simulation:/s 1.0 1.0,1.0\n", key(1)),
            format!("{good}device a {} simulation:/s 1.1 1.0\n", key(1)),
            format!("{good}device a {} simulation:/s 1.1 1.0,1.1\n", key(1)),
            format!("{good}device a {} simulation:s 1.0 1.0\n", key(1)),
            format!("{good}device a {} ssh:/s 1.0 1.0\n", key(1)),
            format!("{good}device a {} /dev/ubi0 1.0 1.0\n", key(1)),
            format!("{good}device a/b {} simulation:/s 1.0 1.0\n", key(1)),
            format!("{good}device a 00 simulation:/s 1.0 1.0\n"),
            format!(
                "{good}device a {0} simulation:/s 1.0 1.0\ndevice b {0} simulation:/t 1.0 1.0\n",
                key(1)
            ),
            format!("{good}\n"),
            "command x\n".to_owned(),
        ] {
            assert!(
                matches!(parse(&body), Err(RegistryError::Line(..))),
                "{body}"
            );
        }
        assert_eq!(Registry::parse(""), Err(RegistryError::Header));
    }
}
