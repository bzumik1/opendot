use super::*;
use crate::{scratch::Scratch, source::Source};
use std::fs;

const WORDS: [&str; 8] = ["echo", "-", " ", "\n", "\r", "\u{e9}", "\u{7f}", "kitchen"];

pub fn contents(data: &[u8]) {
    let mut source = Source::new(data);
    let bytes = match source.bool() {
        true => source.text(&WORDS).into_bytes(),
        false => source.rest().to_vec(),
    };
    let scratch = Scratch::new().unwrap();
    let path = scratch.path().join("name");
    assert_eq!(read(&path), Ok(None));
    fs::write(&path, &bytes).unwrap();
    let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let expected = std::str::from_utf8(line)
        .ok()
        .filter(|_| bytes.len() <= 64)
        .filter(|name| !name.contains(['\n', '\r']) && api::valid_name(name));
    let found = read(&path);
    assert_eq!(found.as_ref().ok().and_then(Option::as_deref), expected);
    assert_eq!(found.is_ok(), expected.is_some());
    if let Some(name) = expected {
        assert!(!name.is_empty() && !name.chars().any(char::is_control));
    }
}
