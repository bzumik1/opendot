use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use bootctl::{BootReason, Slot};

use crate::UbiError;

pub const GUARD_FILE: &str = "/sys/class/ubi/opendot_guard";

const LIMIT: u64 = 128;

fn read(path: &Path) -> io::Result<Option<String>> {
    let mut text = String::new();
    match File::open(path) {
        Ok(file) => file.take(LIMIT).read_to_string(&mut text)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(Some(text))
}

pub fn store_allows(text: &str) -> bool {
    text.split([' ', '\n']).next() == Some("cache")
}

pub fn installer_text(slot: Slot) -> String {
    format!("cache boot_{slot} system_{slot}\n")
}

pub fn installer_text_with_data(slot: Slot) -> String {
    format!("cache boot_{slot} system_{slot} userdata\n")
}

pub fn installer_allows(text: &str, slot: Slot) -> bool {
    text == installer_text(slot) || text == installer_text_with_data(slot)
}

fn refuse(path: &Path, found: &str, want: &str) -> UbiError {
    UbiError::Foreign {
        path: PathBuf::from(path),
        found: found.trim_end().to_owned(),
        want: want.to_owned(),
    }
}

fn store_at(path: &Path) -> Result<(), UbiError> {
    match read(path) {
        Ok(None) => Err(refuse(path, "no write guard", "cache")),
        Ok(Some(text)) if store_allows(&text) => Ok(()),
        Ok(Some(text)) => Err(refuse(path, &text, "cache")),
        Err(error) => Err(UbiError::Unreadable {
            path: path.to_owned(),
            error,
        }),
    }
}

fn installer_at(path: &Path, slot: Slot) -> io::Result<()> {
    match read(path)? {
        None => Err(io::Error::other(refuse(
            path,
            "no write guard",
            installer_text(slot).trim_end(),
        ))),
        Some(text) if installer_allows(&text, slot) => Ok(()),
        Some(text) => Err(io::Error::other(refuse(
            path,
            &text,
            installer_text(slot).trim_end(),
        ))),
    }
}

pub fn require_store() -> Result<(), UbiError> {
    store_at(Path::new(GUARD_FILE))
}

pub fn require_installer(slot: Slot) -> io::Result<()> {
    installer_at(Path::new(GUARD_FILE), slot)
}

pub fn install_boot(trial: bool, reason: BootReason) -> bool {
    !trial
        && matches!(
            reason,
            BootReason::Normal | BootReason::TrialFailed | BootReason::TrialLoadFailed
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn file(name: &str, text: Option<&[u8]>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("guard-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("opendot_guard");
        if let Some(text) = text {
            fs::write(&path, text).unwrap();
        }
        path
    }

    #[test]
    fn the_store_needs_the_guard_and_its_cache_word() {
        for (text, ok) in [
            ("cache\n", true),
            ("cache", true),
            ("cache boot_a system_a\n", true),
            ("cache boot_b system_b\n", true),
            ("cache boot_a system_a userdata\n", true),
            ("cache boot_b system_b userdata\n", true),
            ("none\n", false),
            ("none", false),
            ("", false),
            ("\n", false),
            ("cachex\n", false),
            ("cache2\n", false),
            (" cache\n", false),
            ("Cache\n", false),
            ("boot_a cache\n", false),
            ("cache\0\n", false),
            ("cache\tboot_a\n", false),
        ] {
            assert_eq!(store_allows(text), ok, "{text:?}");
        }
        let path = file("store", None);
        assert!(store_at(&path).is_err());
        fs::write(&path, "none\n").unwrap();
        assert!(store_at(&path).is_err());
        fs::write(&path, "cache\n").unwrap();
        assert!(store_at(&path).is_ok());
        fs::write(&path, b"\xff\n").unwrap();
        assert!(store_at(&path).is_err());
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(store_at(&path).is_err());
    }

    #[test]
    fn the_installer_needs_exactly_the_target_slot_pair_with_or_without_userdata() {
        for slot in Slot::ALL {
            let other = slot.other();
            let good = format!("cache boot_{slot} system_{slot}\n");
            let good_with_data = format!("cache boot_{slot} system_{slot} userdata\n");
            assert!(installer_allows(&good, slot));
            assert!(installer_allows(&good_with_data, slot));
            assert_eq!(installer_text(slot), good);
            assert_eq!(installer_text_with_data(slot), good_with_data);
            for bad in [
                format!("cache boot_{other} system_{other}\n"),
                format!("cache boot_{slot} system_{other}\n"),
                format!("cache boot_{other} system_{slot}\n"),
                format!("cache boot_{slot} system_{slot}"),
                format!("cache boot_{slot} system_{slot}\n\n"),
                format!("cache boot_{slot} system_{slot} \n"),
                format!("cache  boot_{slot} system_{slot}\n"),
                format!("cache system_{slot} boot_{slot}\n"),
                format!("cache boot_{slot}\n"),
                format!("cache boot_{slot} system_{slot} tee1\n"),
                format!("boot_{slot} system_{slot}\n"),
                format!("cache boot_{other} system_{other} userdata\n"),
                format!("cache boot_{slot} system_{other} userdata\n"),
                format!("cache boot_{other} system_{slot} userdata\n"),
                format!("cache boot_{slot} system_{slot} userdata"),
                format!("cache boot_{slot} system_{slot} userdata\n\n"),
                format!("cache boot_{slot} system_{slot} userdata \n"),
                format!("cache boot_{slot} system_{slot}  userdata\n"),
                format!("cache boot_{slot} system_{slot}\tuserdata\n"),
                format!("cache boot_{slot} system_{slot} userdata userdata\n"),
                format!("cache boot_{slot} system_{slot} userdata tee1\n"),
                format!("cache boot_{slot} system_{slot} tee1 userdata\n"),
                format!("cache boot_{slot} system_{slot} Userdata\n"),
                format!("cache boot_{slot} system_{slot} userdata2\n"),
                format!("cache boot_{slot} system_{slot} user\n"),
                format!("cache boot_{slot} system_{slot} cache\n"),
                format!("cache boot_{slot} system_{slot} uboot_{other}\n"),
                format!("cache boot_{slot} userdata system_{slot}\n"),
                format!("cache userdata boot_{slot} system_{slot}\n"),
                format!("userdata cache boot_{slot} system_{slot}\n"),
                format!("cache boot_{slot} userdata\n"),
                format!("cache boot_{slot} system_{slot} userdata\0\n"),
                "cache userdata\n".into(),
                "userdata\n".into(),
                "cache\n".into(),
                "none\n".into(),
                String::new(),
            ] {
                assert!(!installer_allows(&bad, slot), "{bad:?}");
            }
            let path = file(&format!("installer-{slot}"), None);
            assert!(installer_at(&path, slot).is_err());
            for text in [&good, &good_with_data] {
                fs::write(&path, text).unwrap();
                assert!(installer_at(&path, slot).is_ok());
                assert!(installer_at(&path, other).is_err());
            }
            for text in ["cache\n", "cache userdata\n"] {
                fs::write(&path, text).unwrap();
                assert!(installer_at(&path, slot).is_err());
            }
            fs::write(&path, format!("cache boot_{slot} system_{slot} tee1\n")).unwrap();
            let refusal = installer_at(&path, slot).unwrap_err().to_string();
            assert!(refusal.contains(good.trim_end()), "{refusal}");
        }
    }

    #[test]
    fn installs_only_start_in_a_settled_boot() {
        for reason in [
            BootReason::Normal,
            BootReason::Trial,
            BootReason::Key,
            BootReason::TrialFailed,
            BootReason::TrialLoadFailed,
            BootReason::Fallback,
            BootReason::FallbackLoadFailed,
            BootReason::Manual,
            BootReason::BothFailing,
            BootReason::NoRecord,
        ] {
            let allowed = matches!(
                reason,
                BootReason::Normal | BootReason::TrialFailed | BootReason::TrialLoadFailed
            );
            assert_eq!(install_boot(false, reason), allowed, "{reason:?}");
            assert!(!install_boot(true, reason), "{reason:?}");
        }
    }
}
