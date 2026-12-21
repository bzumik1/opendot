use micprobe::frame::{Capture, Layout, Sku, UL9_RATE};
use micprobe::mute::MuteReading;
use micprobe::mute_sensor::Polarity;
use micprobe::report::{Options, analyze};
use micprobe::synth::{Scene, render};
use std::io::{self, Read, Write};
use std::process::ExitCode;

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod presses;

const USAGE: &str = "usage:
  micprobe analyze [--sku tlv320adc5140|ak5704] [--mute unknown|muted|unmuted] [--expect-frames N] [--max-seconds S]
      reads raw S32_LE, 6 channels, 96 kHz from stdin, keeps it in memory only and prints statistics
  micprobe synth [--sku ...] [--scenario idle|playback|double-talk|dropout|slot-shift|mute-cut|ultrasonic] [--seconds S]
      writes a synthetic raw S32_LE capture to stdout
  micprobe mute --input /dev/input/eventN [--polarity unverified|set-is-muted|set-is-unmuted] [--source poll|events] [--samples N] [--interval-ms M]
      Linux only: reads SW_MUTE_DEVICE from that input, read-only; opens no PCM
      poll asks for the state the kernel cached (EVIOCGSW), which is not a read of the hardware; events also drains the input's event queue (x86_64 and aarch64)
  micprobe mute --source events-once --input /dev/input/eventN [--samples N] [--interval-ms M]
      unverified gpio-keys only; stops on the first invalid poll with exit status 4, never reopens
  micprobe mute --source events-presses --input /dev/input/eventN
      mute only, diagnostic, unverified gpio-keys only: 300 samples every 100 ms, expects two groups of changed samples with one switch edge each, separated by stable samples and ending at the initial level; stops on the first invalid poll with exit status 4, never reopens; also exits 4 if a group carries no switch edge or more than one, or if there are not exactly two groups
  micprobe mute --source direct --input /dev/input/eventN --cpld /sys/bus/i2c/devices/N-0008 [--samples N] [--interval-ms M]
      diagnostic, needs a kernel with CONFIG_GPIO_AMZNCPLD_MUTE_DIAG and root: reads the mute line from the CPLD and compares it with the input's events
      raw levels only, no polarity; two equal readings do not exclude a pulse between them; never opens the gate; exits 4 on any fault, mismatch, pulse or loss of the input, if the last sample does not agree, or if the IRQ count or GPIO fault flag is nonzero or unavailable";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Poll,
    Events,
    EventsOnce,
    EventsPresses,
    Direct,
}

const MIN_DIRECT_INTERVAL_MS: u64 = 20;
const PRESS_SAMPLES: u32 = 300;
const PRESS_INTERVAL_MS: u64 = 100;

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
    source: Source,
    cpld: Option<String>,
    schedule_set: bool,
}

