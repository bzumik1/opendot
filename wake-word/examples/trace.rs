use std::env;
use std::fs;

use wake_word::{Frontend, Model, quantize};

fn main() {
    let mut arguments = env::args().skip(1);
    let model = arguments.next().expect("trace MODEL PCM");
    let pcm = arguments.next().expect("trace MODEL PCM");
    let mut model = Model::parse(&fs::read(model).unwrap()).unwrap();
    let pcm: Vec<i16> = fs::read(pcm)
        .unwrap()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect();
    let mut frontend = Frontend::new();
    let mut left = &pcm[..];
    let mut filled = 0;
    while !left.is_empty() {
        let Some(features) = frontend.push(&mut left) else {
            continue;
        };
        let text: Vec<String> = features.iter().map(u16::to_string).collect();
        println!("f {}", text.join(" "));
        let input = model.input();
        input[filled..filled + features.len()].copy_from_slice(&quantize(&features));
        filled += features.len();
        if filled == input.len() {
            filled = 0;
            println!("p {}", model.run());
        }
    }
}
