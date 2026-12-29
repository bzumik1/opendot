use std::io::{self, Read, Write};
use std::{env, fs};
use wake_word::{CHANNELS, Detector, Frontend, Known, Model, SAMPLE_RATE, STEP, quantize};

struct Baseline {
    detector: Detector,
    model: Model,
    frontend: Frontend,
    cutoff: u8,
}

impl Baseline {
    fn new(model: &str, digest: String, cutoff: u8) -> Result<Self, Box<dyn std::error::Error>> {
        let bytes = fs::read(model)?;
        let known = Box::leak(Box::new(Known {
            name: "bench",
            phrase: "Okay Nabu",
            sha256: digest.leak(),
            cutoff,
        }));
        Ok(Self {
            detector: Detector::evaluate(&bytes, known)?,
            model: Model::parse(&bytes)?,
            frontend: Frontend::new(),
            cutoff,
        })
    }

    fn score(&mut self, pcm: &[i16], out: &mut impl Write) -> io::Result<()> {
        self.detector.reset();
        self.frontend.reset();
        self.model.reset();
        let mut scores = [0u8; 5];
        let mut filled = 0;
        let mut warm = 0;
        let mut disabled = 0;
        let mut peak = 0;
        let mut hits = Vec::new();
        for (index, block) in pcm.chunks(STEP).enumerate() {
            if warm < 100 {
                disabled += block.len();
            }
            let got = self.detector.push(block).map(|d| d.probability);
            let mut expected = None;
            let mut input = block;
            if let Some(frame) = self.frontend.push(&mut input) {
                let rows = self.model.input();
                rows[filled..filled + CHANNELS].copy_from_slice(&quantize(&frame));
                filled += CHANNELS;
                if filled == rows.len() {
                    scores.rotate_left(1);
                    scores[4] = self.model.run();
                    filled = 0;
                }
                warm += usize::from(scores[4] < self.cutoff);
                if filled == 0 && warm >= 100 {
                    let sum: u16 = scores.iter().copied().map(u16::from).sum();
                    let mean = (sum / 5) as u8;
                    peak = peak.max(mean);
                    if sum > 5 * u16::from(self.cutoff) {
                        expected = Some(mean);
                        hits.push(format!("[{},{}]", index * STEP + block.len(), mean));
                        self.frontend.reset();
                        self.model.reset();
                        scores.fill(0);
                        warm = 0;
                        peak = 0;
                    }
                }
            }
            if !input.is_empty() || got != expected || self.detector.peak() != peak {
                return Err(io::Error::other("runtime parity failure"));
            }
        }
        writeln!(
            out,
            "{{\"disabled\":{disabled},\"events\":[{}]}}",
            hits.join(",")
        )
    }
}

struct Streaming {
    detector: Detector,
    paired: Option<u8>,
}

impl Streaming {
    fn new(
        model: &str,
        digest: String,
        cutoff: u8,
        paired: Option<u8>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let bytes = fs::read(model)?;
        let known = Box::leak(Box::new(Known {
            name: "bench",
            phrase: "Okay Nabu",
            sha256: digest.leak(),
            cutoff,
        }));
        let detector = match paired {
            Some(p) => Detector::evaluate_paired(&bytes, known, p)?,
            None => Detector::evaluate(&bytes, known)?,
        };
        let stream = wake_word::Stream::parse(&bytes)?;
        if (stream.rows(), stream.hop()) != (193, 4) {
            return Err("stream needs a stepped trigger".into());
        }
        Ok(Self { detector, paired })
    }

    fn score(&mut self, pcm: &[i16], out: &mut impl Write) -> io::Result<()> {
        self.detector.reset();
        let mut elapsed = 0;
        let mut disabled = 0;
        let mut hits = Vec::new();
        for (index, block) in pcm.chunks(STEP).enumerate() {
            let pair = self.paired.is_some() && elapsed >= 22400;
            self.detector.pair(pair);
            if elapsed < 102 * STEP {
                disabled += block.len();
            }
            elapsed += block.len();
            if let Some(hit) = self.detector.push(block) {
                let cutoff = if pair {
                    self.paired.unwrap()
                } else {
                    self.detector.known().cutoff
                };
                if cutoff != hit.cutoff {
                    return Err(io::Error::other("wrong cutoff"));
                }
                hits.push(format!(
                    "[{},{}]",
                    index * STEP + block.len(),
                    hit.probability
                ));
                elapsed = 0;
            }
        }
        writeln!(
            out,
            r#"{{"disabled":{disabled},"events":[{}],"calls":[],"drops":[]}}"#,
            hits.join(",")
        )
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let mut stream = None;
    let mut baseline = match args.as_slice() {
        [cmd] if cmd == "features" => None,
        [cmd, model, digest, cutoff] if cmd == "detect" => {
            Some(Baseline::new(model, digest.clone(), cutoff.parse()?)?)
        }
        [cmd, model, digest, cutoff, rest @ ..] if cmd == "stream" && rest.len() <= 1 => {
            stream = Some(Streaming::new(
                model,
                digest.clone(),
                cutoff.parse()?,
                rest.first().map(|p| p.parse()).transpose()?,
            )?);
            None
        }
        _ => return Err("expected features, detect or stream MODEL SHA256 CUTOFF [PAIRED]".into()),
    };
    let mut input = io::stdin().lock();
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut header = [0; 4];
    let mut frontend = Frontend::new();
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let n = u32::from_le_bytes(header) as usize;
        if n > SAMPLE_RATE * 4 * 3600 {
            return Err("session too long".into());
        }
        let mut buf = vec![0; n * 2];
        input.read_exact(&mut buf)?;
        let pcm: Vec<i16> = buf
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(i16::from_le_bytes)
            .collect();
        if let Some(b) = &mut baseline {
            b.score(&pcm, &mut out)?;
        } else if let Some(s) = &mut stream {
            s.score(&pcm, &mut out)?;
        } else {
            frontend.reset();
            let mut left = pcm.as_slice();
            let rows = (n / STEP).saturating_sub(2);
            out.write_all(&(rows as u32).to_le_bytes())?;
            while !left.is_empty() {
                if let Some(frame) = frontend.push(&mut left) {
                    out.write_all(&quantize(&frame).map(|q| q as u8))?;
                }
            }
        }
        out.flush()?;
    }
    Ok(())
}
