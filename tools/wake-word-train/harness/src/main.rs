// SPDX-License-Identifier: MIT OR Apache-2.0
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::time::Instant;
use std::{env, fs};

use wake_word::{CHANNELS, Detector, Frontend, Known, MAX_MODEL, SAMPLE_RATE, STEP, Stream};

const MAX_CLIP: usize = 4 * 3600 * SAMPLE_RATE;
const USAGE: &str = "opendot-wake-harness features | load | detect MODEL SHA256 CUTOFF";

fn size(input: &mut impl Read) -> Result<Option<usize>, String> {
    let mut size = [0; 4];
    let mut filled = 0;
    while filled < size.len() {
        match input.read(&mut size[filled..]).map_err(text)? {
            0 if filled == 0 => return Ok(None),
            0 => return Err("a length is cut off".into()),
            count => filled += count,
        }
    }
    Ok(Some(u32::from_le_bytes(size) as usize))
}

fn clip(input: &mut impl Read) -> Result<Option<Vec<i16>>, String> {
    let Some(size) = size(input)? else {
        return Ok(None);
    };
    if size > MAX_CLIP {
        return Err(format!("a clip of {size} samples is too long"));
    }
    let mut data = vec![0; size * 2];
    input
        .read_exact(&mut data)
        .map_err(|_| "a clip is cut off")?;
    Ok(Some(
        data.as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect(),
    ))
}

fn text(error: io::Error) -> String {
    error.to_string()
}

fn features(input: &mut impl Read, output: &mut impl Write) -> Result<(), String> {
    let mut frontend = Frontend::new();
    while let Some(samples) = clip(input)? {
        frontend.reset();
        let mut left = &samples[..];
        let mut rows: Vec<u8> = Vec::with_capacity(samples.len() / STEP * CHANNELS * 2);
        let mut count: u32 = 0;
        while !left.is_empty() {
            if let Some(row) = frontend.push(&mut left) {
                rows.extend(row.iter().flat_map(|value| value.to_le_bytes()));
                count += 1;
            }
        }
        output.write_all(&count.to_le_bytes()).map_err(text)?;
        output.write_all(&rows).map_err(text)?;
    }
    output.flush().map_err(text)
}

fn load(input: &mut impl Read, output: &mut impl Write) -> Result<(), String> {
    while let Some(size) = size(input)? {
        if size > 2 * MAX_MODEL {
            return Err(format!("a model of {size} bytes is too long"));
        }
        let mut data = vec![0; size];
        input
            .read_exact(&mut data)
            .map_err(|_| "a model is cut off")?;
        let answer = match Stream::parse(&data) {
            _ if size > MAX_MODEL => "the wake word model is too large".into(),
            Ok(_) => "loaded".into(),
            Err(reason) => reason,
        };
        writeln!(output, "{answer}").map_err(text)?;
    }
    output.flush().map_err(text)
}

fn detect(
    data: &[u8],
    known: &'static Known,
    input: &mut impl Read,
    output: &mut impl Write,
) -> Result<(), String> {
    let mut detector = Detector::evaluate(data, known)?;
    let mut total = 0;
    let mut spent = 0.0;
    let mut slowest: f64 = 0.0;
    while let Some(samples) = clip(input)? {
        detector.reset();
        let mut peak = 0;
        let mut found = Vec::new();
        for (step, block) in samples.chunks(STEP).enumerate() {
            let start = Instant::now();
            let detection = detector.push(block);
            let took = start.elapsed().as_secs_f64();
            spent += took;
            slowest = slowest.max(took);
            peak = peak.max(detector.peak());
            if let Some(detection) = detection {
                peak = peak.max(detection.probability);
                found.push(format!(
                    "[{},{}]",
                    step * STEP + block.len(),
                    detection.probability
                ));
            }
        }
        total += samples.len();
        writeln!(
            output,
            "{{\"samples\":{},\"peak\":{peak},\"detections\":[{}]}}",
            samples.len(),
            found.join(",")
        )
        .map_err(text)?;
    }
    let audio = total as f64 / SAMPLE_RATE as f64;
    writeln!(
        output,
        "{{\"memory\":{},\"audio_s\":{audio:.3},\"compute_s\":{spent:.6},\"slowest_step_ms\":{:.6}}}",
        detector.memory(),
        slowest * 1000.0
    )
    .map_err(text)?;
    output.flush().map_err(text)
}

