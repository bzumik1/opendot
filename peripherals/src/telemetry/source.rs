use super::{Fault, Value};
use std::{
    ffi::OsString,
    fmt::{Arguments, Write},
    fs::{self, File},
    io::{ErrorKind, Read},
    path::Path,
    str::FromStr,
};

const LIMIT: usize = 4096;
const LONGEST_ENTRY: usize = 128;

pub struct Source {
    root: OsString,
    path: OsString,
    buffer: [u8; LIMIT + 1],
}

impl Source {
    pub fn new(root: &Path) -> Self {
        let root = root.join("").into_os_string();
        Self {
            path: OsString::with_capacity(root.len() + LONGEST_ENTRY),
            root,
            buffer: [0; LIMIT + 1],
        }
    }

    pub fn raw(&mut self, entry: Arguments) -> Value<&str> {
        self.path.clear();
        self.path.push(&self.root);
        self.path.write_fmt(entry).map_err(|_| Fault::Unreadable)?;
        let entry = fs::metadata(&self.path).map_err(|e| fault(e.kind()))?;
        if !entry.is_file() {
            return Err(Fault::Unreadable);
        }
        let mut file = File::open(&self.path).map_err(|e| fault(e.kind()))?;
        let mut length = 0;
        while length < self.buffer.len() {
            match file.read(&mut self.buffer[length..]) {
                Ok(0) => break,
                Ok(count) => length += count,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(fault(e.kind())),
            }
        }
        if length > LIMIT {
            return Err(Fault::Malformed);
        }
        std::str::from_utf8(&self.buffer[..length]).map_err(|_| Fault::Malformed)
    }

    pub fn text(&mut self, entry: Arguments) -> Value<&str> {
        let text = self.raw(entry)?;
        Ok(text.strip_suffix('\n').unwrap_or(text))
    }

    pub fn number<T: FromStr>(&mut self, entry: Arguments) -> Value<T> {
        self.text(entry)?.parse().map_err(|_| Fault::Malformed)
    }
}

fn fault(kind: ErrorKind) -> Fault {
    match kind {
        ErrorKind::NotFound | ErrorKind::NotADirectory => Fault::Absent,
        _ => Fault::Unreadable,
    }
}
