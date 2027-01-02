use bootctl::file::FileStore;
use otasim::faults::{Stage, arm, disarm, loss, under};
use std::fs;
use std::path::PathBuf;
use std::sync::Barrier;
use std::thread;

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("faults-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Home(dir)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_count_in_use_never_comes_back_after_a_new_one() {
    let home = Home::new("count");
    let path = home.0.join("fault");
    for _ in 0..300 {
        arm(&path, "lose-reply any 1000000").unwrap();
        let ready = Barrier::new(2);
        thread::scope(|s| {
            s.spawn(|| {
                ready.wait();
                for _ in 0..20 {
                    loss(&path, "check");
                }
            });
            ready.wait();
            arm(&path, "lose-reply any 0").unwrap();
        });
        assert_eq!(fs::read_to_string(&path).unwrap(), "lose-reply any 0");
    }
}

#[test]
fn a_count_in_use_never_brings_a_removed_file_back() {
    let home = Home::new("removed");
    let path = home.0.join("fault");
    for _ in 0..300 {
        arm(&path, "lose-reply any 1000000").unwrap();
        let ready = Barrier::new(2);
        thread::scope(|s| {
            s.spawn(|| {
                ready.wait();
                for _ in 0..20 {
                    loss(&path, "check");
                }
            });
            ready.wait();
            disarm(&path).unwrap();
        });
        assert!(!path.exists());
    }
}

#[test]
fn faults_changed_during_the_work_stay_as_they_are() {
    let home = Home::new("work");
    let path = home.0.join("record-faults");
    let mut store = FileStore::create(&home.0.join("record")).unwrap();
    for (new, left) in [(None, "boot 8 0 read-fails\n"), (Some(""), "")] {
        arm(&path, "boot 9 0 read-fails\n").unwrap();
        under(&home.0, Stage::Boot, &mut store, |store| {
            if let Some(new) = new {
                arm(&path, new).unwrap();
            }
            let _ = bootctl::snapshot::Snapshot::load(store);
        })
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), left);
    }
}
