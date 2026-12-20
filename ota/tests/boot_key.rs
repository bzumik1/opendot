use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, id};
use std::sync::Barrier;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;

use bootctl::confirm::SigningKey;
use bootctl::identity::{hex, unhex};

const PROGRAM: &str = env!("CARGO_BIN_EXE_opendot-ota-controller");

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        loop {
            let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "boot-key-{}-{}",
                id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Scratch(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test directory: {e}"),
            }
        }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn init(dir: &Path) -> Output {
    Command::new(PROGRAM)
        .arg("init-boot-key")
        .arg(dir)
        .output()
        .unwrap()
}

fn names(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[track_caller]
fn assert_names(dir: &Path, expected: &[&str]) {
    let expected: BTreeSet<String> = expected.iter().map(|name| (*name).to_owned()).collect();
    assert_eq!(names(dir), expected);
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[track_caller]
fn assert_created(output: &Output, dir: &Path) -> [u8; 32] {
    assert!(output.status.success(), "{}", output.status);
    assert!(output.stderr.is_empty(), "stderr is not empty");
    assert!(fs::symlink_metadata(dir).unwrap().is_dir());
    assert_eq!(mode(dir), 0o700);
    assert_names(dir, &["boot.pub", "boot.seed"]);
    for name in ["boot.pub", "boot.seed"] {
        let path = dir.join(name);
        assert!(fs::symlink_metadata(&path).unwrap().is_file(), "{name}");
        assert_eq!(mode(&path), 0o600, "{name}");
    }

    let raw = fs::read(dir.join("boot.seed")).unwrap();
    assert_eq!(raw.len(), 32);
    let seed: [u8; 32] = raw.try_into().unwrap();
    assert!(seed != [0; 32], "the seed is all zeros");

    let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    let line = fs::read_to_string(dir.join("boot.pub")).unwrap();
    assert_eq!(line, format!("{}\n", hex(&public)));
    assert_eq!(unhex::<32>(line.trim_end_matches('\n')), Some(public));
    assert!(
        output.stdout == line.as_bytes(),
        "stdout is not the public key line"
    );
    seed
}

#[track_caller]
fn assert_refused(output: &Output) {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty(), "a refusal wrote to stdout");
    assert!(!output.stderr.is_empty(), "a refusal gave no reason");
}

#[track_caller]
fn assert_usage(output: &Output) {
    assert_refused(output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("usage:") && stderr.contains("init-boot-key NEW_DIR"),
        "{stderr}"
    );
}

#[test]
fn creates_a_private_directory_with_a_matching_key_pair() {
    let scratch = Scratch::new();
    let dir = scratch.join("key");
    assert_created(&init(&dir), &dir);
    assert_names(&scratch.0, &["key"]);
}

#[test]
fn accepts_a_path_relative_to_the_working_directory() {
    let scratch = Scratch::new();
    let output = Command::new(PROGRAM)
        .args(["init-boot-key", "key"])
        .current_dir(&scratch.0)
        .output()
        .unwrap();
    assert_created(&output, &scratch.join("key"));
    assert_names(&scratch.0, &["key"]);
}

#[test]
fn modes_do_not_depend_on_an_ordinary_umask() {
    let scratch = Scratch::new();
    for umask in ["000", "022", "077"] {
        let dir = scratch.join(umask);
        let output = Command::new("sh")
            .args(["-c", "umask \"$1\"; exec \"$2\" init-boot-key \"$3\"", "sh"])
            .args([umask, PROGRAM])
            .arg(&dir)
            .output()
            .unwrap();
        assert_created(&output, &dir);
    }
}

#[test]
fn every_run_makes_a_different_key() {
    let scratch = Scratch::new();
    let seeds: BTreeSet<[u8; 32]> = (0..8)
        .map(|n| {
            let dir = scratch.join(&n.to_string());
            assert_created(&init(&dir), &dir)
        })
        .collect();
    assert_eq!(seeds.len(), 8);
}

#[test]
fn the_seed_is_never_printed() {
    let scratch = Scratch::new();
    let dir = scratch.join("key");
    let first = init(&dir);
    let seed = assert_created(&first, &dir);
    let second = init(&dir);
    assert_refused(&second);
    let lower = hex(&seed);
    let upper = lower.to_uppercase();
    let debug = format!("{seed:?}");
    for stream in [&first.stdout, &first.stderr, &second.stdout, &second.stderr] {
        for form in [
            &seed[..],
            lower.as_bytes(),
            upper.as_bytes(),
            debug.as_bytes(),
        ] {
            assert!(!holds(stream, form), "the seed was printed");
        }
    }
}

#[test]
fn a_second_run_leaves_the_first_key_alone() {
    let scratch = Scratch::new();
    let dir = scratch.join("key");
    let first = init(&dir);
    let seed = assert_created(&first, &dir);
    assert_refused(&init(&dir));
    assert!(
        assert_created(&first, &dir) == seed,
        "the seed was replaced"
    );
    assert_names(&scratch.0, &["key"]);
}

#[test]
fn an_existing_directory_is_refused_unchanged() {
    let scratch = Scratch::new();
    let empty = scratch.join("empty");
    let full = scratch.join("full");
    for dir in [&empty, &full] {
        fs::create_dir(dir).unwrap();
        fs::set_permissions(dir, Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(full.join("note"), "kept").unwrap();

    assert_refused(&init(&empty));
    assert_refused(&init(&full));
    let here = Command::new(PROGRAM)
        .args(["init-boot-key", "."])
        .current_dir(&empty)
        .output()
        .unwrap();
    assert_refused(&here);

    assert_names(&empty, &[]);
    assert_names(&full, &["note"]);
    assert_eq!(fs::read(full.join("note")).unwrap(), b"kept");
    assert_eq!(mode(&empty), 0o755);
    assert_eq!(mode(&full), 0o755);
    assert_names(&scratch.0, &["empty", "full"]);
}

#[test]
fn an_existing_file_is_refused_unchanged() {
    let scratch = Scratch::new();
    let file = scratch.join("key");
    fs::write(&file, "kept").unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
    assert_refused(&init(&file));
    assert_eq!(fs::read(&file).unwrap(), b"kept");
    assert_eq!(mode(&file), 0o644);
    assert_names(&scratch.0, &["key"]);
}

#[test]
fn symlinks_are_refused_and_not_followed() {
    let scratch = Scratch::new();
    fs::create_dir(scratch.join("dir")).unwrap();
    fs::write(scratch.join("file"), "kept").unwrap();
    let links = [
        ("to-dir", "dir"),
        ("to-file", "file"),
        ("dangling", "absent"),
        ("loop", "loop"),
    ];
    for (link, target) in links {
        symlink(target, scratch.join(link)).unwrap();
    }
    for (link, target) in links {
        assert_refused(&init(&scratch.join(link)));
        assert_refused(&init(&scratch.join(&format!("{link}/"))));
        assert_eq!(
            fs::read_link(scratch.join(link)).unwrap(),
            Path::new(target)
        );
    }
    assert_names(&scratch.join("dir"), &[]);
    assert_eq!(fs::read(scratch.join("file")).unwrap(), b"kept");
    assert_names(
        &scratch.0,
        &["dangling", "dir", "file", "loop", "to-dir", "to-file"],
    );
}

#[test]
fn a_missing_parent_is_not_created() {
    let scratch = Scratch::new();
    assert_refused(&init(&scratch.join("absent/key")));
    assert_names(&scratch.0, &[]);
}

#[test]
fn a_parent_that_is_a_file_is_refused() {
    let scratch = Scratch::new();
    fs::write(scratch.join("file"), "kept").unwrap();
    assert_refused(&init(&scratch.join("file/key")));
    assert_eq!(fs::read(scratch.join("file")).unwrap(), b"kept");
    assert_names(&scratch.0, &["file"]);
}

#[test]
fn concurrent_runs_have_one_winner() {
    const RUNS: usize = 12;
    for _ in 0..8 {
        let scratch = Scratch::new();
        let dir = scratch.join("key");
        let start = Barrier::new(RUNS);
        let outputs: Vec<Output> = thread::scope(|scope| {
            let runs: Vec<_> = (0..RUNS)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        init(&dir)
                    })
                })
                .collect();
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        let (won, lost): (Vec<_>, Vec<_>) =
            outputs.iter().partition(|output| output.status.success());
        assert_eq!(won.len(), 1);
        assert_created(won[0], &dir);
        for output in lost {
            assert_refused(output);
        }
        assert_names(&scratch.0, &["key"]);
    }
}

#[test]
fn wrong_arguments_print_usage_and_create_nothing() {
    let scratch = Scratch::new();
    for args in [
        &["init-boot-key"][..],
        &["init-boot-key", "key", "extra"],
        &["init-boot-key", "key", ""],
        &["init-boot-keys", "key"],
    ] {
        let output = Command::new(PROGRAM)
            .args(args)
            .current_dir(&scratch.0)
            .output()
            .unwrap();
        assert_usage(&output);
        assert_names(&scratch.0, &[]);
    }
}

#[test]
fn an_empty_path_is_refused() {
    let scratch = Scratch::new();
    let output = Command::new(PROGRAM)
        .args(["init-boot-key", ""])
        .current_dir(&scratch.0)
        .output()
        .unwrap();
    assert_refused(&output);
    assert_names(&scratch.0, &[]);
}
