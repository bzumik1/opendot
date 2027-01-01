use std::fs::{self, File};
use std::io;
use std::path::Path;

use bootctl::file::FileStore;
use bootctl::mem::Fault;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Boot,
    Repair,
    Commit,
    Settle,
    Statement,
    Begin,
    ClearFit,
    WriteSystem,
    WriteFit,
    Mark,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Boot => "boot",
            Stage::Repair => "repair",
            Stage::Commit => "commit",
            Stage::Settle => "settle",
            Stage::Statement => "statement",
            Stage::Begin => "begin",
            Stage::ClearFit => "clear-fit",
            Stage::WriteSystem => "write-system",
            Stage::WriteFit => "write-fit",
            Stage::Mark => "mark",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Loss {
    Nothing,
    Request,
    Reply,
}

fn hold(path: &Path) -> io::Result<File> {
    let dir = File::open(path.parent().ok_or_else(bad)?)?;
    dir.lock()?;
    Ok(dir)
}

fn replace(path: &Path, text: &str) -> io::Result<()> {
    let staged = path.with_extension("new");
    fs::write(&staged, text)?;
    fs::rename(&staged, path)
}

pub fn arm(path: &Path, text: &str) -> io::Result<()> {
    let _held = hold(path)?;
    replace(path, text)
}

pub fn disarm(path: &Path) -> io::Result<()> {
    let _held = hold(path)?;
    fs::remove_file(path)
}

pub fn loss(path: &Path, op: &str) -> Loss {
    let Ok(_held) = hold(path) else {
        return Loss::Nothing;
    };
    let Ok(text) = fs::read_to_string(path) else {
        return Loss::Nothing;
    };
    let fields: Vec<&str> = text.split_whitespace().collect();
    let [kind, on, count] = fields[..] else {
        return Loss::Nothing;
    };
    let count: u32 = count.parse().unwrap_or(0);
    if count == 0 || (on != op && on != "any") {
        return Loss::Nothing;
    }
    if replace(path, &format!("{kind} {on} {}", count - 1)).is_err() {
        return Loss::Nothing;
    }
    match kind {
        "lose-request" => Loss::Request,
        "lose-reply" => Loss::Reply,
        _ => Loss::Nothing,
    }
}

fn fault(name: &str) -> Option<Fault> {
    Some(match name {
        "cut-before" => Fault::PowerCutBefore,
        "cut-torn" => Fault::PowerCutTorn(100),
        "cut-after" => Fault::PowerCutAfter,
        "write-fails" => Fault::WriteFails,
        "write-fails-landed" => Fault::WriteFailsLanded,
        "write-lands-corrupt" => Fault::WriteLandsCorrupt { offset: 9, xor: 1 },
        "read-fails" => Fault::ReadFails,
        "read-corrupt" => Fault::ReadCorrupt { offset: 9, xor: 1 },
        _ => return None,
    })
}

#[derive(Clone, Copy)]
struct Line<'a> {
    on: &'a str,
    times: u32,
    op: u64,
    name: &'a str,
}

impl Line<'_> {
    fn armed(&self, stage: Stage) -> bool {
        self.on == stage.name() && self.times > 0
    }
}

fn bad() -> io::Error {
    io::Error::other("record-faults: malformed")
}

fn read(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    }
}

fn parse(text: &str) -> io::Result<Vec<Line<'_>>> {
    text.lines()
        .map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            let [on, times, op, name] = fields[..] else {
                return Err(bad());
            };
            Ok(Line {
                on,
                times: times.parse().map_err(|_| bad())?,
                op: op.parse().map_err(|_| bad())?,
                name,
            })
        })
        .collect()
}

pub fn under<T>(
    home: &Path,
    stage: Stage,
    store: &mut FileStore,
    work: impl FnOnce(&mut FileStore) -> T,
) -> io::Result<T> {
    let path = home.join("record-faults");
    let text = read(&path)?;
    let mut lines = parse(&text)?;
    let start = store.ops();
    for line in lines.iter().filter(|l| l.armed(stage)) {
        store.inject(start + line.op, fault(line.name).ok_or_else(bad)?);
    }
    let result = work(store);
    store.clear_faults();
    let reached = store.ops() - start;
    let mut spent = false;
    for line in lines.iter_mut().filter(|l| l.armed(stage)) {
        if line.op < reached {
            line.times -= 1;
            spent = true;
        }
    }
    if spent {
        let left: String = lines
            .iter()
            .map(|l| format!("{} {} {} {}\n", l.on, l.times, l.op, l.name))
            .collect();
        let _held = hold(&path)?;
        if read(&path)? == text {
            replace(&path, &left)?;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::thread;

    struct Home(std::path::PathBuf);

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
}
