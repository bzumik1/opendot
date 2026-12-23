use opendot_flasher::core::store::Store;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

fn folder(name: &str) -> PathBuf {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "opendot-r1-store-{}-{name}-{count}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn code<T>(result: Result<T, opendot_flasher::api::Stop>) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(stop) => stop.code,
    }
}

#[test]
fn a_session_folder_that_is_a_link_is_refused() {
    let root = folder("link");
    fs::create_dir(root.join("real")).unwrap();
    symlink(root.join("real"), root.join("link")).unwrap();
    assert_eq!(code(Store::open_session(&root.join("link"))), "E_SESSION");
    assert!(Store::open_session(&root.join("real")).is_ok());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_session_folder_inside_a_git_work_tree_is_refused() {
    let root = folder("git");
    fs::create_dir_all(root.join("repo/.git")).unwrap();
    assert_eq!(
        code(Store::open_session(&root.join("repo/sessions/one"))),
        "E_SESSION"
    );
    fs::create_dir_all(root.join("repo/inner")).unwrap();
    assert_eq!(
        code(Store::open_session(&root.join("repo/inner"))),
        "E_SESSION"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_session_folder_open_elsewhere_is_refused_until_it_is_closed() {
    let root = folder("lock");
    let first = Store::open_session(&root.join("s")).unwrap();
    assert_eq!(code(Store::open_session(&root.join("s"))), "E_SESSION");
    drop(first);
    assert!(Store::open_session(&root.join("s")).is_ok());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_session_folder_of_another_user_is_refused() {
    if unsafe { libc::geteuid() } == 0 {
        let root = folder("owner");
        fs::create_dir(root.join("s")).unwrap();
        std::os::unix::fs::chown(root.join("s"), Some(12345), None).unwrap();
        assert_eq!(code(Store::open_session(&root.join("s"))), "E_SESSION");
        let _ = fs::remove_dir_all(&root);
    } else {
        println!("skipped: needs root to make a folder of another user");
    }
}

#[test]
fn an_open_folder_with_loose_modes_is_made_private() {
    let root = folder("mode");
    fs::create_dir(root.join("s")).unwrap();
    fs::set_permissions(root.join("s"), fs::Permissions::from_mode(0o755)).unwrap();
    let store = Store::open_session(&root.join("s")).unwrap();
    assert_eq!(mode(&root.join("s")), 0o700);
    store.save("a/b/c.bin", b"x").unwrap();
    assert_eq!(mode(&root.join("s/a")), 0o700);
    assert_eq!(mode(&root.join("s/a/b")), 0o700);
    assert_eq!(mode(&root.join("s/a/b/c.bin")), 0o600);
    let mut writer = store.create("a/part.bin").unwrap();
    writer.write(b"half").unwrap();
    assert_eq!(mode(&root.join("s/a/part.bin.part")), 0o600);
    writer.close().unwrap();
    assert_eq!(mode(&root.join("s/a/part.bin")), 0o600);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn planted_links_inside_the_session_are_never_followed() {
    let root = folder("plant");
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret"), b"outside").unwrap();
    let store = Store::open_session(&root.join("s")).unwrap();
    store.save("dir/real.bin", b"real").unwrap();

    symlink(outside.join("secret"), root.join("s/dir/final.bin")).unwrap();
    assert_eq!(code(store.open("dir/final.bin")), "E_FILE");
    assert_eq!(code(store.load("dir/final.bin", None)), "E_FILE");

    symlink(outside.join("target"), root.join("s/dir/other.bin.part")).unwrap();
    store.save("dir/other.bin", b"fresh").unwrap();
    assert!(!outside.join("target").exists());
    assert_eq!(store.load("dir/other.bin", None).unwrap(), b"fresh");
    assert!(!root.join("s/dir/other.bin.part").exists());

    symlink(outside.join("secret"), root.join("s/dir/swap.bin")).unwrap();
    store.save("dir/swap.bin", b"swapped").unwrap();
    assert_eq!(fs::read(outside.join("secret")).unwrap(), b"outside");
    assert_eq!(store.load("dir/swap.bin", None).unwrap(), b"swapped");

    symlink(&outside, root.join("s/linked")).unwrap();
    assert!(store.save("linked/new.bin", b"x").is_err());
    assert!(store.open("linked/secret").is_err());
    assert!(!outside.join("new.bin").exists());
    assert!(store.remove("linked/secret").is_err());
    assert_eq!(fs::read(outside.join("secret")).unwrap(), b"outside");

    for bad in ["../x", "a/../x", "/abs", "a//b", ""] {
        assert!(store.save(bad, b"x").is_err(), "{bad}");
    }
    let _ = fs::remove_dir_all(&root);
}
