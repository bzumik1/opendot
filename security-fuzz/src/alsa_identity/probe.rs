use super::*;
use crate::{scratch::Scratch, source::Source};

const WORDS: [&str; 10] = [
    " 0 [Loopback       ]: Loopback - Loopback\n",
    "                      Loopback 1\n",
    " 1 [PCH            ]: HDA-Intel - card\n",
    " ",
    "[",
    "]",
    "\n",
    "4294967296",
    "--- no soundcards ---\n",
    "Loopback",
];

pub fn listing(data: &[u8]) {
    let mut source = Source::new(data);
    let bytes = match source.bool() {
        true => source.text(&WORDS).into_bytes(),
        false => source.rest().to_vec(),
    };
    let scratch = Scratch::new().unwrap();
    let folder = scratch.path().join("proc/asound");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("cards"), &bytes).unwrap();
    let found = cards(scratch.path());
    let Ok(text) = std::str::from_utf8(&bytes) else {
        assert!(found.is_err());
        return;
    };
    assert!(text.len() <= 4096 || found.is_err());
    if let Ok(found) = found {
        assert!(found.len() <= text.lines().count());
        for (index, id) in found {
            assert!(!id.contains([']', '\n']) && text.contains(&id));
            assert!(text.contains(&index.to_string()));
        }
    }
    assert!(verify(scratch.path()).is_err(), "sysfs is missing");
}