fn parse(cmd: &str, mut it: impl Iterator<Item = String>) -> Result<Args, String> {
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
        source: Source::Poll,
        cpld: None,
        schedule_set: false,
    };
    let mut source_set = false;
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
            "--cpld" => a.cpld = Some(value),
            "--polarity" => {
                a.polarity =
                    Polarity::parse(&value).ok_or_else(|| format!("unknown polarity {value}"))?
            }
            "--source" => {
                let source = match value.as_str() {
                    "poll" => Source::Poll,
                    "events" => Source::Events,
                    "events-once" => Source::EventsOnce,
                    "events-presses" => Source::EventsPresses,
                    "direct" => Source::Direct,
                    _ => return Err(format!("unknown source {value}")),
                };
                if source_set
                    && (source == Source::EventsPresses || a.source == Source::EventsPresses)
                {
                    return Err(
                        "--source events-presses cannot be combined with another --source"
                            .to_string(),
                    );
                }
                a.source = source;
                source_set = true;
            }
            "--samples" => {
                a.samples = value.parse().map_err(|_| "bad --samples")?;
                a.schedule_set = true;
            }
            "--interval-ms" => {
                a.interval_ms = value.parse().map_err(|_| "bad --interval-ms")?;
                a.schedule_set = true;
            }
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    if a.source == Source::EventsPresses && cmd != "mute" {
        return Err("--source events-presses belongs to mute".to_string());
    }
    if !(a.max_seconds > 0.0 && a.max_seconds <= 120.0 && a.seconds > 0.0 && a.seconds <= 120.0) {
        return Err("seconds must be in (0, 120]".to_string());
    }
    if !(1..=10_000).contains(&a.samples) || a.interval_ms > 10_000 {
        return Err("--samples must be 1..=10000 and --interval-ms at most 10000".to_string());
    }
    if a.source == Source::EventsOnce && a.polarity != Polarity::Unverified {
        return Err("--source events-once requires unverified polarity".into());
    }
    if a.source == Source::EventsPresses {
        if a.polarity != Polarity::Unverified {
            return Err("--source events-presses requires unverified polarity".into());
        }
        if a.schedule_set {
            return Err(format!(
                "--source events-presses is fixed at {PRESS_SAMPLES} samples every {PRESS_INTERVAL_MS} ms"
            ));
        }
        a.samples = PRESS_SAMPLES;
        a.interval_ms = PRESS_INTERVAL_MS;
    }
    if a.source == Source::Direct {
        if a.polarity != Polarity::Unverified {
            return Err("--source direct reports raw levels and takes no --polarity".to_string());
        }
        if a.interval_ms < MIN_DIRECT_INTERVAL_MS {
            return Err(format!(
                "--source direct needs --interval-ms of at least {MIN_DIRECT_INTERVAL_MS}"
            ));
        }
    } else if a.cpld.is_some() {
        return Err("--cpld belongs to --source direct".to_string());
    }
    Ok(a)
}

