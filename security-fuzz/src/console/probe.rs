use super::*;
use crate::source::Source;
use std::io::BufReader;

const PREFIX: &str = "ring";
const WORDS: [&str; 12] = [
    "ring",
    " ",
    "\n",
    "ring mute on\n",
    "ring stop\n",
    "ring ",
    "text ",
    "\r\n",
    "\t",
    "ringing\n",
    "a line of exactly this many bytes, so that long ones are easy ",
    "\0",
];

type Seen = (Vec<Vec<String>>, Vec<u8>);

fn expected(text: &[u8]) -> Seen {
    let (mut commands, mut passed) = (Vec::new(), Vec::new());
    for line in text.split_inclusive(|&byte| byte == b'\n') {
        let piece = &line[..line.len().min(64)];
        let shown = String::from_utf8_lossy(piece);
        let mut words = shown.split_whitespace();
        if words.next() != Some(PREFIX) {
            passed.extend_from_slice(line);
            continue;
        }
        if !piece.ends_with(b"\n") {
            break;
        }
        let words: Vec<String> = words.map(str::to_owned).collect();
        let stop = words.first().is_some_and(|word| word == "stop");
        commands.push(words);
        if stop {
            break;
        }
    }
    (commands, passed)
}

fn split(text: &[u8], read: impl FnOnce(&mut dyn Read) -> Vec<u8>) -> Seen {
    let mut commands: Vec<Vec<String>> = Vec::new();
    let mut input = text;
    let passed = read(&mut Split::new(&mut input, PREFIX, |words: &[&str]| {
        commands.push(words.iter().map(|word| (*word).to_owned()).collect());
        words.first() != Some(&"stop")
    }));
    (commands, passed)
}

pub fn lines(data: &[u8]) {
    let mut source = Source::new(data);
    let small = source.below(70);
    let text = match source.bool() {
        true => source.text(&WORDS).into_bytes(),
        false => source.rest().to_vec(),
    };
    let seen = split(&text, |input| {
        let mut out = Vec::new();
        let mut input = BufReader::new(input);
        while input.read_until(b'\n', &mut out).unwrap() > 0 {}
        out
    });
    assert_eq!(seen, expected(&text));
    let (_, passed) = split(&text, |input| {
        let mut out = Vec::new();
        let mut buffer = vec![0; small];
        while let Ok(count @ 1..) = input.read(&mut buffer) {
            out.extend_from_slice(&buffer[..count]);
        }
        out
    });
    assert!(passed.len() <= text.len());
}
