use security_fuzz::{
    TARGETS, Target,
    corpus::{FOUND, Seed, folder, read, write},
};
use std::{fs, io, path::Path, process::ExitCode};

const LONGEST_FOUND: usize = 1024;

fn unpack(target: &Target, into: &Path) -> io::Result<()> {
    fs::create_dir_all(into)?;
    for (at, seed) in read(target.name)?.into_iter().enumerate() {
        fs::write(into.join(format!("{at:04}-{}", seed.name)), seed.data)?;
    }
    Ok(())
}

fn pack(target: &Target, from: &Path) -> io::Result<()> {
    let mut seeds = read(target.name)?;
    seeds.retain(|seed| seed.name != FOUND);
    let mut found = Vec::new();
    for entry in fs::read_dir(from)? {
        let data = fs::read(entry?.path())?;
        if data.len() <= LONGEST_FOUND.min(target.longest) {
            found.push(data);
        }
    }
    found.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    found.dedup();
    for data in found {
        if seeds.iter().all(|seed| seed.data != data) {
            let name = FOUND.to_owned();
            seeds.push(Seed { name, data });
        }
    }
    fs::create_dir_all(folder())?;
    write(target.name, &seeds)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let find = |name: &str| TARGETS.iter().find(|target| target.name == name);
    let done = match args[..] {
        ["list"] => {
            for target in TARGETS {
                println!("{} {}", target.name, target.longest);
            }
            Ok(())
        }
        [verb @ ("unpack" | "pack" | "run"), name, path] => match (find(name), verb) {
            (None, _) => Err(io::Error::other(format!("no target {name}"))),
            (Some(target), "unpack") => unpack(target, Path::new(path)),
            (Some(target), "pack") => pack(target, Path::new(path)),
            (Some(target), _) => fs::read(path).map(|data| target.check(&data)),
        },
        _ => Err(io::Error::other(
            "usage: corpus list | unpack TARGET DIR | pack TARGET DIR | run TARGET FILE",
        )),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("corpus: {error}");
            ExitCode::FAILURE
        }
    }
}
