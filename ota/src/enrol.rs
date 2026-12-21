use std::error::Error;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use bootctl::confirm::{DeviceKey, VerifyingKey};
use bootctl::identity::hex;

use crate::files::{self, is_name};
use crate::registry::{Transport, parse_transport};

const KEYGEN: &str = "/usr/bin/ssh-keygen";
const KEY_PREFIX: &str = "AAAAC3NzaC1lZDI1NTE5AAAAI";

pub struct Request<'a> {
    pub state: &'a Path,
    pub id: &'a str,
    pub address: &'a str,
    pub host_key_file: &'a Path,
    pub device_key: DeviceKey,
    pub controller_key: [u8; 32],
    pub out: &'a Path,
}

fn blob(line: &str) -> Option<&str> {
    let mut fields = line.trim_end_matches('\n').split(' ');
    let (kind, blob) = (fields.next()?, fields.next()?);
    let plain = blob.len() == 68
        && blob.starts_with(KEY_PREFIX)
        && blob
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'));
    (kind == "ssh-ed25519" && plain).then_some(blob)
}

fn read_small(path: &Path) -> Result<String, Box<dyn Error>> {
    let mut text = String::new();
    fs::File::open(path)?.take(4097).read_to_string(&mut text)?;
    if text.len() > 4096 {
        return Err(format!("{} is too long", path.display()).into());
    }
    Ok(text)
}

fn private_dir(path: &Path) -> Result<(), Box<dyn Error>> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    if fs::metadata(path)?.mode() & 0o7777 != 0o700 {
        return Err("expected a private directory with mode 0700".into());
    }
    Ok(())
}

fn generate(dir: &Path) -> Result<String, Box<dyn Error>> {
    let identity = dir.join("identity");
    let status = Command::new(KEYGEN)
        .env_clear()
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"])
        .arg(&identity)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err("ssh-keygen failed".into());
    }
    let public = dir.join("identity.pub");
    let blob = blob(&read_small(&public)?)
        .ok_or("ssh-keygen wrote an unexpected public key")?
        .to_owned();
    fs::remove_file(public)?;
    if fs::metadata(&identity)?.mode() & 0o7777 != 0o600 {
        return Err("expected a private identity with mode 0600".into());
    }
    Ok(blob)
}

fn outside_git(out: &Path) -> Result<(), Box<dyn Error>> {
    if out.ancestors().any(|a| a.join(".git").exists()) {
        return Err("OUT_DIR is inside a git work tree".into());
    }
    Ok(())
}

fn check_out(out: &Path, owner: u32) -> Result<PathBuf, Box<dyn Error>> {
    let canonical = out.canonicalize()?;
    let meta = fs::symlink_metadata(&canonical)?;
    if !meta.is_dir() || meta.mode() & 0o7777 != 0o700 || meta.uid() != owner {
        return Err("OUT_DIR must be a private directory with mode 0700 of this user".into());
    }
    outside_git(&canonical)?;
    Ok(canonical)
}

fn undo(made: &[PathBuf]) {
    for path in made.iter().rev() {
        let _ = fs::remove_dir_all(path).or_else(|_| fs::remove_file(path));
    }
}

fn build(request: &Request, work: &Path) -> Result<[String; 2], Box<dyn Error>> {
    let pin = {
        let line = read_small(request.host_key_file)?;
        blob(&line)
            .ok_or("the host key file is not an ssh-ed25519 public key")?
            .to_owned()
    };
    let known = format!("opendot ssh-ed25519 {pin}\n");
    let mut blobs = [String::new(), String::new()];
    for (slot, name) in ["install", "control"].iter().enumerate() {
        let dir = work.join(name);
        private_dir(&dir)?;
        blobs[slot] = generate(&dir)?;
        files::create(&dir.join("known_hosts"), known.as_bytes())?;
    }
    if blobs[0] == blobs[1] {
        return Err("the two identities are equal".into());
    }
    Ok(blobs)
}

