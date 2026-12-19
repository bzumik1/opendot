use crate::{Error, Result};
use std::{
    fs, io,
    io::Read,
    path::{Path, PathBuf},
    str::FromStr,
};

const LIMIT: u64 = 4096;

pub trait Files {
    fn read(&self, path: &str) -> io::Result<String>;
    fn list(&self, path: &str) -> io::Result<Vec<String>>;
    fn resolve(&self, path: &str) -> io::Result<PathBuf>;
}

pub struct Tree {
    root: PathBuf,
}

impl Tree {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Tree { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Files for Tree {
    fn read(&self, path: &str) -> io::Result<String> {
        let mut text = String::new();
        fs::File::open(self.root.join(path))?
            .take(LIMIT + 1)
            .read_to_string(&mut text)?;
        if text.len() as u64 > LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "longer than a sysfs attribute",
            ));
        }
        Ok(text)
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(self.root.join(path))? {
            if let Ok(name) = entry?.file_name().into_string() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        self.root.join(path).canonicalize()
    }
}

pub fn text(files: &dyn Files, path: &str) -> Result<String> {
    files
        .read(path)
        .map(|t| t.trim_end_matches('\n').to_string())
        .map_err(|e| Error::Io(path.into(), e))
}

pub fn number<T: FromStr>(files: &dyn Files, path: &str) -> Result<T> {
    let text = text(files, path)?;
    text.parse()
        .map_err(|_| Error::invalid(path, format!("unexpected value {text:?}")))
}

pub fn entries(files: &dyn Files, class: &str, what: &'static str) -> Result<Vec<String>> {
    match files.list(class) {
        Ok(names) => Ok(names),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Error::Absent(what)),
        Err(e) => Err(Error::Io(class.into(), e)),
    }
}

pub fn find_by(
    files: &dyn Files,
    class: &str,
    prefix: &str,
    attribute: &str,
    wanted: &str,
    what: &'static str,
) -> Result<String> {
    let mut found = Vec::new();
    for entry in entries(files, class, what)? {
        if !entry.starts_with(prefix) {
            continue;
        }
        let path = format!("{class}/{entry}");
        match text(files, &format!("{path}/{attribute}")) {
            Ok(value) if value == wanted => found.push(path),
            Ok(_) => {}
            Err(Error::Io(_, e)) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    match found.len() {
        0 => Err(Error::Absent(what)),
        1 => Ok(found.remove(0)),
        _ => Err(Error::Ambiguous(what, found)),
    }
}
