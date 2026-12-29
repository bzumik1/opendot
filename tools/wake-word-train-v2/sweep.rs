// SPDX-License-Identifier: MIT OR Apache-2.0
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use wake_word::{Frontend, STEP, Stream, Window, quantize};

#[derive(Default, Clone)]
struct Counts {
    disabled: usize,
    events: Vec<(usize, u16)>,
}

fn evaluate(
    stream: &mut Stream,
    frontend: &mut Frontend,
    pcm: &[i16],
    standalone: Option<u16>,
    cuts: Vec<u16>,
) -> Vec<Counts> {
    let mut results = vec![Counts::default(); 256];
    let mut pending = BTreeMap::from([(0usize, cuts)]);
    while let Some((start, active)) = pending.pop_first() {
        for &cut in &active {
            results[cut as usize].disabled += (pcm.len() - start).min(102 * STEP);
        }
        let mut left = &pcm[start..];
        stream.reset();
        frontend.reset();
        let mut scores = [0u16; 3];
        let mut at = 0;
        while !left.is_empty() {
            let Some(frame) = frontend.push(&mut left) else {
                continue;
            };
            let Some(score) = stream.push(&quantize(&frame)) else {
                continue;
            };
            scores.rotate_left(1);
            scores[2] = u16::from(score);
            let edge = pcm.len() - left.len();
            if edge - start <= 102 * STEP {
                continue;
            }
            let sum = scores.iter().sum::<u16>();
            let first = at;
            while at < active.len() {
                let c = active[at];
                let threshold = if edge - start - STEP < 22400 {
                    standalone.unwrap_or(c)
                } else {
                    c
                };
                if sum <= 3 * threshold {
                    break;
                }
                results[c as usize].events.push((edge, sum / 3));
                at += 1;
            }
            if at > first {
                pending
                    .entry(edge)
                    .or_default()
                    .extend_from_slice(&active[first..at]);
            }
            if at == active.len() {
                break;
            }
        }
        for cuts in pending.values_mut() {
            cuts.sort_unstable();
        }
    }
    results
}

fn trace(
    stream: &mut Stream,
    full: &mut Window,
    pcm: &[i16],
    out: &mut impl Write,
) -> io::Result<()> {
    let mut frontend = Frontend::new();
    let mut left = pcm;
    let mut scores = Vec::new();
    stream.reset();
    full.reset();
    full.input().fill(-128);
    while !left.is_empty() {
        if let Some(frame) = frontend.push(&mut left) {
            let row = quantize(&frame);
            let x = full.input();
            let at = x.len() - row.len();
            x.copy_within(row.len().., 0);
            x[at..].copy_from_slice(&row);
            if let Some(score) = stream.push(&row) {
                assert_eq!(score, full.run());
                scores.push(score);
            }
        }
    }
    writeln!(out, "{scores:?}")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let data = std::fs::read(&args[0])?;
    let mut stream = Stream::parse(&data)?;
    let mut full = Window::parse(&data)?;
    assert_eq!((stream.rows(), stream.hop()), (193, 4));
    let mut frontend = Frontend::new();
    let mut input = io::stdin().lock();
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut header = [0u8; 4];
    let paired = args.get(2).map(|s| s.parse::<u16>()).transpose()?;
    while input.read(&mut header[..1])? > 0 {
        input.read_exact(&mut header[1..])?;
        let n = u32::from_le_bytes(header) as usize;
        assert!(n <= 16000 * 3600);
        let mut raw = vec![0u8; n * 2];
        input.read_exact(&mut raw)?;
        let pcm: Vec<_> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(i16::from_le_bytes)
            .collect();
        if args[1] == "trace" {
            trace(&mut stream, &mut full, &pcm, &mut out)?;
        } else {
            let cuts: Vec<u16> = if let Some(c) = paired {
                (64..=c).collect()
            } else {
                (0..=255).collect()
            };
            let result = evaluate(&mut stream, &mut frontend, &pcm, paired, cuts.clone());
            write!(out, "[")?;
            for (i, c) in cuts.iter().enumerate() {
                let row = &result[*c as usize];
                if i > 0 {
                    write!(out, ",")?;
                }
                write!(out, "[{},{}", row.disabled, row.events.len())?;
                if args[1] == "events" {
                    for (edge, score) in &row.events {
                        write!(out, ",[{edge},{score}]")?;
                    }
                }
                write!(out, "]")?;
            }
            writeln!(out, "]")?;
        }
        out.flush()?;
    }
    Ok(())
}
