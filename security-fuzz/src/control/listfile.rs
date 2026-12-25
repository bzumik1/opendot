use crate::{scratch::Scratch, source::Source};
use bootctl_ubi::control::listfile;
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Missing,
    File,
    Link,
    Dangling,
    Directory,
}

const KINDS: [Kind; 8] = [
    Kind::Missing,
    Kind::Missing,
    Kind::File,
    Kind::File,
    Kind::Link,
    Kind::Dangling,
    Kind::Directory,
    Kind::File,
];

fn lay(path: &Path, kind: Kind, bytes: &[u8], mode: u32, outside: &Path) {
    match kind {
        Kind::Missing => {}
        Kind::File => {
            fs::write(path, bytes).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
        Kind::Link => symlink(outside, path).unwrap(),
        Kind::Dangling => symlink(path.with_extension("nowhere"), path).unwrap(),
        Kind::Directory => fs::create_dir(path).unwrap(),
    }
}

fn names(directory: &Path) -> BTreeSet<String> {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let scratch = Scratch::new().unwrap();
    let directory = scratch.path();
    let path = directory.join("approved");
    let staged = directory.join("approved.new");
    let outside = directory.join("outside");
    fs::write(&outside, b"outside").unwrap();
    let held_kind = source.pick(&KINDS);
    let stale_kind = source.pick(&KINDS);
    let held = source.block().to_vec();
    let stale = source.block().to_vec();
    let held_mode = source.pick(&[0o600, 0o644, 0o400, 0o666]);
    let stale_mode = source.pick(&[0o600, 0o644, 0o400, 0o000]);
    let fresh = source.block().to_vec();
    let locked = source.byte() % 4 == 1;
    lay(&path, held_kind, &held, held_mode, &outside);
    lay(&staged, stale_kind, &stale, stale_mode, &outside);
    let before = names(directory);
    if locked && fs::metadata(directory).unwrap().uid() != 0 {
        let kept = fs::read(&staged).ok();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o555)).unwrap();
        let found = listfile::stage(&path, &fresh);
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(found.is_err(), "a list was staged where nothing may change");
        assert_eq!(fs::read(&staged).ok(), kept);
        assert_eq!(names(directory), before);
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
        return;
    }
    let found = listfile::stage(&path, &fresh);
    if stale_kind == Kind::Directory {
        assert!(found.is_err(), "a directory was taken for a stale file");
        assert_eq!(names(directory), before);
        assert!(staged.is_dir());
    } else {
        assert_eq!(found.as_deref().ok(), Some(staged.as_path()));
        let meta = fs::symlink_metadata(&staged).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.mode() & 0o7777, 0o600);
        assert_eq!(fs::read(&staged).unwrap(), fresh);
    }
    assert_eq!(fs::read(&outside).unwrap(), b"outside");
    match held_kind {
        Kind::File => {
            assert_eq!(fs::read(&path).unwrap(), held);
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, held_mode);
        }
        Kind::Directory => assert!(path.is_dir()),
        Kind::Link => assert!(fs::symlink_metadata(&path).unwrap().is_symlink()),
        _ => {}
    }
    assert!(listfile::sync_parent(&path).is_ok());
    assert!(listfile::sync_parent(Path::new("approved")).is_ok());
    assert!(listfile::sync_parent(&directory.join("none/approved")).is_err());
    let Ok(new) = found else { return };
    let published = listfile::publish(&new, &path);
    if held_kind == Kind::Directory {
        assert!(published.is_err(), "a directory was replaced");
        assert!(path.is_dir());
        assert_eq!(fs::read(&new).unwrap(), fresh);
    } else {
        published.unwrap();
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.mode() & 0o7777, 0o600);
        assert_eq!(fs::read(&path).unwrap(), fresh);
        assert!(!staged.exists());
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
    }
    let allowed = ["approved", "approved.new", "outside"].map(str::to_owned);
    assert!(names(directory).is_subset(&BTreeSet::from(allowed)));
}
