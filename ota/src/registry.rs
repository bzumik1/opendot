use std::fmt;
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use bootctl::confirm::{DeviceKey, VerifyingKey};
use bootctl::identity::{BuildIdentity, unhex};

use crate::approved::{Build, Builds};
use crate::files::is_name;

pub const HEADER: &str = "opendot-ota-registry 2";

const BAD_SSH: &str =
    "an ssh transport is ssh:A.B.C.D:PORT with a unicast address and a port above 0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transport {
    Simulation(PathBuf),
    Ssh { host: Ipv4Addr, port: u16 },
}

impl Transport {
    pub fn is_ssh(&self) -> bool {
        matches!(self, Transport::Ssh { .. })
    }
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
    builds: Builds,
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

pub fn parse_transport(text: &str) -> Result<Transport, &'static str> {
    if let Some(address) = text.strip_prefix("ssh:") {
        let (host, port) = address.split_once(':').ok_or(BAD_SSH)?;
        let host: Ipv4Addr = host.parse().map_err(|_| BAD_SSH)?;
        let port: u16 = port.parse().map_err(|_| BAD_SSH)?;
        let canonical = format!("{host}:{port}");
        if canonical != address
            || port == 0
            || host.is_unspecified()
            || host.is_broadcast()
            || host.is_multicast()
        {
            return Err(BAD_SSH);
        }
        return Ok(Transport::Ssh { host, port });
    }
    let socket = text
        .strip_prefix("simulation:")
        .ok_or("the transports are simulation:/SOCKET and ssh:A.B.C.D:PORT")?;
    if !socket.starts_with('/') {
        return Err("the socket path is not absolute");
    }
    Ok(Transport::Simulation(PathBuf::from(socket)))
}

