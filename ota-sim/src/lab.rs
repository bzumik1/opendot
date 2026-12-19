use std::fs;
use std::path::Path;

use bootctl::confirm::VerifyingKey;
use bootctl::identity::hex;
use otactl::registry::HEADER;

use crate::device::{Behaviour, Device, Failure, Image};
use crate::server;

pub fn create(
    dir: &Path,
    controller: &VerifyingKey,
    devices: &[&str],
    builds: &[(&str, Behaviour)],
    offer: &str,
) -> Result<String, Failure> {
    let (first, _) = builds.first().ok_or("no build")?;
    let images = dir.join("images");
    fs::create_dir(&images)?;
    let mut registry = format!("{HEADER}\n");
    let mut made = Vec::new();
    for (version, behaviour) in builds {
        let image = Image::make(version, *behaviour);
        let id = image.identity();
        image.write(&images.join(hex(&id.fit_sha256)))?;
        registry.push_str(&format!(
            "build {version} {} {} {}\n",
            hex(&id.fit_sha256),
            id.system.bytes,
            hex(&id.system.sha256)
        ));
        made.push((*version, image));
    }
    let versions: Vec<&str> = builds.iter().map(|(v, _)| *v).collect();
    for name in devices {
        let home = dir.join(name);
        let initial = &made
            .iter()
            .find(|(v, _)| v == first)
            .ok_or("no first build")?
            .1;
        let key = Device::create(&home, controller, initial)?;
        registry.push_str(&format!(
            "device {name} {} simulation:{} {offer} {}\n",
            hex(&key.to_bytes()),
            server::socket(&fs::canonicalize(&home)?).display(),
            versions.join(",")
        ));
    }
    Ok(registry)
}
