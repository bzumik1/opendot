mod mute_ring;
mod telemetry_json;

use opendot_peripherals::{
    Error, Result,
    files::Tree,
    indicator::Indicator,
    input::{self, Action, Event, InputInfo, Polarity},
    kernel::Evdev,
    light, ring,
    scene::{Capture, Mute, Order, State, Voice, Volume},
    simulate::SimulatedLeds,
    telemetry, thermal,
};
use std::{
    env,
    fmt::Write as _,
    io::{self, Write as _},
    num::NonZeroU8,
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

const USAGE: &str = "Usage: opendot-peripherals inventory [--sysfs DIR]
       opendot-peripherals telemetry [--sysfs DIR] [--proc DIR] [--interface NAME]
       opendot-peripherals mute-ring
       opendot-peripherals inputs [--seconds N]
       opendot-peripherals simulate --ceiling 1-255 [--mute on|off|unknown] [--voice PHASE] [--volume 0-100] [--sysfs DIR]";

struct Options {
    sysfs: String,
    proc: String,
    interface: telemetry::Interface,
    seconds: u64,
    ceiling: Option<NonZeroU8>,
    state: State,
}

fn options(command: &str, args: &[String]) -> Option<Options> {
    let mut options = Options {
        sysfs: "/sys".into(),
        proc: "/proc".into(),
        interface: telemetry::Interface::new("wlan0")?,
        seconds: 60,
        ceiling: None,
        state: State::default(),
    };
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return None;
        };
        match (command, flag.as_str()) {
            ("inventory" | "simulate" | "telemetry", "--sysfs") => options.sysfs = value.clone(),
            ("telemetry", "--proc") => options.proc = value.clone(),
            ("telemetry", "--interface") => {
                options.interface = telemetry::Interface::new(value)?;
            }
            ("inputs", "--seconds") => {
                options.seconds = value.parse().ok().filter(|s| *s <= 3600)?;
            }
            ("simulate", "--ceiling") => options.ceiling = Some(value.parse().ok()?),
            ("simulate", "--mute") => {
                options.state.mute = match value.as_str() {
                    "on" => Mute::On,
                    "off" => Mute::Off,
                    "unknown" => Mute::Unknown,
                    _ => return None,
                }
            }
            ("simulate", "--voice") => {
                options.state.voice = match value.as_str() {
                    "speaking" => Voice::Speaking,
                    "error" => Voice::Error,
                    "countdown" => Voice::Countdown(6),
                    "ringing" => Voice::Ringing(0),
                    _ => Voice::from_phase(value, Capture::Running)?,
                }
            }
            ("simulate", "--volume") => {
                options.state.volume = Some(Volume::new(value.parse().ok()?)?);
            }
            _ => return None,
        }
    }
    Some(options)
}

fn say(line: &str) -> Result<()> {
    writeln!(io::stdout(), "{line}").map_err(|e| Error::Io("stdout".into(), e))
}

fn complain(line: &str) {
    let _ = writeln!(io::stderr(), "{line}");
}

fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn ring_json(files: &Tree) -> Result<String> {
    let ring = ring::discover(files)?;
    let synchronous = ring::synchronous(files, &ring)?;
    let modules: Vec<_> = ring
        .modules
        .iter()
        .map(|m| {
            format!(
                r#"{{"name":{},"multi_index":[{}],"brightness":{},"multi_intensity":{:?}}}"#,
                json(&m.name),
                m.channels.map(|c| json(c.name())).join(","),
                m.state.brightness,
                m.state.intensity
            )
        })
        .collect();
    Ok(format!(
        r#"{{"chip":"{}","physical_order":null,"synchronous_writes":{synchronous},"modules":[{}]}}"#,
        ring.chip.name(),
        modules.join(",")
    ))
}

fn light_json(light: &light::Light) -> String {
    format!(
        r#"{{"device":{},"visible_raw":{},"infrared_raw":{},"calibscale":{},"integration_us":{},"at_register_limit":{},"lux":null}}"#,
        json(&light.device),
        light.visible_raw,
        light.infrared_raw,
        light.settings.calibscale,
        light.settings.integration_us,
        light.at_register_limit()
    )
}

fn input_json(info: &InputInfo) -> String {
    format!(
        r#"{{"event":{},"dev":"{}:{}","name":{},"phys":{}}}"#,
        json(&info.event),
        info.device.0,
        info.device.1,
        json(&info.name),
        json(&info.phys)
    )
}

