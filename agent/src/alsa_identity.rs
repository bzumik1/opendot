use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const LIMIT: u64 = 4_096;
const ID: &str = "Loopback";
const PLATFORM: &str = "snd_aloop.";
const DRIVER: &str = "snd_aloop";

fn text(path: &Path) -> Result<String, String> {
    let mut out = String::new();
    File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut out))
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if out.len() as u64 > LIMIT {
        return Err(format!("{} is too long", path.display()));
    }
    Ok(out)
}

fn cards(root: &Path) -> Result<Vec<(u32, String)>, String> {
    let list = text(&root.join("proc/asound/cards"))?;
    let mut found = Vec::new();
    for line in list.lines() {
        let Some((index, rest)) = line.trim_start().split_once(" [") else {
            continue;
        };
        let Ok(index) = index.parse::<u32>() else {
            continue;
        };
        let Some((id, _)) = rest.split_once(']') else {
            return Err(format!("cannot parse card {index}"));
        };
        found.push((index, id.trim().to_owned()));
    }
    Ok(found)
}

fn virtual_device(root: &Path, base: &Path, index: u32) -> Result<(), String> {
    let device = base.join(format!("card{index}/device"));
    let real = fs::canonicalize(&device)
        .map_err(|error| format!("cannot resolve {}: {error}", device.display()))?;
    let platform = root.join("sys/devices/platform");
    let named = real
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(PLATFORM));
    if real.parent() != Some(platform.as_path()) || !named {
        return Err(format!("card {index} is not a virtual loopback device"));
    }
    let driver = fs::canonicalize(device.join("driver"))
        .map_err(|error| format!("cannot resolve the driver of card {index}: {error}"))?;
    if driver.file_name().and_then(|name| name.to_str()) != Some(DRIVER) {
        return Err(format!("card {index} is not driven by {DRIVER}"));
    }
    Ok(())
}

