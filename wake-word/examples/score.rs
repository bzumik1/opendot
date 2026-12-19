use std::env;
use std::fs;
use std::time::Instant;

use wake_word::{Detector, SAMPLE_RATE, STEP};

fn status(key: &str) -> String {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix(key).map(|rest| rest.trim().to_string()))
        })
        .unwrap_or_default()
}

fn main() {
    let mut arguments = env::args().skip(1);
    let model = arguments.next().expect("score MODEL PCM...");
    let before = status("VmRSS:");
    let mut detector = Detector::load(&fs::read(model).unwrap()).unwrap();
    let after = status("VmRSS:");
    let mut samples = 0;
    let mut spent = 0.0;
    let mut slowest: f64 = 0.0;
    for path in arguments {
        let pcm: Vec<i16> = fs::read(&path)
            .unwrap()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        detector.reset();
        let mut found = Vec::new();
        let mut peak = 0;
        for (i, block) in pcm.chunks(STEP).enumerate() {
            let start = Instant::now();
            let detection = detector.push(block);
            let took = start.elapsed().as_secs_f64();
            spent += took;
            slowest = slowest.max(took);
            peak = peak.max(detector.peak());
            if let Some(detection) = detection {
                peak = peak.max(detection.probability);
                found.push((i * STEP * 1000 / SAMPLE_RATE).to_string());
            }
        }
        samples += pcm.len();
        println!("{path}\t{}\t{peak}\t{}", found.len(), found.join(","));
    }
    let audio = samples as f64 / SAMPLE_RATE as f64;
    eprintln!(
        "audio {audio:.1} s, compute {spent:.3} s, {:.0} times real time, slowest 10 ms step {:.3} ms, detector {} bytes, VmRSS {before} to {after}, VmHWM {}",
        audio / spent.max(1e-9),
        slowest * 1000.0,
        detector.memory(),
        status("VmHWM:"),
    );
}
