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
