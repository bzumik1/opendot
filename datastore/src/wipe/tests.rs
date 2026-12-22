use super::*;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Tree(PathBuf);

impl Tree {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "opendot-wipe-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(path.join("sys")).unwrap();
        fs::create_dir_all(path.join("dev")).unwrap();
        Self(path)
    }

    fn sys(&self) -> PathBuf {
        self.0.join("sys")
    }

    fn dev(&self) -> PathBuf {
        self.0.join("dev")
    }

    fn volume(&self, node: &str, name: &str, kind: &str, lebs: &str) {
        let dir = self.sys().join(node);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("name"), format!("{name}\n")).unwrap();
        fs::write(dir.join("type"), format!("{kind}\n")).unwrap();
        fs::write(dir.join("reserved_ebs"), format!("{lebs}\n")).unwrap();
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn find_takes_the_one_dynamic_volume_named_userdata() {
    let tree = Tree::new();
    tree.volume("ubi0_3", "cache", "dynamic", "8");
    tree.volume("ubi0_11", "userdata", "dynamic", "2977");
    tree.volume("ubi0_12", "userdata2", "dynamic", "5");
    tree.volume("ubi1_11", "userdata", "dynamic", "5");
    tree.volume("ubi0_x", "userdata", "dynamic", "5");
    let target = find(&tree.sys(), &tree.dev()).unwrap();
    assert_eq!(target.device, tree.dev().join("ubi0_11"));
    assert_eq!(target.lebs, 2977);
}

#[test]
fn find_refuses_no_volume_two_volumes_a_static_one_and_a_bad_size() {
    let tree = Tree::new();
    tree.volume("ubi0_3", "cache", "dynamic", "8");
    assert_eq!(
        find(&tree.sys(), &tree.dev()).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    tree.volume("ubi0_11", "userdata", "static", "8");
    assert_eq!(
        find(&tree.sys(), &tree.dev()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    for lebs in ["", "0", "-1", "x", "1 ", "2147483648", "1.5"] {
        tree.volume("ubi0_11", "userdata", "dynamic", lebs);
        assert_eq!(
            find(&tree.sys(), &tree.dev()).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "{lebs:?}"
        );
    }
    tree.volume("ubi0_11", "userdata", "dynamic", "8");
    assert!(find(&tree.sys(), &tree.dev()).is_ok());
    fs::remove_file(tree.sys().join("ubi0_11/type")).unwrap();
    assert!(find(&tree.sys(), &tree.dev()).is_err());
    tree.volume("ubi0_11", "userdata", "dynamic", "8");
    tree.volume("ubi0_12", "userdata", "dynamic", "8");
    assert_eq!(
        find(&tree.sys(), &tree.dev()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn every_block_is_erased_in_order_from_the_superblock_on() {
    let mut seen = Vec::new();
    assert_eq!(
        each(5, |leb| {
            seen.push(leb);
            Ok(())
        })
        .unwrap(),
        5
    );
    assert_eq!(seen, [0, 1, 2, 3, 4]);
}

#[test]
fn the_first_failure_stops_the_wipe() {
    let mut seen = Vec::new();
    let error = each(5, |leb| {
        seen.push(leb);
        if leb == 2 {
            Err(io::Error::from_raw_os_error(libc::EPERM))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EPERM));
    assert_eq!(seen, [0, 1, 2]);
}

#[test]
fn wipe_refuses_a_file_that_is_not_a_ubi_volume() {
    let tree = Tree::new();
    tree.volume("ubi0_11", "userdata", "dynamic", "4");
    fs::write(tree.dev().join("ubi0_11"), [7u8; 64]).unwrap();
    let target = find(&tree.sys(), &tree.dev()).unwrap();
    assert!(wipe(&target).is_err());
    assert_eq!(fs::read(tree.dev().join("ubi0_11")).unwrap(), [7u8; 64]);
    assert!(
        wipe(&Target {
            device: tree.dev().join("none"),
            lebs: 4
        })
        .is_err()
    );
}