fn inventory(sysfs: &str) -> Result<ExitCode> {
    let files = Tree::new(sysfs);
    let mut temperatures = thermal::Reader::default();
    let sections = [
        ("ring", ring_json(&files)),
        ("light", light::read(&files).map(|l| light_json(&l))),
        (
            "cpu",
            temperatures.read(&files).map(|t| {
                format!(
                    r#"{{"device":{},"millidegrees":{},"six_readings":{}}}"#,
                    json(&t.device),
                    t.millidegrees,
                    temperatures.requires_all()
                )
            }),
        ),
        ("input", input::discover(&files).map(|i| input_json(&i))),
    ];
    let complete = sections.iter().all(|(_, s)| s.is_ok());
    let sections = sections.map(|(name, section)| {
        let value = section.unwrap_or_else(|e| format!(r#"{{"error":{}}}"#, json(&e.to_string())));
        format!(r#""{name}":{value}"#)
    });
    say(&format!("{{{}}}", sections.join(",")))?;
    Ok(if complete {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn telemetry(options: &Options) -> Result<ExitCode> {
    let mut reader = telemetry::Reader::new(Path::new(&options.sysfs), Path::new(&options.proc));
    let (text, complete) = telemetry_json::render(&reader.snapshot(&options.interface));
    say(&text)?;
    Ok(if complete {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn open_inputs() -> Result<(String, input::Inputs<Evdev>)> {
    let info = input::discover(&Tree::new("/sys"))?;
    let path = format!("/dev/input/{}", info.event);
    let device = Evdev::open(Path::new(&path)).map_err(|e| Error::Io(path.clone(), e))?;
    let inputs = input::Inputs::new(device, &info, Polarity::Unverified)?;
    Ok((path, inputs))
}

fn inputs(seconds: u64) -> Result<()> {
    let (path, mut inputs) = open_inputs()?;
    let start = Instant::now();
    let end = start + Duration::from_secs(seconds);
    say(&format!("0 ms: {path} open, switch {:?}", inputs.switch()))?;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let ready = inputs
            .device()
            .wait(left)
            .map_err(|e| Error::Io(path.clone(), e))?;
        if !ready {
            continue;
        }
        for event in inputs.read()? {
            let text = match event {
                Event::Button(button, action) => {
                    let action = match action {
                        Action::Press => "press",
                        Action::Repeat => "repeat",
                        Action::Release => "release",
                    };
                    format!("{} {action}", button.name())
                }
                Event::MuteSwitch(set) => format!("switch {}", u8::from(set)),
                Event::Lost => "events lost".into(),
            };
            say(&format!("{} ms: {text}", start.elapsed().as_millis()))?;
        }
    }
    Ok(())
}

fn simulate(sysfs: &str, ceiling: NonZeroU8, state: &State) -> Result<()> {
    let ring = ring::discover(&Tree::new(sysfs))?;
    let leds = SimulatedLeds::new(&ring);
    let mut indicator = Indicator::new(ring, leds, ceiling, Order::Unknown);
    let outcome = indicator.show(state)?;
    say(&format!("simulated, nothing written: {outcome:?}"))?;
    for (module, change) in indicator.leds_mut().take_writes() {
        say(&format!("{module}/{} <- {change}", change.attribute()))?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Option<Vec<_>> = env::args_os()
        .skip(1)
        .map(|a| a.into_string().ok())
        .collect();
    let args = args.unwrap_or_default();
    let command = args.first().map_or("", String::as_str);
    let parsed = options(command, args.get(1..).unwrap_or_default());
    let done = match (command, parsed) {
        ("inventory", Some(o)) => inventory(&o.sysfs),
        ("telemetry", Some(o)) => telemetry(&o),
        ("mute-ring", Some(_)) => mute_ring::run().map(|()| ExitCode::SUCCESS),
        ("inputs", Some(o)) => inputs(o.seconds).map(|()| ExitCode::SUCCESS),
        (
            "simulate",
            Some(Options {
                ceiling: Some(ceiling),
                sysfs,
                state,
                ..
            }),
        ) => simulate(&sysfs, ceiling, &state).map(|()| ExitCode::SUCCESS),
        _ => {
            complain(USAGE);
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(code) => code,
        Err(e) => {
            complain(&format!("opendot-peripherals: {e}"));
            ExitCode::FAILURE
        }
    }
}