fn run(arguments: &[String]) -> Result<(), String> {
    let mut input = io::stdin().lock();
    let mut output = io::BufWriter::new(io::stdout().lock());
    match arguments {
        [command] if command == "features" => features(&mut input, &mut output),
        [command] if command == "load" => load(&mut input, &mut output),
        [command, model, sha256, cutoff] if command == "detect" => {
            let cutoff = cutoff
                .parse()
                .map_err(|_| "the cutoff is not a number from 0 to 255")?;
            let known = Box::leak(Box::new(Known {
                name: "candidate",
                phrase: "candidate",
                sha256: Box::leak(sha256.clone().into_boxed_str()),
                cutoff,
            }));
            detect(
                &fs::read(model).map_err(text)?,
                known,
                &mut input,
                &mut output,
            )
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    match run(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("opendot-wake-harness: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(clips: &[&[i16]]) -> Vec<u8> {
        let mut data = Vec::new();
        for clip in clips {
            data.extend((clip.len() as u32).to_le_bytes());
            data.extend(clip.iter().flat_map(|sample| sample.to_le_bytes()));
        }
        data
    }

    fn tone(length: usize) -> Vec<i16> {
        (0..length)
            .map(|i| ((i as f64 * 0.4).sin() * 8000.0) as i16)
            .collect()
    }

    #[test]
    fn every_clip_starts_from_a_cold_front_end() {
        let clip = tone(SAMPLE_RATE);
        let mut twice = Vec::new();
        features(&mut &framed(&[&clip, &clip])[..], &mut twice).unwrap();
        let (first, second) = twice.split_at(twice.len() / 2);
        assert_eq!(first, second);
        let count = u32::from_le_bytes(first[..4].try_into().unwrap());
        assert_eq!(count, 98);
        assert_eq!(first.len(), 4 + 98 * CHANNELS * 2);
    }

    #[test]
    fn short_and_empty_clips_give_no_rows() {
        let mut output = Vec::new();
        features(&mut &framed(&[&[], &[1; 479]])[..], &mut output).unwrap();
        assert_eq!(output, [0; 8]);
    }

    #[test]
    fn a_damaged_stream_is_refused() {
        let good = framed(&[&tone(100)]);
        for cut in [1, 3, 5, good.len() - 1] {
            assert!(features(&mut &good[..cut], &mut Vec::new()).is_err());
        }
        let long = ((MAX_CLIP + 1) as u32).to_le_bytes();
        assert!(
            features(&mut &long[..], &mut Vec::new())
                .unwrap_err()
                .contains("too long")
        );
    }

    #[test]
    fn each_model_gets_an_answer() {
        let mut data = Vec::new();
        for model in [&b"no model"[..], &vec![0; MAX_MODEL + 1]] {
            data.extend((model.len() as u32).to_le_bytes());
            data.extend(model);
        }
        let mut output = Vec::new();
        load(&mut &data[..], &mut output).unwrap();
        let answers = String::from_utf8(output).unwrap();
        let answers: Vec<_> = answers.lines().collect();
        assert_eq!(
            answers,
            [
                "not a TensorFlow Lite model",
                "the wake word model is too large"
            ]
        );
        for cut in [2, 6] {
            assert!(load(&mut &data[..cut], &mut Vec::new()).is_err());
        }
        let long = ((2 * MAX_MODEL + 1) as u32).to_le_bytes();
        assert!(load(&mut &long[..], &mut Vec::new()).is_err());
    }

    #[test]
    fn a_model_that_differs_from_its_hash_is_refused() {
        static KNOWN: Known = Known {
            name: "candidate",
            phrase: "candidate",
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            cutoff: 200,
        };
        let error = detect(b"TFL3", &KNOWN, &mut &[][..], &mut Vec::new()).unwrap_err();
        assert!(error.contains("pinned"));
    }
}
