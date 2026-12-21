use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use bootctl::confirm::VerifyingKey;
use bootctl::identity::unhex;

use crate::boot_ssh::Endpoint;
use crate::registry::{Registry, Transport};
use crate::service::Pair;

pub const USER: &str = "root";

pub fn approver(state: &Path) -> Result<VerifyingKey, String> {
    let bad = || "approver.pub is not 64 lower-case hex characters and a newline".to_owned();
    let path = state.join("approver.pub");
    let meta = path
        .symlink_metadata()
        .map_err(|e| format!("approver.pub: {e}"))?;
    if !meta.is_file() || meta.len() != 65 {
        return Err(bad());
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("approver.pub: {e}"))?;
    let key = text.strip_suffix('\n').and_then(unhex).ok_or_else(bad)?;
    VerifyingKey::from_bytes(&key).map_err(|_| bad())
}

fn endpoint(base: &Path, name: &str, host: &str, port: u16) -> io::Result<Endpoint> {
    Endpoint::address(base.join(name), USER, host, port)
}

pub fn open(state: &Path, registry: &Registry) -> Result<Vec<Pair>, String> {
    let mut pairs = Vec::new();
    for device in registry.devices() {
        let Transport::Ssh { host, port } = device.transport else {
            continue;
        };
        let id = &device.id;
        let base = state.join("devices").join(id);
        let host = host.to_string();
        let open = |name: &str| {
            endpoint(&base, name, &host, port).map_err(|e| {
                format!(
                    "device {id}: the private directory devices/{id}/{name} is missing or unsafe ({e})"
                )
            })
        };
        let (install, control) = (open("install")?, open("control")?);
        if !install.paired(&control).unwrap_or(false) {
            return Err(format!(
                "device {id}: install and control need different identities and the same host pin"
            ));
        }
        let owner = fs::metadata(state).map_err(|e| e.to_string())?.uid();
        if fs::metadata(&base).map_err(|e| e.to_string())?.uid() != owner {
            return Err(format!("device {id}: devices/{id} has another owner"));
        }
        pairs.push(Pair {
            id: id.clone(),
            install,
            control,
        });
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::path::PathBuf;

    use bootctl::confirm::SigningKey;
    use bootctl::identity::hex;

    use crate::registry::HEADER;

    pub(crate) fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ota-real-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    const PIN: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn private(path: &Path, files: &[(&str, &str)]) {
        fs::DirBuilder::new().mode(0o700).create(path).unwrap();
        for (name, text) in files {
            fs::write(path.join(name), text).unwrap();
            fs::set_permissions(path.join(name), fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn device(state: &Path, id: &str, pins: [&str; 2], keys: [&str; 2]) {
        let base = state.join("devices").join(id);
        fs::create_dir_all(state.join("devices")).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&base).unwrap();
        for (name, (pin, key)) in ["install", "control"].iter().zip(pins.iter().zip(keys)) {
            private(
                &base.join(name),
                &[
                    ("identity", key),
                    ("known_hosts", &format!("opendot ssh-ed25519 {pin}\n")),
                ],
            );
        }
    }

    fn registry(id: &str) -> Registry {
        let key = hex(&SigningKey::from_bytes(&[1; 32]).verifying_key().to_bytes());
        Registry::parse(&format!(
            "{HEADER}\nbuild 1.0 100 {} 8192 {}\ndevice {id} {key} ssh:192.0.2.7:22 1.0 1.0\n",
            hex(&[1; 32]),
            hex(&[2; 32])
        ))
        .unwrap()
    }

    #[test]
    fn two_private_directories_with_one_pin_open_a_pair() {
        let state = scratch("pair");
        device(&state, "one", [PIN, PIN], ["a", "b"]);
        let pairs = open(&state, &registry("one")).unwrap();
        assert_eq!(pairs.len(), 1);
        assert!(pairs[0].install.is_at("192.0.2.7".parse().unwrap(), 22));
        fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn a_shared_identity_a_different_pin_or_a_bad_mode_refuses_the_device() {
        let other = "AAAAC3NzaC1lZDI1NTE5AAAAIBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        for (name, pins, keys) in [
            ("same", [PIN, PIN], ["a", "a"]),
            ("pins", [PIN, other], ["a", "b"]),
        ] {
            let state = scratch(name);
            device(&state, "one", pins, keys);
            let why = open(&state, &registry("one")).err().unwrap();
            assert!(why.contains("device one"), "{why}");
            fs::remove_dir_all(&state).unwrap();
        }
        let state = scratch("mode");
        device(&state, "one", [PIN, PIN], ["a", "b"]);
        let identity = state.join("devices/one/control/identity");
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(
            open(&state, &registry("one"))
                .err()
                .unwrap()
                .contains("control")
        );
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(
            state.join("devices/one/install"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(
            open(&state, &registry("one"))
                .err()
                .unwrap()
                .contains("install")
        );
        fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn missing_directories_name_the_device() {
        let state = scratch("missing");
        let why = open(&state, &registry("one")).err().unwrap();
        assert!(
            why.contains("device one") && why.contains("install"),
            "{why}"
        );
        fs::create_dir_all(state.join("devices")).unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(state.join("devices/one"))
            .unwrap();
        private(
            &state.join("devices/one/install"),
            &[
                ("identity", "a"),
                ("known_hosts", &format!("opendot ssh-ed25519 {PIN}\n")),
            ],
        );
        let why = open(&state, &registry("one")).err().unwrap();
        assert!(
            why.contains("device one") && why.contains("control"),
            "{why}"
        );
        fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn a_symlinked_directory_is_refused() {
        let state = scratch("link");
        device(&state, "real", [PIN, PIN], ["a", "b"]);
        std::os::unix::fs::symlink(state.join("devices/real"), state.join("devices/one")).unwrap();
        assert!(open(&state, &registry("one")).is_err());
        fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn the_approver_key_is_exact_hex() {
        let state = scratch("approver");
        let good = hex(&SigningKey::from_bytes(&[9; 32]).verifying_key().to_bytes());
        let write = |text: &str| fs::write(state.join("approver.pub"), text).unwrap();
        assert!(approver(&state).is_err());
        write(&format!("{good}\n"));
        assert!(approver(&state).is_ok());
        for bad in [
            good.clone(),
            format!("{good}\n\n"),
            format!("{}\n", good.to_uppercase()),
            format!("{}\n", &good[2..]),
            "zz".repeat(32) + "\n",
            String::new(),
        ] {
            write(&bad);
            assert!(approver(&state).is_err(), "{bad:?}");
        }
        fs::remove_dir_all(&state).unwrap();
    }
}
