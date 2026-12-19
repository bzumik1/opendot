use std::fs;
use std::io;
use std::path::Path;

use bootctl::file::FileStore;
use bootctl::mem::Fault;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Boot,
    Repair,
    Commit,
    Statement,
    Begin,
    Mark,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Boot => "boot",
            Stage::Repair => "repair",
            Stage::Commit => "commit",
            Stage::Statement => "statement",
            Stage::Begin => "begin",
            Stage::Mark => "mark",
        }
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
        let staged = path.with_extension("new");
        fs::write(&staged, left)?;
        fs::rename(&staged, &path)?;
    }
    Ok(result)
}
