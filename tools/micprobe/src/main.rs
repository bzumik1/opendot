use micprobe::frame::{Capture, Layout, Sku, UL9_RATE};
use micprobe::mute::MuteReading;
use micprobe::mute_sensor::Polarity;
use micprobe::report::{Options, analyze};
use micprobe::synth::{Scene, render};
use std::io::{self, Read, Write};
use std::process::ExitCode;

const USAGE: &str = "usage:
  micprobe analyze [--sku tlv320adc5140|ak5704] [--mute unknown|muted|unmuted] [--expect-frames N] [--max-seconds S]
      reads raw S32_LE, 6 channels, 96 kHz from stdin, keeps it in memory only and prints statistics
  micprobe synth [--sku ...] [--scenario idle|playback|double-talk|dropout|slot-shift|mute-cut|ultrasonic] [--seconds S]
      writes a synthetic raw S32_LE capture to stdout
  micprobe mute --input /dev/input/eventN [--polarity unverified|set-is-muted|set-is-unmuted] [--source poll|events] [--samples N] [--interval-ms M]
      Linux only: reads SW_MUTE_DEVICE from that input, read-only; opens no PCM
      poll asks for the state the kernel cached (EVIOCGSW), which is not a read of the hardware; events also drains the input's event queue (x86_64 and aarch64)";

struct Args {
    sku: Sku,
    mute: MuteReading,
    expect_frames: Option<usize>,
    max_seconds: f64,
    scenario: String,
    seconds: f64,
    input: Option<String>,
    polarity: Polarity,
    samples: u32,
    interval_ms: u64,
    events: bool,
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        sku: Sku::Tlv320adc5140,
        mute: MuteReading::Unknown,
        expect_frames: None,
        max_seconds: 10.0,
        scenario: "idle".to_string(),
        seconds: 2.0,
        input: None,
        polarity: Polarity::Unverified,
        samples: 1,
        interval_ms: 100,
        events: false,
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
            "--input" => a.input = Some(value),
            "--polarity" => {
                a.polarity =
                    Polarity::parse(&value).ok_or_else(|| format!("unknown polarity {value}"))?
            }
            "--source" => {
                a.events = match value.as_str() {
                    "poll" => false,
                    "events" => true,
                    _ => return Err(format!("unknown source {value}")),
                }
            }
            "--samples" => a.samples = value.parse().map_err(|_| "bad --samples")?,
            "--interval-ms" => a.interval_ms = value.parse().map_err(|_| "bad --interval-ms")?,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    if !(a.max_seconds > 0.0 && a.max_seconds <= 120.0 && a.seconds > 0.0 && a.seconds <= 120.0) {
        return Err("seconds must be in (0, 120]".to_string());
    }
    if !(1..=10_000).contains(&a.samples) || a.interval_ms > 10_000 {
        return Err("--samples must be 1..=10000 and --interval-ms at most 10000".to_string());
    }
    Ok(a)
}

enum Failure {
    Usage(String),
    Truncated(usize),
}

impl From<String> for Failure {
    fn from(e: String) -> Failure {
        Failure::Usage(e)
    }
}

impl From<&str> for Failure {
    fn from(e: &str) -> Failure {
        Failure::Usage(e.to_string())
    }
}

