use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const FOUND: &str = "found";

pub struct Seed {
    pub name: String,
    pub data: Vec<u8>,
}

pub fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus")
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Option<Vec<u8>> = text
        .chars()
        .map(|digit| digit.to_digit(16).map(|digit| digit as u8))
        .collect();
    let (pairs, []) = digits.as_ref()?.as_chunks::<2>() else {
        return None;
    };
    Some(pairs.iter().map(|[high, low]| high << 4 | low).collect())
}

pub fn read(target: &str) -> io::Result<Vec<Seed>> {
    let path = folder().join(format!("{target}.txt"));
    let text = match fs::read_to_string(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        text => text?,
    };
    text.lines()
        .map(|line| {
            let seed = line.split_once(' ').and_then(|(name, data)| {
                Some(Seed {
                    name: name.to_owned(),
                    data: unhex(data)?,
                })
            });
            let path = path.display();
            seed.ok_or_else(|| io::Error::other(format!("{path}: no name and hex: {line}")))
        })
        .collect()
}

pub fn write(target: &str, seeds: &[Seed]) -> io::Result<()> {
    let text: String = seeds
        .iter()
        .map(|seed| format!("{} {}\n", seed.name, hex(&seed.data)))
        .collect();
    fs::write(folder().join(format!("{target}.txt")), text)
}