enum Failure {
    Usage(String),
    Truncated(usize),
    Diagnostic,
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
    let args = parse(&cmd, argv)?;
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
        "mute" => match args.source {
            Source::Poll => Ok(mute(&args)?),
            Source::Events | Source::EventsOnce | Source::EventsPresses => mute_events(&args),
            Source::Direct => mute_direct(&args),
        },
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
fn mute_events(args: &Args) -> Result<(), Failure> {
    use micprobe::evdev::{EvdevPairOpener, Syscalls, linux::Kernel};
    use micprobe::mute_events::MuteEvents;
    let input = args
        .input
        .as_ref()
        .ok_or("mute needs an explicit --input /dev/input/eventN")?;
    let opener = EvdevPairOpener {
        sys: Kernel,
        path: input.into(),
    };
    let (source, guard) = match args.source {
        Source::EventsOnce => ("events-once", Guard::once()),
        Source::EventsPresses => ("events-presses", Guard::presses()),
        _ => ("events", Guard::Off),
    };
    let mut sensor = MuteEvents::new(opener, args.polarity);
    if args.source == Source::EventsPresses {
        println!(
            "input={input} polarity={} source={source} state=kernel-cache samples={} interval_ms={}",
            args.polarity.name(),
            args.samples,
            args.interval_ms
        );
    } else {
        println!(
            "input={input} polarity={} source={source} state=kernel-cache",
            args.polarity.name()
        );
    }
    event_series(&mut sensor, args.samples, args.interval_ms, guard, || {
        Kernel.monotonic_ns()
    })
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn event_series<O>(
    sensor: &mut micprobe::mute_events::MuteEvents<O>,
    samples: u32,
    interval_ms: u64,
    mut guard: Guard,
    mut now_ns: impl FnMut() -> io::Result<u64>,
) -> Result<(), Failure>
where
    O: micprobe::mute_sensor::Opener,
    O::Device: micprobe::mute_events::EventDevice,
{
    let strict = guard.strict();
    let clock_error = |e: io::Error| {
        if strict {
            Failure::Diagnostic
        } else {
            Failure::Usage(e.to_string())
        }
    };
    for n in 0..samples {
        if n > 0 {
            std::thread::sleep(std::time::Duration::from_millis(interval_ms));
        }
        let start = now_ns().map_err(clock_error)?;
        let mut first = Some(start);
        let mut clock = Ok(start);
        let p = sensor.poll(|| {
            if let Some(t) = first.take() {
                return t;
            }
            clock = now_ns();
            *clock.as_ref().unwrap_or(&0)
        });
        let now = clock.map_err(clock_error)?;
        if strict && now < start {
            return Err(Failure::Diagnostic);
        }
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
        if !guard.accepts(sensor.opens(), sensor.device_name(), &p) {
            println!("opens={} failures={}", sensor.opens(), sensor.failures());
            return Err(Failure::Diagnostic);
        }
    }
    println!("opens={} failures={}", sensor.opens(), sensor.failures());
    if !guard.complete() {
        return Err(Failure::Diagnostic);
    }
    Ok(())
}

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
fn mute_events(_: &Args) -> Result<(), Failure> {
    Err("mute --source events reads evdev and needs Linux on x86_64 or aarch64".into())
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn mute_direct(args: &Args) -> Result<(), Failure> {
    use micprobe::cpld_sysfs::DriverHealth;
    use micprobe::hardware::{HardwareSwitch, Observation};
    use micprobe::mute_compare::{Comparator, Tally};

    let input = args
        .input
        .as_ref()
        .ok_or("mute needs an explicit --input /dev/input/eventN")?;
    let cpld = args
        .cpld
        .as_ref()
        .ok_or("--source direct needs an explicit --cpld /sys/bus/i2c/devices/N-0008")?;
    let mut sensor =
        HardwareSwitch::new(input.as_ref(), cpld.as_ref()).map_err(|e| format!("{input}: {e}"))?;
    let mut comparator = Comparator::new();
    let mut tally = Tally::default();
    let mut health_failures = 0u32;
    println!(
        "input={input} cpld={cpld} source=direct state=cpld-register polarity=unverified gate=not-fed"
    );
    for n in 0..args.samples {
        if n > 0 {
            std::thread::sleep(std::time::Duration::from_millis(args.interval_ms));
        }
        let identified = sensor.identity().is_some();
        let Observation {
            direct,
            poll,
            health,
            now_ns: now,
            checked,
        } = sensor.diagnostic().map_err(|_| Failure::Diagnostic)?;
        if !identified && let Some(i) = sensor.identity() {
            println!(
                "identity path={} model={} active_low={}",
                i.path,
                i.model.name(),
                i.active_low
            );
        }
        let busy = health == DriverHealth::Busy && direct == Err(micprobe::cpld::Fault::Busy);
        if health != DriverHealth::Clear && !busy {
            health_failures += 1;
        }
        let active_low = sensor.identity().is_some_and(|i| i.active_low);
        let found = comparator.observe(direct.ok(), active_low, &poll, now);
        for e in &poll.edges {
            println!("edge sample={n} raw={} at_ns={}", u8::from(e.raw), e.at_ns);
        }
        let line = match direct {
            Ok(r) => format!(
                "line={} begin_ns={} end_ns={} seq={} age_us={} status=ok",
                u8::from(r.raw),
                r.begin_ns,
                r.end_ns,
                r.seq,
                r.age_ns(now) / 1_000
            ),
            Err(fault) => format!("line=none status={}", fault.name()),
        };
        println!(
            "sample={n} {line} evdev={} evdev_status={} compare={} between={} health={} checked_raw={}",
            poll.raw
                .map_or("none".to_string(), |r| u8::from(r).to_string()),
            poll.status.name(),
            found.verdict.name(),
            found.between.name(),
            health.name(),
            checked
                .raw()
                .map_or("unknown", |raw| if raw { "1" } else { "0" })
        );
        tally.add(&direct, &poll, &found);
    }
    let gpio_fault = sensor.gpio_fault();
    let irq_faults = sensor.irq_faults();
    println!(
        "reads={} busy={} faults={} agree={} mismatches={} pulses_seen={} stale={} evdev_lost={} end={} opens={} irq_faults={} gpio_fault={} health_failures={health_failures} absence_of_pulses=not-proven",
        tally.reads,
        tally.busy,
        tally.faults,
        tally.agree,
        tally.mismatches,
        tally.pulses,
        tally.stale,
        tally.evdev_lost,
        tally.end(),
        sensor.opens(),
        irq_faults.map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
        match gpio_fault {
            Some(false) => "0",
            Some(true) => "1",
            None => "unknown",
        }
    );
    if health_failures != 0 || !tally.passed() || irq_faults != Some(0) || gpio_fault != Some(false)
    {
        return Err(Failure::Diagnostic);
    }
    Ok(())
}

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
fn mute_direct(args: &Args) -> Result<(), Failure> {
    let _ = &args.cpld;
    Err("mute --source direct reads sysfs and needs Linux on x86_64 or aarch64".into())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(e)) => {
            eprintln!("micprobe: {e}");
            ExitCode::from(2)
        }
        Err(Failure::Diagnostic) => ExitCode::from(4),
        Err(Failure::Truncated(n)) => {
            eprintln!(
                "micprobe: input ends with a partial frame of {n} bytes; the gate was forced closed"
            );
            ExitCode::from(3)
        }
    }
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn valid_event_poll(
    previous: Option<bool>,
    name: Option<&str>,
    poll: &micprobe::mute_events::Poll,
) -> bool {
    use micprobe::mute_sensor::Status;
    if name != Some("gpio-keys") || poll.raw.is_none() {
        return false;
    }
    let Some(mut level) = previous else {
        return poll.status == Status::Verifying && poll.edges.is_empty();
    };
    if poll.status != Status::PolarityUnverified {
        return false;
    }
    for edge in &poll.edges {
        if edge.raw == level {
            return false;
        }
        level = edge.raw;
    }
    poll.raw == Some(level)
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
enum Guard {
    Off,
    Once { previous: Option<bool> },
    Presses(presses::PressGate),
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
impl Guard {
    fn once() -> Guard {
        Guard::Once { previous: None }
    }

    fn presses() -> Guard {
        Guard::Presses(presses::PressGate::default())
    }

    fn strict(&self) -> bool {
        !matches!(self, Guard::Off)
    }

    fn accepts(
        &mut self,
        opens: u64,
        name: Option<&str>,
        poll: &micprobe::mute_events::Poll,
    ) -> bool {
        match self {
            Guard::Off => true,
            Guard::Once { previous } => {
                let valid = valid_event_poll(*previous, name, poll);
                *previous = poll.raw;
                valid
            }
            Guard::Presses(gate) => gate.accepts(opens, name, poll),
        }
    }

    fn complete(&self) -> bool {
        match self {
            Guard::Presses(gate) => gate.complete(),
            Guard::Off | Guard::Once { .. } => true,
        }
    }
}

#[test]
fn guarded_polls_must_agree_across_the_initial_verification() {
    use micprobe::mute_events::{Edge, Poll};
    use micprobe::mute_sensor::Status;
    let name = Some("gpio-keys");
    for raw in [false, true] {
        let mut poll = Poll {
            readings: Vec::new(),
            edges: Vec::new(),
            raw: Some(raw),
            status: Status::Verifying,
        };
        assert!(valid_event_poll(None, name, &poll));
        assert!(!valid_event_poll(None, Some("other"), &poll));
        assert!(!valid_event_poll(Some(raw), name, &poll));
        poll.status = Status::PolarityUnverified;
        assert!(!valid_event_poll(None, name, &poll));
        assert!(valid_event_poll(Some(raw), name, &poll));
        assert!(!valid_event_poll(Some(!raw), name, &poll));
        poll.edges.push(Edge { raw, at_ns: 1 });
        assert!(valid_event_poll(Some(!raw), name, &poll));
        assert!(!valid_event_poll(Some(raw), name, &poll));
        poll.status = Status::EventsLost;
        assert!(!valid_event_poll(Some(!raw), name, &poll));
        poll.status = Status::Verifying;
        assert!(!valid_event_poll(None, name, &poll));
        poll.edges.clear();
        poll.raw = None;
        assert!(!valid_event_poll(None, name, &poll));
    }
}

#[cfg(test)]
mod guarded_tests {
    use super::*;
    use micprobe::mute::SW_MUTE_DEVICE;
    use micprobe::mute_events::{EventDevice, InputEvent, MuteEvents};
    use micprobe::mute_sensor::{EV_SW, Opener, SwitchDevice};
    use std::cell::Cell;
    use std::rc::Rc;

    #[derive(Clone)]
    struct Input {
        queries: Rc<Cell<u32>>,
        fault: u32,
        lost: bool,
    }

    impl Opener for Input {
        type Device = Self;
        fn open(&mut self) -> io::Result<Self> {
            Ok(self.clone())
        }
    }

    impl SwitchDevice for Input {
        fn name(&mut self) -> io::Result<String> {
            Ok("gpio-keys".into())
        }
        fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            buf[EV_SW / 8] = 1 << (EV_SW % 8);
            Ok(buf.len())
        }
        fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            buf[SW_MUTE_DEVICE / 8] = 1 << (SW_MUTE_DEVICE % 8);
            Ok(buf.len())
        }
        fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.queries.set(self.queries.get() + 1);
            if !self.lost && self.queries.get() == self.fault {
                return Err(io::Error::from_raw_os_error(19));
            }
            Ok(buf.len())
        }
    }

    impl EventDevice for Input {
        fn require_released_mute_key(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn use_monotonic_clock(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn read_events(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.lost && self.queries.get() == self.fault {
                self.lost = false;
                let dropped = InputEvent {
                    sec: 0,
                    usec: 0,
                    kind: 0,
                    code: 3,
                    value: 0,
                };
                buf[..24].copy_from_slice(&dropped.encode());
                buf[24..48].copy_from_slice(&InputEvent { code: 0, ..dropped }.encode());
                return Ok(48);
            }
            Err(io::ErrorKind::WouldBlock.into())
        }
    }

    #[test]
    fn faults_stop_the_series_before_another_query_or_reopen() {
        for lost in [false, true] {
            for fault in [2, 4, 5, 6] {
                let queries = Rc::new(Cell::new(0));
                let input = Input {
                    queries: queries.clone(),
                    fault,
                    lost,
                };
                let mut sensor = MuteEvents::new(input, Polarity::Unverified);
                let result = event_series(&mut sensor, 5, 0, Guard::once(), || Ok(1));
                assert_eq!(matches!(result, Err(Failure::Diagnostic)), fault <= 5);
                assert_eq!(queries.get(), fault.min(5));
                assert_eq!(sensor.opens(), 1);
            }
        }
    }

    #[test]
    fn a_failed_clock_read_cannot_open_or_continue_the_input() {
        for fail in [1, 2, 3, 4] {
            let input = Input {
                queries: Rc::default(),
                fault: 0,
                lost: false,
            };
            let mut sensor = MuteEvents::new(input, Polarity::Unverified);
            let mut calls = 0;
            let result = event_series(&mut sensor, 5, 0, Guard::once(), || {
                calls += 1;
                if calls == fail {
                    Err(io::ErrorKind::Other.into())
                } else {
                    Ok(1)
                }
            });
            assert!(matches!(result, Err(Failure::Diagnostic)));
            assert_eq!(calls, fail);
            assert_eq!(sensor.opens(), u64::from(fail != 1));
        }
    }
}