pub fn verify(root: &Path) -> Result<(), String> {
    let root =
        fs::canonicalize(root).map_err(|error| format!("cannot resolve the root: {error}"))?;
    let listed = cards(&root)?;
    if !listed.iter().any(|(index, _)| *index == 0) {
        return Err("card 0 is missing".into());
    }
    if let Some((index, id)) = listed.iter().find(|(_, id)| id != ID) {
        return Err(format!("card {index} is {id}, not a loopback card"));
    }
    let base = root.join("sys/class/sound");
    let mut seen = Vec::new();
    for entry in
        fs::read_dir(&base).map_err(|error| format!("cannot list sound classes: {error}"))?
    {
        let name = entry.map_err(|error| error.to_string())?.file_name();
        let Some(index) = name
            .to_str()
            .and_then(|name| name.strip_prefix("card"))
            .and_then(|digits| digits.parse::<u32>().ok())
        else {
            continue;
        };
        seen.push(index);
        virtual_device(&root, &base, index)?;
        let id = text(&base.join(format!("card{index}/id")))?;
        if id.trim() != ID {
            return Err(format!("card {index} has the id {}", id.trim()));
        }
    }
    seen.sort_unstable();
    let mut counted: Vec<u32> = listed.iter().map(|(index, _)| *index).collect();
    counted.sort_unstable();
    if seen != counted || !seen.contains(&0) {
        return Err("the card lists of proc and sysfs differ".into());
    }
    let card: PathBuf = root.join("proc/asound/card0");
    if text(&card.join("id"))?.trim() != ID {
        return Err("card 0 has another id".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::symlink,
        process,
        sync::atomic::{AtomicU32, Ordering},
    };

    static NEXT: AtomicU32 = AtomicU32::new(0);

    struct Tree(PathBuf);

    impl Tree {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "opendot-alsa-{}-{}",
                process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = fs::remove_dir_all(&root);
            let tree = Tree(root);
            tree.put(
                "proc/asound/cards",
                " 0 [Loopback       ]: Loopback - Loopback\n                      Loopback 1\n",
            );
            tree.put("proc/asound/card0/id", "Loopback\n");
            tree.card(0, "platform/snd_aloop.0", "snd_aloop", "Loopback\n");
            tree
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn put(&self, name: &str, body: &str) {
            let path = self.path(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }

        fn card(&self, index: u32, device: &str, driver: &str, id: &str) {
            let real = self.path(&format!("sys/devices/{device}"));
            fs::create_dir_all(&real).unwrap();
            let drivers = self.path(&format!("sys/bus/platform/drivers/{driver}"));
            fs::create_dir_all(&drivers).unwrap();
            let _ = fs::remove_file(real.join("driver"));
            symlink(&drivers, real.join("driver")).unwrap();
            let class = self.path(&format!("sys/class/sound/card{index}"));
            fs::create_dir_all(&class).unwrap();
            let _ = fs::remove_file(class.join("device"));
            symlink(&real, class.join("device")).unwrap();
            fs::write(class.join("id"), id).unwrap();
        }

        fn check(&self) -> Result<(), String> {
            verify(&self.0)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_loopback_only_system_passes() {
        assert_eq!(Tree::new().check(), Ok(()));
    }

    #[test]
    fn a_missing_root_or_proc_is_refused() {
        assert!(verify(Path::new("/nonexistent-opendot-root")).is_err());
        let tree = Tree::new();
        fs::remove_file(tree.path("proc/asound/cards")).unwrap();
        assert!(tree.check().is_err());
    }

    #[test]
    fn an_empty_card_list_is_refused() {
        let tree = Tree::new();
        tree.put("proc/asound/cards", "--- no soundcards ---\n");
        assert_eq!(tree.check(), Err("card 0 is missing".into()));
    }

    #[test]
    fn a_physical_first_card_is_refused() {
        let tree = Tree::new();
        tree.put(
            "proc/asound/cards",
            " 0 [mtsndcard      ]: mt-snd-card - mt-snd-card\n",
        );
        assert!(tree.check().unwrap_err().contains("not a loopback card"));
    }

    #[test]
    fn a_second_physical_card_is_refused_in_proc() {
        let tree = Tree::new();
        tree.put(
            "proc/asound/cards",
            " 0 [Loopback       ]: Loopback - Loopback\n                      Loopback 1\n 1 [PCH            ]: HDA-Intel - HDA Intel PCH\n                      HDA Intel PCH at 0x1\n",
        );
        assert!(tree.check().unwrap_err().contains("card 1 is PCH"));
    }

    #[test]
    fn a_second_physical_card_is_refused_in_sysfs() {
        let tree = Tree::new();
        tree.card(
            1,
            "pci0000:00/0000:00:1f.3/sound/card1",
            "snd_hda_intel",
            "Loopback\n",
        );
        assert!(tree.check().is_err());
        let tree = Tree::new();
        tree.card(1, "platform/soc/sound", "mt_snd", "mtsndcard\n");
        assert!(tree.check().is_err());
    }

    #[test]
    fn a_loopback_name_on_a_physical_bus_is_refused() {
        let tree = Tree::new();
        tree.card(
            0,
            "pci0000:00/0000:00:03.0/snd_aloop.0",
            "snd_aloop",
            "Loopback\n",
        );
        assert!(tree.check().unwrap_err().contains("not a virtual loopback"));
    }

    #[test]
    fn a_platform_device_with_another_name_or_driver_is_refused() {
        let tree = Tree::new();
        tree.card(0, "platform/soc:sound", "snd_aloop", "Loopback\n");
        assert!(tree.check().unwrap_err().contains("not a virtual loopback"));
        let tree = Tree::new();
        tree.card(0, "platform/snd_aloop.0", "mt_snd", "Loopback\n");
        assert!(tree.check().unwrap_err().contains("not driven by"));
    }

    #[test]
    fn a_wrong_sysfs_or_proc_id_is_refused() {
        let tree = Tree::new();
        tree.card(0, "platform/snd_aloop.0", "snd_aloop", "Other\n");
        assert!(tree.check().unwrap_err().contains("has the id Other"));
        let tree = Tree::new();
        tree.put("proc/asound/card0/id", "Other\n");
        assert!(tree.check().is_err());
    }

    #[test]
    fn disagreeing_card_lists_are_refused() {
        let tree = Tree::new();
        tree.card(2, "platform/snd_aloop.1", "snd_aloop", "Loopback\n");
        assert!(tree.check().unwrap_err().contains("differ"));
    }

    #[test]
    fn a_guest_without_pcm_proc_entries_passes() {
        let tree = Tree::new();
        assert!(!tree.path("proc/asound/card0/pcm0p").exists());
        assert_eq!(tree.check(), Ok(()));
    }

    #[test]
    fn oversized_files_are_refused() {
        let tree = Tree::new();
        tree.put("proc/asound/card0/id", &"x".repeat(5_000));
        assert!(tree.check().unwrap_err().contains("too long"));
    }

    #[test]
    fn a_missing_sysfs_card_is_refused() {
        let tree = Tree::new();
        fs::remove_dir_all(tree.path("sys/class/sound/card0")).unwrap();
        assert!(tree.check().is_err());
    }
}