fn parse_device(fields: &[&str], builds: &Builds) -> Result<Device, &'static str> {
    let [id, key, transport, offer, versions] = fields[..] else {
        return Err("device needs ID PUBLIC_KEY TRANSPORT OFFER VERSION,...");
    };
    if !is_name(id) {
        return Err("bad device id");
    }
    let key: DeviceKey = unhex(key).ok_or("bad public key")?;
    VerifyingKey::from_bytes(&key).map_err(|_| "bad public key")?;
    let transport = parse_transport(transport)?;
    let versions: Vec<String> = versions.split(',').map(str::to_owned).collect();
    for (i, v) in versions.iter().enumerate() {
        if builds.version(v).is_none() {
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
        transport,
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
            "build" => self.builds.add(&fields[1..])?,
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

    pub fn has_simulation(&self) -> bool {
        self.devices
            .iter()
            .any(|d| matches!(d.transport, Transport::Simulation(_)))
    }

    pub fn has_ssh(&self) -> bool {
        self.devices
            .iter()
            .any(|d| matches!(d.transport, Transport::Ssh { .. }))
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn build(&self, device: &Device, version: &str) -> Option<&Build> {
        let allowed = device.versions.iter().any(|v| v == version);
        self.builds.version(version).filter(|_| allowed)
    }

    pub(crate) fn matches_approval(&self, device: &Device, approved: &Builds) -> bool {
        device.versions.iter().all(|version| {
            self.build(device, version)
                .is_some_and(|build| approved.version(version) == Some(build))
        })
    }

    pub fn version_of(&self, device: &Device, identity: &BuildIdentity) -> Option<&str> {
        self.builds
            .iter()
            .find(|b| b.package.identity == *identity && device.versions.contains(&b.version))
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
            "build {version} 100 {} 8192 {}\n",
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
        let foreign = r
            .build(r.device("two").unwrap(), "1.2")
            .unwrap()
            .package
            .identity;
        assert_eq!(r.version_of(one, &foreign), None);
        assert_eq!(r.device("three"), None);
    }

    #[test]
    fn approval_covers_each_allowed_version_with_its_own_exact_package() {
        let first = build("1.0", 1);
        let second = build("1.1", 3);
        let extra = build("1.2", 5);
        let registry = parse(&format!(
            "{first}{second}{extra}device one {} simulation:/s 1.1 1.0,1.1\n",
            key(1)
        ))
        .unwrap();
        let device = registry.device("one").unwrap();
        let matches =
            |lines: String| registry.matches_approval(device, &parse(&lines).unwrap().builds);
        assert!(matches(format!("{second}{first}")));
        assert!(matches(format!("{first}{second}{extra}")));
        assert!(!matches(first.clone()));
        assert!(!matches(second.clone()));
        assert!(!matches(format!("{first}{}", build("2.0", 3))));
        assert!(!matches(format!("{}{}", build("1.0", 3), build("1.1", 1))));
        assert!(!matches(
            format!("{first}{second}").replace("1.1 100", "1.1 101")
        ));
        assert!(!matches(format!("{first}{second}").replace("8192", "4096")));
        assert!(!matches(
            format!("{first}{second}").replace(&hex(&[4; 32]), &hex(&[8; 32]))
        ));
    }

    #[test]
    fn a_damaged_registry_is_refused() {
        let good = build("1.0", 1);
        for body in [
            format!("{good}{good}"),
            format!("{good}{}", build("1.1", 1)),
            build("../1.0", 1),
            "build 1.0 100 00 8192 00\n".to_owned(),
            format!("{good}device a {} simulation:/s 1.0 1.0,1.0\n", key(1)),
            format!("{good}device a {} simulation:/s 1.1 1.0\n", key(1)),
            format!("{good}device a {} simulation:/s 1.1 1.0,1.1\n", key(1)),
            format!("{good}device a {} simulation:s 1.0 1.0\n", key(1)),
            format!("{good}device a {} ssh:/s 1.0 1.0\n", key(1)),
            format!("{good}device a {} ssh:host:22 1.0 1.0\n", key(1)),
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

    fn ssh_device(address: &str) -> Result<Registry, RegistryError> {
        parse(&format!(
            "{}device a {} {address} 1.0 1.0\n",
            build("1.0", 1),
            key(1)
        ))
    }

    #[test]
    fn an_ssh_device_is_registered_by_its_canonical_address() {
        for (address, host, port) in [
            ("ssh:192.0.2.7:22", [192, 0, 2, 7], 22),
            ("ssh:127.0.0.1:2222", [127, 0, 0, 1], 2222),
            ("ssh:198.51.100.3:65535", [198, 51, 100, 3], 65535),
        ] {
            let registry = ssh_device(address).unwrap();
            assert_eq!(
                registry.device("a").unwrap().transport,
                Transport::Ssh {
                    host: Ipv4Addr::from(host),
                    port
                }
            );
            assert!(registry.has_ssh() && !registry.has_simulation());
        }
        let both = parse(&format!(
            "{}device a {} ssh:192.0.2.7:22 1.0 1.0\ndevice b {} simulation:/s 1.0 1.0\n",
            build("1.0", 1),
            key(1),
            key(2)
        ))
        .unwrap();
        assert!(both.has_ssh() && both.has_simulation());
    }

    #[test]
    fn a_malformed_ssh_address_is_refused() {
        for address in [
            "ssh:",
            "ssh:192.0.2.7",
            "ssh:192.0.2.7:",
            "ssh:192.0.2.7:0",
            "ssh:192.0.2.7:022",
            "ssh:192.0.2.7:+22",
            "ssh:192.0.2.7:65536",
            "ssh:192.0.2.7:22:22",
            "ssh:192.0.2.07:22",
            "ssh:192.000.2.7:22",
            "ssh:192.0.2:22",
            "ssh:192.0.2.256:22",
            "ssh:0.0.0.0:22",
            "ssh:255.255.255.255:22",
            "ssh:224.0.0.1:22",
            "ssh:239.255.255.250:22",
            "ssh:[::1]:22",
            "ssh:localhost:22",
            "ssh: 192.0.2.7:22",
            "ssh:/s",
            "SSH:192.0.2.7:22",
            "ssh://192.0.2.7:22",
        ] {
            assert!(
                matches!(ssh_device(address), Err(RegistryError::Line(..))),
                "{address}"
            );
        }
    }

    #[test]
    fn two_devices_may_not_share_an_ssh_address_and_port() {
        let body = |a: &str, b: &str| {
            format!(
                "{}device a {} {a} 1.0 1.0\ndevice b {} {b} 1.0 1.0\n",
                build("1.0", 1),
                key(1),
                key(2)
            )
        };
        assert!(parse(&body("ssh:192.0.2.7:22", "ssh:192.0.2.7:23")).is_ok());
        assert!(parse(&body("ssh:192.0.2.7:22", "ssh:192.0.2.8:22")).is_ok());
        assert!(parse(&body("ssh:192.0.2.7:22", "ssh:192.0.2.7:22")).is_err());
    }
}