pub fn enrol(request: &Request) -> Result<String, Box<dyn Error>> {
    if !is_name(request.id) {
        return Err("bad device id".into());
    }
    let Transport::Ssh { host, port } = parse_transport(request.address)? else {
        return Err("the address is not ssh:A.B.C.D:PORT".into());
    };
    VerifyingKey::from_bytes(&request.device_key).map_err(|_| "bad device public key")?;
    let owner = fs::metadata(request.state)?.uid();
    let out = check_out(request.out, owner)?;
    let devices = request.state.join("devices");
    if fs::symlink_metadata(&devices).is_err() {
        private_dir(&devices)?;
        files::sync_parent(&devices)?;
    }
    let target = devices.join(request.id);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(format!("devices/{} already exists", request.id).into());
    }
    let mut suffix = [0; 8];
    getrandom::fill(&mut suffix).map_err(|_| "no randomness")?;
    let work = devices.join(format!(".enrol-{}", hex(&suffix)));
    let mut made = vec![work.clone()];
    let result = (|| -> Result<String, Box<dyn Error>> {
        private_dir(&work)?;
        let blobs = build(request, &work)?;
        let out_files = [
            ("install.pub", format!("ssh-ed25519 {}\n", blobs[0])),
            ("control.pub", format!("ssh-ed25519 {}\n", blobs[1])),
            (
                "controller.pub",
                format!("{}\n", hex(&request.controller_key)),
            ),
        ];
        for (name, text) in &out_files {
            let path = out.join(name);
            files::create(&path, text.as_bytes())?;
            made.push(path);
        }
        private_dir(&target)?;
        made.push(target.clone());
        for name in ["install", "control"] {
            fs::rename(work.join(name), target.join(name))?;
        }
        files::sync_parent(&target)?;
        fs::remove_dir(&work)?;
        made.remove(0);
        Ok(format!(
            "device {} {} ssh:{host}:{port} OFFER VERSION[,VERSION...]",
            request.id,
            hex(&request.device_key)
        ))
    })();
    if result.is_err() {
        undo(&made);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    use bootctl::confirm::SigningKey;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ota-enrol-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    struct Setup {
        root: PathBuf,
        state: PathBuf,
        out: PathBuf,
        host: PathBuf,
        key: DeviceKey,
    }

    impl Setup {
        fn new(name: &str) -> Setup {
            let root = scratch(name);
            let (state, out) = (root.join("state"), root.join("out"));
            private_dir(&state).unwrap();
            private_dir(&out).unwrap();
            let host = root.join("host.pub");
            let made = Command::new(KEYGEN)
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "root@echo", "-f"])
                .arg(root.join("host"))
                .status()
                .unwrap();
            assert!(made.success());
            let key = SigningKey::from_bytes(&[4; 32]).verifying_key().to_bytes();
            Setup {
                root,
                state,
                out,
                host,
                key,
            }
        }

        fn request<'a>(&'a self, id: &'a str, address: &'a str) -> Request<'a> {
            Request {
                state: &self.state,
                id,
                address,
                host_key_file: &self.host,
                device_key: self.key,
                controller_key: [7; 32],
                out: &self.out,
            }
        }

        fn names(&self, dir: &Path) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(dir)
                .map(|d| {
                    d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            names
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn enrolment_makes_two_pinned_identities_and_the_device_files() {
        let s = Setup::new("ok");
        let line = enrol(&s.request("one", "ssh:192.0.2.7:22")).unwrap();
        assert_eq!(
            line,
            format!(
                "device one {} ssh:192.0.2.7:22 OFFER VERSION[,VERSION...]",
                hex(&s.key)
            )
        );
        assert_eq!(
            s.names(&s.out),
            ["control.pub", "controller.pub", "install.pub"]
        );
        assert_eq!(s.names(&s.state.join("devices")), ["one"]);
        let hostline = fs::read_to_string(&s.host).unwrap();
        let pin = format!(
            "opendot ssh-ed25519 {}\n",
            hostline.split(' ').nth(1).unwrap()
        );
        let mut blobs = Vec::new();
        for name in ["install", "control"] {
            let dir = s.state.join("devices/one").join(name);
            assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o7777, 0o700);
            assert_eq!(s.names(&dir), ["identity", "known_hosts"]);
            assert_eq!(fs::read_to_string(dir.join("known_hosts")).unwrap(), pin);
            assert_eq!(
                fs::metadata(dir.join("identity")).unwrap().mode() & 0o7777,
                0o600
            );
            let public = fs::read_to_string(s.out.join(format!("{name}.pub"))).unwrap();
            assert_eq!(public.len(), "ssh-ed25519 \n".len() + 68);
            assert!(blob(&public).is_some() && public.ends_with('\n'));
            assert_eq!(
                fs::metadata(s.out.join(format!("{name}.pub")))
                    .unwrap()
                    .mode()
                    & 0o7777,
                0o600
            );
            let derived = Command::new(KEYGEN)
                .arg("-y")
                .arg("-f")
                .arg(dir.join("identity"))
                .output()
                .unwrap();
            let derived = String::from_utf8(derived.stdout).unwrap();
            assert_eq!(blob(&derived), blob(&public));
            blobs.push(public);
        }
        assert_ne!(blobs[0], blobs[1]);
        assert_eq!(
            fs::read_to_string(s.out.join("controller.pub")).unwrap(),
            format!("{}\n", "07".repeat(32))
        );
        let pairs = {
            let key = hex(&s.key);
            let registry = crate::registry::Registry::parse(&format!(
                "{}\nbuild 1.0 100 {} 8192 {}\ndevice one {key} ssh:192.0.2.7:22 1.0 1.0\n",
                crate::registry::HEADER,
                hex(&[1; 32]),
                hex(&[2; 32])
            ))
            .unwrap();
            crate::real::open(&s.state, &registry).unwrap()
        };
        assert_eq!(pairs.len(), 1);
    }

    #[test]
    fn nothing_is_overwritten() {
        let s = Setup::new("again");
        enrol(&s.request("one", "ssh:192.0.2.7:22")).unwrap();
        let before = fs::read(s.out.join("install.pub")).unwrap();
        assert!(enrol(&s.request("one", "ssh:192.0.2.7:22")).is_err());
        assert_eq!(fs::read(s.out.join("install.pub")).unwrap(), before);
        assert!(enrol(&s.request("two", "ssh:192.0.2.8:22")).is_err());
        assert_eq!(s.names(&s.state.join("devices")), ["one"]);
        assert_eq!(s.names(&s.out).len(), 3);
    }

    #[test]
    fn a_failure_leaves_no_device_directory() {
        let s = Setup::new("fail");
        for (id, address) in [
            ("a/b", "ssh:192.0.2.7:22"),
            ("one", "ssh:0.0.0.0:22"),
            ("one", "ssh:192.0.2.7:0"),
            ("one", "simulation:/s"),
        ] {
            assert!(enrol(&s.request(id, address)).is_err());
        }
        fs::write(&s.host, "ssh-rsa AAAA\n").unwrap();
        assert!(enrol(&s.request("one", "ssh:192.0.2.7:22")).is_err());
        let fresh = Setup::new("fail2");
        fs::write(fresh.out.join("controller.pub"), "kept").unwrap();
        assert!(enrol(&fresh.request("one", "ssh:192.0.2.7:22")).is_err());
        assert_eq!(s.names(&s.state.join("devices")).len(), 0);
        assert_eq!(
            fresh.names(&fresh.state.join("devices")),
            Vec::<String>::new()
        );
        assert_eq!(fs::read(fresh.out.join("controller.pub")).unwrap(), b"kept");
        assert_eq!(fresh.names(&fresh.out), ["controller.pub"]);
    }

    #[test]
    fn the_output_directory_must_be_private_and_outside_git() {
        let s = Setup::new("out");
        fs::set_permissions(&s.out, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(enrol(&s.request("one", "ssh:192.0.2.7:22")).is_err());
        fs::set_permissions(&s.out, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        fs::create_dir(s.root.join(".git")).unwrap();
        assert!(enrol(&s.request("one", "ssh:192.0.2.7:22")).is_err());
        assert!(s.names(&s.state.join("devices")).is_empty());
        let missing = Request {
            out: &s.root.join("nope"),
            ..s.request("one", "ssh:192.0.2.7:22")
        };
        assert!(enrol(&missing).is_err());
    }
}