fn run() -> Result<(), Failure> {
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
                return Err(format!("input exceeds --max-seconds {}", args.max_seconds).into());
            }
            let parsed = Capture::from_s32le(&bytes, layout.channels(), layout.rate);
            drop(bytes);
            let opts = Options {
                mute: args.mute,
                expected_frames: args.expect_frames,
                trailing_bytes: parsed.trailing_bytes,
            };
            let analysis = analyze(&parsed.capture, &layout, &opts);
            print!("{analysis}");
            if analysis.truncated {
                return Err(Failure::Truncated(analysis.continuity.trailing_bytes));
            }
            Ok(())
        }
        "synth" => {
            let scene = Scene::by_name(&args.scenario, args.sku, args.seconds)
                .ok_or_else(|| format!("unknown scenario {}", args.scenario))?;
            Ok(io::stdout()
                .write_all(&render(&scene).capture.to_s32le())
                .map_err(|e| e.to_string())?)
        }
        "mute" if args.events => Ok(mute_events(&args)?),
        "mute" => Ok(mute(&args)?),
        _ => Err(USAGE.into()),
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn mute(args: &Args) -> Result<(), String> {
    use micprobe::evdev::{EvdevOpener, linux::Kernel};
    use micprobe::mute_sensor::MuteSensor;
    let input = args
        .input
        .as_ref()
        .ok_or("mute needs an explicit --input /dev/input/eventN")?;
    let mut sensor = MuteSensor::new(
        EvdevOpener {
            sys: Kernel,
            path: input.into(),
        },
        args.polarity,
    );
    println!(
        "input={input} polarity={} source=poll state=kernel-cache",
        args.polarity.name()
    );
    for n in 0..args.samples {
        if n > 0 {
            std::thread::sleep(std::time::Duration::from_millis(args.interval_ms));
        }
        let s = sensor.read();
        println!(
            "sample={n} reading={:?} raw={} status={} name={}",
            s.reading,
            s.raw
                .map_or("none".to_string(), |r| u8::from(r).to_string()),
            s.status.name(),
            sensor.device_name().unwrap_or("none")
        );
    }
    println!("opens={} failures={}", sensor.opens(), sensor.failures());
    Ok(())
}

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
fn mute(args: &Args) -> Result<(), String> {
    let _ = (&args.input, args.polarity, args.samples, args.interval_ms);
    Err("mute reads evdev and needs Linux on x86_64 or aarch64".to_string())
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn mute_events(args: &Args) -> Result<(), String> {
    use micprobe::evdev::{EvdevPairOpener, Syscalls, linux::Kernel};
    use micprobe::mute_events::MuteEvents;
    let input = args
        .input
        .as_ref()
        .ok_or("mute needs an explicit --input /dev/input/eventN")?;
    Kernel.monotonic_ns().map_err(|e| e.to_string())?;
    let opener = EvdevPairOpener {
        sys: Kernel,
        path: input.into(),
    };
    let mut sensor = MuteEvents::new(opener, args.polarity);
    println!(
        "input={input} polarity={} source=events state=kernel-cache",
        args.polarity.name()
    );
    for n in 0..args.samples {
        if n > 0 {
            std::thread::sleep(std::time::Duration::from_millis(args.interval_ms));
        }
        let mut clock = Ok(0);
        let p = sensor.poll(|| {
            clock = Kernel.monotonic_ns();
            *clock.as_ref().unwrap_or(&0)
        });
        let now = clock.map_err(|e| e.to_string())?;
        for e in &p.edges {
            println!(
                "edge sample={n} raw={} age_us={}",
                u8::from(e.raw),
                now.saturating_sub(e.at_ns) / 1_000
            );
        }
        println!(
            "sample={n} readings={:?} raw={} status={} name={}",
            p.readings.iter().map(|r| r.reading).collect::<Vec<_>>(),
            p.raw
                .map_or("none".to_string(), |r| u8::from(r).to_string()),
            p.status.name(),
            sensor.device_name().unwrap_or("none")
        );
    }
    println!("opens={} failures={}", sensor.opens(), sensor.failures());
    Ok(())
}

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
fn mute_events(_: &Args) -> Result<(), String> {
    Err("mute --source events reads evdev and needs Linux on x86_64 or aarch64".to_string())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(e)) => {
            eprintln!("micprobe: {e}");
            ExitCode::from(2)
        }
        Err(Failure::Truncated(n)) => {
            eprintln!(
                "micprobe: input ends with a partial frame of {n} bytes; the gate was forced closed"
            );
            ExitCode::from(3)
        }
    }
}
