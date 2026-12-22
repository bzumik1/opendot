use super::*;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Tree(PathBuf);

impl Tree {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "opendot-skip-{}-{}",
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

    fn volume(&self, node: &str, name: &str, leb: &str) {
        let dir = self.sys().join(node);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("name"), format!("{name}\n")).unwrap();
        fs::write(dir.join("usable_eb_size"), format!("{leb}\n")).unwrap();
    }

    fn content(&self, node: &str, leb: usize, at_leb_2: &[u8]) {
        let mut bytes = vec![0xff; leb * 3];
        bytes[leb * 2..leb * 2 + at_leb_2.len()].copy_from_slice(at_leb_2);
        fs::write(self.dev().join(node), bytes).unwrap();
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn found(tree: &Tree) -> Volume {
    find(&tree.sys(), &tree.dev()).unwrap()
}

#[test]
fn the_record_is_64_bytes_of_text_and_newlines() {
    let set = record(true);
    assert_eq!(&set[..27], b"opendot-data-skip 1 probing");
    assert!(set[27..].iter().all(|&b| b == b'\n'));
    let clear = record(false);
    assert_eq!(&clear[..25], b"opendot-data-skip 1 clear");
    assert!(clear[25..].iter().all(|&b| b == b'\n'));
}

#[test]
fn only_the_exact_set_record_marks() {
    let set = record(true);
    assert!(marked(&set));
    let mut longer = set.to_vec();
    longer.extend_from_slice(&[0xff; 100]);
    assert!(marked(&longer));
    assert!(!marked(&record(false)));
    assert!(!marked(&set[..63]));
    assert!(!marked(&[]));
    assert!(!marked(&[0xff; 64]));
    assert!(!marked(&[0; 64]));
    for at in 0..RECORD {
        let mut changed = set;
        changed[at] ^= 1;
        assert!(!marked(&changed), "byte {at}");
    }
    let mut padded = [0xff; RECORD];
    padded[..27].copy_from_slice(&set[..27]);
    assert!(!marked(&padded));
    let mut spaced = [b' '; RECORD];
    spaced[..27].copy_from_slice(&set[..27]);
    assert!(!marked(&spaced));
}

#[test]
fn find_takes_the_one_volume_named_cache() {
    let tree = Tree::new();
    tree.volume("ubi0_3", "boot_a", "258048");
    tree.volume("ubi0_11", "cache", "258048");
    tree.volume("ubi0_12", "userdata", "258048");
    tree.volume("ubi1_0", "cache", "4096");
    tree.volume("ubi0_x", "cache", "4096");
    fs::write(tree.sys().join("ro_mode"), "0\n").unwrap();
    let volume = found(&tree);
    assert_eq!(volume.device, tree.dev().join("ubi0_11"));
    assert_eq!(volume.leb_bytes, 258048);
}

#[test]
fn find_refuses_no_cache_two_caches_and_a_bad_size() {
    let tree = Tree::new();
    tree.volume("ubi0_3", "cachex", "258048");
    tree.volume("ubi0_4", "xcache", "258048");
    assert_eq!(
        find(&tree.sys(), &tree.dev()).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    tree.volume("ubi0_5", "cache", "258048");
    tree.volume("ubi0_6", "cache", "258048");
    assert_eq!(
        find(&tree.sys(), &tree.dev()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    for size in ["", "0", "63", "-1", "258048x", "2147483648"] {
        let tree = Tree::new();
        tree.volume("ubi0_5", "cache", size);
        assert_eq!(
            find(&tree.sys(), &tree.dev()).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "{size:?}"
        );
    }
    assert!(find(Path::new("/nonexistent/opendot"), &tree.dev()).is_err());
}

#[test]
fn read_looks_only_at_the_start_of_leb_2() {
    let tree = Tree::new();
    tree.volume("ubi0_11", "cache", "4096");
    let volume = found(&tree);
    tree.content("ubi0_11", 4096, &record(true));
    assert!(read(&volume).unwrap());
    tree.content("ubi0_11", 4096, &record(false));
    assert!(!read(&volume).unwrap());
    tree.content("ubi0_11", 4096, &[]);
    assert!(!read(&volume).unwrap());
    tree.content("ubi0_11", 4096, &record(true)[..27]);
    assert!(!read(&volume).unwrap());
    let mut elsewhere = vec![0xff; 4096 * 3];
    elsewhere[..RECORD].copy_from_slice(&record(true));
    elsewhere[4096..4096 + RECORD].copy_from_slice(&record(true));
    elsewhere[4096 * 2 + 1..4096 * 2 + 1 + RECORD].copy_from_slice(&record(true));
    fs::write(tree.dev().join("ubi0_11"), elsewhere).unwrap();
    assert!(!read(&volume).unwrap());
    fs::write(tree.dev().join("ubi0_11"), vec![0xff; 4096 * 2 + 10]).unwrap();
    assert!(!read(&volume).unwrap());
    fs::remove_file(tree.dev().join("ubi0_11")).unwrap();
    assert!(read(&volume).is_err());
}

#[test]
fn write_refuses_a_file_that_is_not_a_ubi_volume() {
    let tree = Tree::new();
    tree.volume("ubi0_11", "cache", "4096");
    let volume = found(&tree);
    tree.content("ubi0_11", 4096, &[]);
    let before = fs::read(tree.dev().join("ubi0_11")).unwrap();
    assert!(write(&volume, true).is_err());
    assert_eq!(fs::read(tree.dev().join("ubi0_11")).unwrap(), before);
}
