use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::identity::{BootId, RunningSystem, parse_uuid};
use crate::link::SupervisorSocket;
use crate::supervisor::{Moment, SupervisorCheck, SupervisorLink, SupervisorReport};
use crate::txn::{CommitLink, HealthCheck, LocalHealth};

const COMPLETED: &str = "/run/opendot-boot-completed";
const SUPERVISE: &str = "/usr/sbin/opendot-agent-supervise";
const SOUND_NODE: &str = "/proc/device-tree/sound";
const SOUND_CARDS: &str = "/proc/asound/cards";
const SOUND_CARD: &str = "mt-snd-card";
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct DeviceLink {
    socket: SupervisorSocket,
}

impl DeviceLink {
    pub fn health(&mut self, running: &RunningSystem) -> Result<LocalHealth, HealthCheck> {
        self.check_local(running)?;
        let supervisor = SupervisorReport::read().map_err(|_| HealthCheck::Unavailable)?;
        Ok(LocalHealth {
            supervisor,
            boot_completed: true,
            agent: true,
        })
    }
}

impl SupervisorLink for DeviceLink {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        self.socket.now()
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        self.socket.ask(request)
    }

    fn answer(&mut self, timeout: Duration) -> Result<String, SupervisorCheck> {
        self.socket.answer(timeout)
    }
}

fn completed(path: &Path, boot: &BootId) -> Result<(), HealthCheck> {
    let bad = HealthCheck::BootCompleted;
    let meta = fs::symlink_metadata(path).map_err(|_| bad)?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() != 37 || meta.mode() & 0o022 != 0 {
        return Err(bad);
    }
    let text = fs::read_to_string(path).map_err(|_| bad)?;
    if text.strip_suffix('\n').and_then(parse_uuid).as_ref() != Some(boot) {
        return Err(bad);
    }
    Ok(())
}

fn sound(node: &Path, cards: &Path) -> Result<(), HealthCheck> {
    match fs::symlink_metadata(node) {
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(HealthCheck::Unavailable),
    }
    let text = fs::read_to_string(cards).map_err(|_| HealthCheck::Sound)?;
    let mut names = text.lines().filter_map(|line| {
        let (_, card) = line.split_once("]: ")?;
        Some(card.split_once(" - ")?.1)
    });
    if names.any(|name| name == SOUND_CARD) {
        Ok(())
    } else {
        Err(HealthCheck::Sound)
    }
}

fn probe(program: &Path, timeout: Duration) -> Result<(), HealthCheck> {
    let end = Instant::now() + timeout;
    let mut child = Command::new(program)
        .arg("probe")
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| HealthCheck::Unavailable)?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() && Instant::now() < end => return Ok(()),
            Ok(Some(_)) => return Err(HealthCheck::Agent),
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HealthCheck::Unavailable);
            }
        }
    }
}

impl CommitLink for DeviceLink {
    fn check_local(&mut self, running: &RunningSystem) -> Result<(), HealthCheck> {
        let marker = Path::new(COMPLETED);
        completed(marker, running.boot_id())?;
        sound(Path::new(SOUND_NODE), Path::new(SOUND_CARDS))?;
        probe(Path::new(SUPERVISE), PROBE_TIMEOUT)?;
        if RunningSystem::read().as_ref().ok() != Some(running) {
            return Err(HealthCheck::Unavailable);
        }
        completed(marker, running.boot_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn completion_requires_a_whole_private_marker_for_this_boot() {
        let home = std::env::temp_dir().join(format!("boot-mark-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let path = home.join("marker");
        let link = home.join("link");
        let id = [1; 16];
        let good = "01010101-0101-0101-0101-010101010101\n";
        let bad = Err(HealthCheck::BootCompleted);
        assert_eq!(completed(&path, &id), bad);
        for text in ["", good.trim_end(), &format!("{good}\n"), &"x".repeat(37)] {
            fs::write(&path, text).unwrap();
            assert_eq!(completed(&path, &id), bad);
        }
        fs::write(&path, good).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(completed(&path, &id), Ok(()));
        assert_eq!(completed(&path, &[2; 16]), bad);
        symlink(&path, &link).unwrap();
        assert_eq!(completed(&link, &id), bad);
        fs::remove_file(&link).unwrap();
        fs::hard_link(&path, &link).unwrap();
        assert_eq!(completed(&path, &id), bad);
        fs::remove_file(&link).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();
        assert_eq!(completed(&path, &id), bad);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_described_sound_card_must_be_registered() {
        let home = std::env::temp_dir().join(format!("boot-sound-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let (node, cards) = (home.join("sound"), home.join("cards"));
        assert_eq!(sound(&node, &cards), Ok(()));
        fs::create_dir(&node).unwrap();
        assert_eq!(sound(&node, &cards), Err(HealthCheck::Sound));
        for text in [
            "",
            "--- no soundcards ---\n",
            " 0 [other          ]: other - other\n                      mt-snd-card\n",
            " 0 [mtsndcard      ]: mt-snd-card - mt-snd-card2\n",
        ] {
            fs::write(&cards, text).unwrap();
            assert_eq!(sound(&node, &cards), Err(HealthCheck::Sound), "{text:?}");
        }
        let card =
            " 0 [mtsndcard      ]: mt-snd-card - mt-snd-card\n                      mt-snd-card\n";
        for text in [
            card.to_owned(),
            format!(" 0 [Loopback       ]: Loopback - Loopback\n{card}"),
        ] {
            fs::write(&cards, text).unwrap();
            assert_eq!(sound(&node, &cards), Ok(()));
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn an_absent_failed_or_stalled_helper_cannot_confirm() {
        let home = std::env::temp_dir().join(format!("boot-probe-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let helper = home.join("supervise");
        let run = |body: &str, timeout| {
            fs::write(&helper, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
            probe(&helper, timeout)
        };
        assert_eq!(probe(&helper, PROBE_TIMEOUT), Err(HealthCheck::Unavailable));
        assert_eq!(
            run("[ \"$#\" = 1 ] && [ \"$1\" = probe ]", PROBE_TIMEOUT),
            Ok(())
        );
        assert_eq!(run("exit 1", PROBE_TIMEOUT), Err(HealthCheck::Agent));
        let began = Instant::now();
        assert_eq!(
            run("exec sleep 10", Duration::from_millis(100)),
            Err(HealthCheck::Unavailable)
        );
        assert!(began.elapsed() < PROBE_TIMEOUT);
        fs::remove_dir_all(home).unwrap();
    }
}
