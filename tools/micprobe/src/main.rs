use micprobe::frame::{Capture, Layout, Sku, UL9_RATE};
use micprobe::mute::MuteReading;
use micprobe::report::{Options, analyze};
use micprobe::synth::{Scene, render};
use std::io::{self, Read, Write};
use std::process::ExitCode;

const USAGE: &str = "usage:
  micprobe analyze [--sku tlv320adc5140|ak5704] [--mute unknown|muted|unmuted] [--expect-frames N] [--max-seconds S]
      reads raw S32_LE, 6 channels, 96 kHz from stdin, keeps it in memory only and prints statistics
  micprobe synth [--sku ...] [--scenario idle|playback|double-talk|dropout|slot-shift|mute-cut|ultrasonic] [--seconds S]
      writes a synthetic raw S32_LE capture to stdout";

struct Args {
    sku: Sku,
    mute: MuteReading,
    expect_frames: Option<usize>,
    max_seconds: f64,
    scenario: String,
    seconds: f64,
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        sku: Sku::Tlv320adc5140,
        mute: MuteReading::Unknown,
        expect_frames: None,
        max_seconds: 10.0,
        scenario: "idle".to_string(),
        seconds: 2.0,
    };
    while let Some(flag) = it.next() {
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--sku" => a.sku = Sku::parse(&value).ok_or_else(|| format!("unknown sku {value}"))?,
            "--mute" => {
                a.mute = MuteReading::parse(&value)
                    .ok_or_else(|| format!("unknown mute reading {value}"))?
            }
            "--expect-frames" => {
                a.expect_frames = Some(value.parse().map_err(|_| "bad --expect-frames")?)
            }
            "--max-seconds" => a.max_seconds = value.parse().map_err(|_| "bad --max-seconds")?,
            "--scenario" => a.scenario = value,
            "--seconds" => a.seconds = value.parse().map_err(|_| "bad --seconds")?,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    if !(a.max_seconds > 0.0 && a.max_seconds <= 120.0 && a.seconds > 0.0 && a.seconds <= 120.0) {
        return Err("seconds must be in (0, 120]".to_string());
    }
    Ok(a)
}

fn run() -> Result<(), String> {
    let mut argv = std::env::args().skip(1);
    let cmd = argv.next().ok_or(USAGE)?;
    let args = parse(argv)?;
    let layout = Layout::ul9(args.sku);
    match cmd.as_str() {
        "analyze" => {
            let limit =
                (args.max_seconds * f64::from(UL9_RATE)) as u64 * layout.channels() as u64 * 4;
            let mut bytes = Vec::new();
            io::stdin()
                .take(limit + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() as u64 > limit {
                return Err(format!("input exceeds --max-seconds {}", args.max_seconds));
            }
            let parsed = Capture::from_s32le(&bytes, layout.channels(), layout.rate);
            drop(bytes);
            let opts = Options {
                mute: args.mute,
                expected_frames: args.expect_frames,
                trailing_bytes: parsed.trailing_bytes,
            };
            print!("{}", analyze(&parsed.capture, &layout, &opts));
            Ok(())
        }
        "synth" => {
            let scene = Scene::by_name(&args.scenario, args.sku, args.seconds)
                .ok_or_else(|| format!("unknown scenario {}", args.scenario))?;
            io::stdout()
                .write_all(&render(&scene).capture.to_s32le())
                .map_err(|e| e.to_string())
        }
        _ => Err(USAGE.to_string()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("micprobe: {e}");
            ExitCode::from(2)
        }
    }
}
