use opendot_flasher::core::bytes::nonce;
use opendot_flasher::core::simple::outside::Disks;
use opendot_flasher::hardware::disks::{SystemDisks, Volume};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

fn volume(path: &Path) -> Option<Volume> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some(Volume {
        disk: Some(match name.as_str() {
            "Same as session" | "session" => "disk8",
            "System twin" | "system" => "disk1",
            other => other,
        })
        .filter(|disk| *disk != "Nameless")
        .map(str::to_owned),
        mounted: name != "Folder",
        writable: name != "Read only",
        free: 1000 + name.len() as u64,
    })
}

fn tree() -> PathBuf {
    let root = std::env::temp_dir().join(format!("disks-{}", nonce()));
    for name in ["session", "system", "media", "run"] {
        fs::create_dir_all(root.join(name)).unwrap();
    }
    for name in [
        "Stick",
        "Folder",
        "Read only",
        "Nameless",
        "Same as session",
        "System twin",
    ] {
        fs::create_dir_all(root.join("media").join(name)).unwrap();
    }
    fs::create_dir_all(root.join("run/Card")).unwrap();
    fs::write(root.join("media/file"), "x").unwrap();
    symlink(root.join("run/Card"), root.join("media/Link")).unwrap();
    root
}

fn disks(root: &Path) -> SystemDisks {
    SystemDisks::with(
        vec![root.join("media"), root.join("run"), root.join("absent")],
        root.join("system"),
        Box::new(volume),
    )
}

#[test]
fn only_other_mounted_writable_volumes_are_offered() {
    let root = tree();
    let session = root.join("session");
    let first = disks(&root);
    let found = first.list(&session);
    let names: Vec<&str> = found.iter().map(|disk| disk.name.as_str()).collect();
    assert_eq!(names, ["Stick", "Card"]);
    assert_eq!(found[0].free, 1005);
    assert_eq!(found[0].path, root.join("media/Stick"));
    for disk in &found {
        assert_eq!(disk.id.len(), 16);
        assert!(!disk.id.contains('/'));
    }
    assert_eq!(first.list(&session)[0].id, found[0].id);
    assert_ne!(disks(&root).list(&session)[0].id, found[0].id);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_computer_itself_offers_no_disk_that_holds_the_session() {
    let session = std::env::temp_dir();
    for disk in SystemDisks::default().list(&session) {
        assert!(!session.starts_with(&disk.path), "{}", disk.name);
        assert_ne!(disk.path, Path::new("/"));
    }
}
