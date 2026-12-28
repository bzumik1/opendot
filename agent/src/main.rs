#![cfg_attr(
    all(feature = "speaker-output", not(any(opendot_aloop, opendot_ul9))),
    allow(dead_code)
)]

#[cfg(all(feature = "satellite", feature = "simulated-peripherals", opendot_ul9))]
compile_error!("the satellite build takes no simulated peripherals");
#[cfg(all(feature = "satellite", feature = "simulated-ultrasound", opendot_ul9))]
compile_error!("the satellite build takes no simulated ultrasound");
#[cfg(not(test))]
#[macro_use]
mod log;
#[cfg(all(
    feature = "announce",
    any(test, opendot_aloop, feature = "speaker-output")
))]
#[cfg_attr(not(test), allow(dead_code))]
mod alsa;
#[cfg(all(
    feature = "announce",
    any(opendot_aloop, all(opendot_ul9, feature = "speaker-output"))
))]
#[allow(dead_code)]
mod alsa_device;
#[cfg(any(test, all(feature = "announce", opendot_aloop)))]
mod alsa_identity;
mod ambient;
#[cfg(feature = "announce")]
mod announce;
mod api;
#[cfg(all(
    feature = "announce",
    any(test, feature = "simulated-output", not(feature = "speaker-output"))
))]
mod ceiling;
mod check;
#[cfg(feature = "announce")]
mod chime;
#[cfg(any(
    feature = "simulated-output",
    all(feature = "media-output", not(feature = "speaker-output"))
))]
mod console;
mod diagnostics;
#[cfg(feature = "announce")]
mod dl2;
#[cfg(all(test, feature = "announce", opendot_aloop))]
#[path = "../../tools/player-loop/src/encrypted.rs"]
mod encrypted_loop;
#[cfg(all(feature = "announce", opendot_aloop))]
#[path = "../../tools/player-loop/src/guard.rs"]
mod guest_guard;
#[cfg(all(feature = "panel-ring", opendot_ul9))]
mod hardware_ring;
#[cfg(feature = "simulated-peripherals")]
mod history;
#[cfg(feature = "announce")]
mod http_source;
#[cfg(feature = "announce-https")]
mod https_source;
#[cfg(any(
    feature = "simulated-voice-input",
    all(feature = "ul9-button", opendot_ul9)
))]
mod keys;
#[cfg(all(feature = "ul9-input", opendot_ul9))]
mod live_voice;
#[cfg(all(feature = "announce", opendot_aloop))]
#[path = "../../tools/loopback-pcm.rs"]
#[allow(dead_code)]
mod loop_pcm;
mod mdns;
#[cfg(all(feature = "speaker-output", any(opendot_aloop, opendot_ul9)))]
mod mixer;
mod name_file;
mod noise;
#[cfg(feature = "media-output")]
mod output;
#[cfg(feature = "simulated-peripherals")]
mod panel;
#[cfg(feature = "media-output")]
mod pcm;
mod presence;
mod proto;
#[cfg(any(
    all(feature = "panel-ring", opendot_ul9),
    all(
        test,
        opendot_aloop,
        feature = "announce",
        feature = "simulated-peripherals",
        feature = "simulated-voice-input"
    )
))]
mod ring_monitor;
#[cfg(any(
    feature = "simulated-voice-input",
    all(feature = "satellite", opendot_ul9)
))]
mod satellite;
mod sensors;
#[cfg(feature = "announce-https")]
mod session_time;
#[cfg(feature = "speaker-output")]
mod speaker;
#[cfg(all(feature = "speaker-output", any(opendot_aloop, opendot_ul9)))]
mod speaker_board;
#[cfg(feature = "speaker-output")]
mod speaker_cli;
#[cfg(all(test, feature = "speaker-output", opendot_aloop))]
mod speaker_guest;
#[cfg(feature = "speaker-output")]
mod speaker_tone;
#[cfg(feature = "announce")]
mod speech;
#[cfg(all(
    target_os = "linux",
    any(not(feature = "ul9-button"), feature = "ul9-improv")
))]
mod stage1_wifi;
mod stop;
#[cfg(any(
    feature = "simulated-voice-input",
    all(feature = "ul9-input", opendot_ul9)
))]
mod tap_voice;
mod telemetry;
mod timer_state;
mod timers;
mod voice;
#[cfg(feature = "simulated-voice-input")]
mod voice_input;
#[cfg(any(
    feature = "simulated-voice-input",
    all(feature = "ul9-input", opendot_ul9)
))]
mod wake;
#[cfg(feature = "announce")]
mod wav;
#[cfg(feature = "announce-https")]
mod way;
#[cfg(feature = "weekly-lab")]
mod weekly;

#[cfg(feature = "simulated-peripherals")]
use opendot_peripherals::health::Health;
use opendot_peripherals::telemetry::Interface;
#[cfg(feature = "simulated-peripherals")]
use std::time::Instant;
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, BufRead},
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
    thread,
    time::Duration,
};

#[cfg(all(feature = "announce", not(feature = "speaker-output")))]
macro_rules! sink {
    () => {
        "simulated output"
    };
}
#[cfg(all(feature = "simulated-output", feature = "speaker-output"))]
macro_rules! sink {
    () => {
        "simulated output or the speaker"
    };
}
#[cfg(all(feature = "speaker-output", not(feature = "simulated-output")))]
macro_rules! sink {
    () => {
        "speaker"
    };
}

#[cfg(all(
    feature = "announce",
    any(feature = "simulated-output", not(feature = "speaker-output"))
))]
const OUTPUT_CHOICES: &str = {
    #[cfg(not(feature = "speaker-output"))]
    {
        "simulated, simulated-dl2 or simulated-speaker"
    }
    #[cfg(feature = "speaker-output")]
    {
        "simulated, simulated-dl2, simulated-speaker or speaker"
    }
};
#[cfg(all(feature = "speaker-output", not(feature = "simulated-output")))]
const OUTPUT_CHOICES: &str = "speaker";

const MDNS_RETRY: Duration = Duration::from_secs(30);
const OPTIONS: &[(&str, &str)] = &[
    (
        "--listen ADDR",
        "API address, default 127.0.0.1:6053. A non-loopback address needs --encryption-key-file.",
    ),
    #[cfg(feature = "weekly-lab")]
    (
        "--weekly-lab DIR",
        "Synthetic NAND guest only. Needs --encryption-key-file and loopback.",
    ),
    (
        "--name NAME",
        "Use 1-31 lowercase letters, digits or internal hyphens. The default is opendot- followed by the last six MAC digits.",
    ),
    (
        "--name-file FILE",
        "Read the name from this regular file of at most 64 bytes: one line in the --name format. A missing or invalid file gives the default name. Excludes --name.",
    ),
    (
        "--interface IFACE",
        "Take the device MAC from this interface, default wlan0. Excludes --mac.",
    ),
    ("--mac MAC", "Use this device MAC. Excludes --interface."),
    (
        "--encryption-key-file PATH",
        "Encrypt the API with the key in this file, which only its owner may read.",
    ),
    (
        "--mdns IFACE",
        "Advertise the API on this interface. Needs --encryption-key-file. A loopback API requires loopback --mdns-listen.",
    ),
    (
        "--mdns-listen ADDR",
        "mDNS address, default 0.0.0.0:5353. Needs --mdns.",
    ),
    (
        "--sensors SYSFS",
        "Report the CPU temperature, light, accelerometer and room temperature sensors found under this sysfs root, such as /sys. Sets the accelerometer to 100 Hz.",
    ),
    (
        "--room-temperature FILE",
        "Calibration of the room temperature for this unit. Without it the room temperature stays unknown. Needs --sensors.",
    ),
    (
        "--proc PROCFS",
        "Where to read the uptime, the sound playback, the memory and the Wi-Fi signal, default /proc. Needs --sensors or --diagnostics.",
    ),
    (
        "--diagnostics SYSFS",
        "Report the SoC temperature, thermal throttling, heat soak, Wi-Fi signal and available memory found under this sysfs root, such as /sys. Reads only. Heat then also takes the room temperature away.",
    ),
    (
        "--acoustic-report FILE",
        "Report the noise floor from this file of the offline acoustic check for a day after the capture. Needs --diagnostics.",
    ),
    #[cfg(not(feature = "simulated-ultrasound"))]
    (
        "--ultrasound-presence hardware",
        "Report occupancy from ultrasound. Off without this option. In this version the hardware is only checked, no sound is played and the occupancy stays unknown. Needs --sensors.",
    ),
    #[cfg(feature = "simulated-ultrasound")]
    (
        "--ultrasound-presence hardware|simulated:FILE",
        "Report occupancy from ultrasound. Off without this option. In this version the hardware is only checked, no sound is played and the occupancy stays unknown. The simulated room follows the scene in FILE, no speaker and no microphone. Needs --sensors.",
    ),
    #[cfg(not(any(
        feature = "simulated-voice-input",
        all(feature = "satellite", opendot_ul9)
    )))]
    (
        "--voice synthetic",
        "Simulated input with generated audio, no microphone. Needs --encryption-key-file.",
    ),
    #[cfg(all(
        feature = "satellite",
        opendot_ul9,
        not(feature = "simulated-voice-input")
    ))]
    (
        "--voice synthetic|ul9",
        "Simulated input with generated audio, or the permanent UL9 voice satellite on the real microphone, which opens, loses and reopens it underneath the running API. Needs --encryption-key-file.",
    ),
    #[cfg(feature = "simulated-voice-input")]
    (
        "--voice synthetic|simulated-ul9[:LATENCY_MS][:age50][:unverified][:stepped]|simulated-satellite[:LATENCY_MS][:age50][:unverified][:stepped]",
        "Simulated input with generated audio, simulated UL9 capture, or the simulated permanent satellite that reopens its microphone (stdin commands action, fail and refuse N), no microphone. LATENCY_MS is 0-1000. Needs --encryption-key-file.",
    ),
    #[cfg(feature = "simulated-voice-input")]
    (
        "--wake-word MODEL",
        "Detect this wake word model in the simulated input. Needs --voice simulated-ul9 or simulated-satellite.",
    ),
    #[cfg(feature = "simulated-voice-input")]
    (
        "--simulated-speech FILE",
        "Simulated input with a 16 kHz mono S16LE recording for the stdin command say. Needs --voice simulated-ul9 or simulated-satellite. Repeatable.",
    ),
    #[cfg(all(
        feature = "satellite",
        opendot_ul9,
        not(feature = "simulated-voice-input")
    ))]
    (
        "--wake-word MODEL",
        "Detect this wake word model in the simulated input or the UL9 microphone. Needs --voice ul9. Without it only the Action button starts Assist.",
    ),
    #[cfg(any(
        feature = "simulated-voice-input",
        all(feature = "satellite", opendot_ul9)
    ))]
    (
        "--wake-audio MS",
        "Offer Home Assistant 2026.12 the last MS milliseconds before the decision, so that it can check the wake word itself. MS is 100-5000, 1500 is typical. The audio stays in memory, Mute erases it, and it is sent only when Home Assistant asked for it and the wake word was detected. Off without this option. Needs --wake-word.",
    ),
    #[cfg(feature = "announce")]
    (
        "--follow-up",
        "Listen again without the wake word when an answer asks a question or Home Assistant starts a conversation. Only after the sound was played to its end and the ring shows that the microphone is open, at most five times in a row. Takes no value. Off without this option. Needs --voice, --output and a ring.",
    ),
    #[cfg(feature = "announce-https")]
    (
        "--answer-way auto|https|connection",
        "How the spoken answers of Home Assistant reach the device. auto (the default): the device picks. It downloads each answer over HTTPS when Home Assistant names an https address whose certificate checks out, and otherwise has the sound sent over the encrypted connection it already has, which needs no address and no certificate. It never downloads over plain HTTP from another machine. https: only ever download. connection: only ever use the connection. With --announce-source, auto means downloading from those addresses. Announcements are always downloaded, whatever is chosen here. Needs --voice; connection also needs --output and --encryption-key-file.",
    ),
    #[cfg(all(feature = "announce", not(feature = "announce-https")))]
    (
        "--answer-way auto|https|connection",
        "How the spoken answers of Home Assistant reach the device. auto (the default): from --announce-source when one is given, otherwise over the encrypted connection of the voice satellite. https: only ever download. connection: only ever use the connection. This build cannot download over HTTPS. Needs --voice; connection also needs --output and --encryption-key-file.",
    ),
    (
        "--timers memory|FILE",
        "Keep the voice timers of Home Assistant on the device: they count down, ring and light the ring without a connection. FILE holds them over a restart, memory does not. Sounds need --output. Needs --voice.",
    ),
    (
        "--playback-disabled",
        "Play nothing: no announcement, answer, timer sound or ultrasound reaches the output. Takes no value and wins over --announce-source and --ultrasound-presence.",
    ),
    #[cfg(all(feature = "simulated-output", not(feature = "announce")))]
    (
        "--output simulated",
        "Simulated output with volume and mute only, no sound. Needs --encryption-key-file.",
    ),
    #[cfg(all(feature = "announce", not(feature = "speaker-output")))]
    (
        #[cfg(not(opendot_aloop))]
        "--output simulated|simulated-dl2|simulated-speaker",
        #[cfg(opendot_aloop)]
        "--output simulated|simulated-dl2|simulated-speaker|aloop-dl2",
        #[cfg(opendot_aloop)]
        "Simulated output. The aloop-dl2 mode needs the isolated ALSA Loopback guest, loopback listener and --announce-source. Needs --encryption-key-file.",
        #[cfg(not(opendot_aloop))]
        "Simulated output with no sound. The simulated-dl2 mode converts audio to 96 kHz S16LE dual mono, and simulated-speaker also limits it to -31 dBFS. Needs --encryption-key-file.",
    ),
    #[cfg(all(
        feature = "simulated-output",
        feature = "speaker-output",
        not(opendot_aloop)
    ))]
    (
        "--output simulated|simulated-dl2|simulated-speaker|speaker",
        "Simulated output with no sound, or the speaker. The simulated-dl2 mode converts audio to 96 kHz S16LE dual mono, and simulated-speaker also limits it to -31 dBFS. The speaker needs an image that enables playback. Needs --encryption-key-file.",
    ),
    #[cfg(all(
        feature = "simulated-output",
        feature = "speaker-output",
        opendot_aloop
    ))]
    (
        "--output simulated|simulated-dl2|simulated-speaker|aloop-dl2|speaker",
        "Simulated output, or the speaker. The aloop-dl2 mode needs the isolated ALSA Loopback guest, loopback listener and --announce-source. The speaker needs an image that enables playback. Needs --encryption-key-file.",
    ),
    #[cfg(all(feature = "speaker-output", not(feature = "simulated-output")))]
    (
        "--output speaker",
        "Play on the speaker. The image must enable playback. Needs --encryption-key-file.",
    ),
    #[cfg(feature = "speaker-output")]
    (
        "--speaker-ceiling-dbfs N",
        "Loudest speaker sample in dBFS, an integer from -60 to -12, default -31. Needs --output speaker. Once only.",
    ),
    #[cfg(all(feature = "announce", not(feature = "announce-https")))]
    (
        "--announce-source http://LOOPBACK-IP:PORT/PATH/",
        concat!(
            "Play announcements from this source to the ",
            sink!(),
            ". Needs --output. Repeatable."
        ),
    ),
    #[cfg(feature = "announce-https")]
    (
        "--announce-source http://LOOPBACK-IP:PORT/PATH/|https://HOST[:PORT]/PATH/",
        concat!(
            "Play announcements from this source to the ",
            sink!(),
            ". Needs --output. HTTPS also requires --announce-ca. Repeatable."
        ),
    ),
    #[cfg(feature = "announce-https")]
    (
        "--announce-ca PATH",
        "PEM certificates to trust for HTTPS, and no others. With an HTTPS --announce-source, or without any --announce-source for the address Home Assistant names; without this option that address is checked against the public certificate authorities. Once only.",
    ),
    #[cfg(feature = "announce-https")]
    (
        "--announce-address NAME=ADDRESS",
        "IP address of an HTTPS --announce-source given by name, required for each such name. Repeatable.",
    ),
    #[cfg(feature = "announce")]
    (
        "--media-source http://PRIVATE-IP:PORT/PATH/",
        "Also play media, but no announcements or answers, from this RFC 1918 or fc00::/7 source. Needs --announce-source. Up to 4 times, for paths of one address and port.",
    ),
    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output"))
    ))]
    (
        "--announce-capture FILE",
        "Write the simulated output as raw S16LE to this new file. Needs --announce-source.",
    ),
    #[cfg(feature = "simulated-peripherals")]
    (
        "--peripherals simulated-CHIP:CEILING[:set-is-muted|:set-is-unmuted]",
        "Simulated ring, buttons and mute switch, no hardware. CHIP is lp5036 or is31fl3246, CEILING is 1-255. Needs --voice and --ring-history.",
    ),
    #[cfg(feature = "simulated-peripherals")]
    (
        "--ring-history DIRECTORY",
        "Keep the health history of the simulated ring in this tmpfs directory. Needs --peripherals.",
    ),
];

const CHECK_USAGE: &str = "Usage: opendot-agent check
Check the encrypted API of the running agent on 127.0.0.1:6053 and exit.
Takes no options. Uses the wlan0 MAC, the name in /etc/opendot/name (the default name when that file is missing or invalid) and /etc/opendot/api.key.
Requires the expected server identity, an encrypted hello, a ping and a clean disconnect within 1.5 s.
Exits with 0 when all of them succeed and 1 otherwise. Never falls back to plaintext.";

fn usage() -> String {
    let mut text = String::from(
        "Usage: opendot-agent status\n       opendot-agent serve [OPTION [VALUE]]...\n       opendot-agent check\n\nUse -h or --help alone or after a command.\n\nServe options in this build",
    );
    for (option, meaning) in OPTIONS {
        text.push_str(&format!("\n  {option}\n      {meaning}"));
    }
    #[cfg(all(feature = "ul9-input", opendot_ul9))]
    text.push_str(&format!("\n\n{}", live_voice::USAGE));
    text
}

fn memory_kib(input: &str, key: &str) -> Option<u64> {
    input.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name != key {
            return None;
        }
        value.trim().strip_suffix(" kB")?.trim().parse().ok()
    })
}

fn uptime_secs(input: &str) -> Option<u64> {
    let seconds = input.split_whitespace().next()?;
    let (whole, fraction) = seconds.split_once('.')?;
    if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    whole.parse().ok()
}

fn json_number(value: Option<u64>) -> String {
    value.map_or_else(|| "null".into(), |n| n.to_string())
}

fn report(mem: &str, uptime: &str) -> String {
    format!(
        r#"{{"version":"{}","os":"{}","arch":"{}","uptime_s":{},"mem_total_kib":{},"mem_available_kib":{}}}"#,
        env!("CARGO_PKG_VERSION"),
        env::consts::OS,
        env::consts::ARCH,
        json_number(uptime_secs(uptime)),
        json_number(memory_kib(mem, "MemTotal")),
        json_number(memory_kib(mem, "MemAvailable"))
    )
}

fn read_uptime() -> Option<u64> {
    uptime_secs(&fs::read_to_string("/proc/uptime").ok()?)
}

type Console = Box<dyn FnOnce(&mut dyn BufRead) + Send>;

fn synthetic_voice() -> (Arc<voice::Voice>, Console) {
    let voice = Arc::new(voice::Voice::synthetic());
    let console = Arc::clone(&voice);
    let run = move |input: &mut dyn BufRead| {
        eprintln!(
            "voice: synthetic source, no microphone; commands on stdin: {}",
            voice::COMMANDS
        );
        voice::console(&console, input);
    };
    (voice, Box::new(run))
}

#[derive(Default)]
struct Options {
    wake_word: Option<PathBuf>,
    speech: Vec<PathBuf>,
    wake_audio: Option<u32>,
}

fn wake_audio(value: &str) -> Result<u32, String> {
    value
        .parse()
        .ok()
        .filter(|ms| (100..=5000).contains(ms))
        .ok_or(format!(
            "invalid --wake-audio {value:?}: use 100-5000 milliseconds"
        ))
}

#[cfg(any(
    feature = "simulated-voice-input",
    all(feature = "satellite", opendot_ul9)
))]
type Pending = Option<satellite::Satellite>;
#[cfg(not(any(
    feature = "simulated-voice-input",
    all(feature = "satellite", opendot_ul9)
)))]
struct Pending;

#[cfg(any(
    feature = "simulated-voice-input",
    all(feature = "satellite", opendot_ul9)
))]
fn choose(
    name: &str,
    options: &Options,
    key: bool,
    pending: &mut Pending,
) -> Result<(Arc<voice::Voice>, Console), String> {
    #[cfg(feature = "simulated-voice-input")]
    if let Some(profile) = voice_input::satellite_profile(name) {
        let built = voice_input::simulated_satellite(profile, options)?;
        *pending = Some(built.satellite);
        return Ok((built.voice, built.console));
    }
    #[cfg(all(feature = "satellite", opendot_ul9))]
    if name == "ul9" {
        if !options.speech.is_empty() {
            return Err("--simulated-speech cannot be used with --voice ul9".into());
        }
        if !key {
            return Err("--voice ul9 needs --encryption-key-file".into());
        }
        let built = satellite::ul9::build(options.wake_word.as_deref(), options.wake_audio)?;
        *pending = Some(built.satellite);
        return Ok((built.voice, built.console));
    }
    let _ = key;
    voice_source(name, options)
}

#[cfg(not(any(
    feature = "simulated-voice-input",
    all(feature = "satellite", opendot_ul9)
)))]
fn choose(
    name: &str,
    options: &Options,
    _key: bool,
    _pending: &mut Pending,
) -> Result<(Arc<voice::Voice>, Console), String> {
    voice_source(name, options)
}

fn voice_source(name: &str, options: &Options) -> Result<(Arc<voice::Voice>, Console), String> {
    #[cfg(feature = "simulated-voice-input")]
    if let Some(profile) = voice_input::profile(name) {
        return voice_input::simulated(profile, options);
    }
    if options.wake_word.is_some() || !options.speech.is_empty() {
        return Err("--wake-word and --simulated-speech need --voice simulated-ul9".into());
    }
    if options.wake_audio.is_some() {
        return Err("--wake-audio needs a --voice that can detect a wake word".into());
    }
    if name == "synthetic" {
        return Ok(synthetic_voice());
    }
    Err(format!("unknown voice source {name:?}: use synthetic"))
}

#[cfg(feature = "announce")]
pub(crate) fn player_with_sink(
    sources: Vec<http_source::Origin>,
    media: Vec<http_source::MediaOrigin>,
    sink: announce::Device,
    output: Arc<output::Output>,
    voice: Option<Arc<voice::Voice>>,
    dl2: bool,
) -> Result<Arc<announce::Player>, String> {
    let sink: announce::Device = if dl2 {
        Box::new(dl2::Dl2::new(sink, Arc::clone(&output)))
    } else {
        sink
    };
    let input = voice.clone();
    let assist = voice.clone();
    let player = announce::Player::new(
        sources,
        http_source::Limits::default(),
        sink,
        output,
        Box::new(move || input.as_ref().is_some_and(|voice| voice.input_open())),
    );
    let player = Arc::new(player.with_desk(announce::Desk {
        origins: media,
        limits: http_source::Limits::media(),
        pace: announce::Pace::default(),
        engaged: Box::new(move || assist.as_ref().is_some_and(|voice| voice.engaged())),
    }));
    if let Some(voice) = voice {
        let speaker = Arc::clone(&player);
        if !voice.set_speaker(speaker) {
            return Err("the voice satellite already has another output".into());
        }
    }
    Ok(player)
}

#[cfg(feature = "announce")]
fn announcer(
    sources: Vec<http_source::Origin>,
    media: Vec<http_source::MediaOrigin>,
    capture: Option<&std::path::Path>,
    output: Arc<output::Output>,
    voice: Option<Arc<voice::Voice>>,
    route: OutputRoute,
    #[cfg(feature = "speaker-output")] ceiling: Option<speaker::Ceiling>,
) -> Result<Arc<announce::Player>, String> {
    match route {
        #[cfg(feature = "speaker-output")]
        OutputRoute::Speaker => {
            if capture.is_some() {
                return Err("--announce-capture needs a simulated output".into());
            }
            let ceiling = match ceiling {
                Some(ceiling) => ceiling,
                None => speaker::Ceiling::new(speaker::DEFAULT_CEILING)?,
            };
            speaker_cli::build(sources, media, ceiling, speaker_cli::flat(), output, voice)
                .map_err(speaker_cli::Failure::into_message)
        }
        #[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
        route => simulated_announcer(sources, media, capture, output, voice, route),
    }
}

#[cfg(all(
    feature = "announce",
    any(feature = "simulated-output", not(feature = "speaker-output"))
))]
fn simulated_announcer(
    sources: Vec<http_source::Origin>,
    media: Vec<http_source::MediaOrigin>,
    capture: Option<&std::path::Path>,
    output: Arc<output::Output>,
    voice: Option<Arc<voice::Voice>>,
    route: OutputRoute,
) -> Result<Arc<announce::Player>, String> {
    let secure = sources.iter().filter(|source| source.secured()).count();
    let plain = sources.len() - secure;
    let dl2 = route != OutputRoute::Software;
    #[cfg(opendot_aloop)]
    if route == OutputRoute::Loopback {
        if capture.is_some() {
            return Err("aloop-dl2 does not support --announce-capture".into());
        }
        guest_guard::require_marker()?;
        guest_guard::require_virtual(std::path::Path::new("/"))?;
        let device = loop_pcm::Device::open(Arc::default(), Arc::default())?;
        let sink = alsa::AlsaSink::new(device, dl2::FORMAT, loop_pcm::BUFFER as u32);
        let player = player_with_sink(sources, media, Box::new(sink), output, voice, true)?;
        eprintln!("announce: ALSA Loopback DL2 in isolated guest");
        return Ok(player);
    }
    let sink = announce::SoftwareSink::default();
    let sink: announce::Device = match capture {
        Some(path) => Box::new(announce::Capture::create(sink, path)?),
        None => Box::new(sink),
    };
    let sink: announce::Device = if route == OutputRoute::SoftwareSpeaker {
        Box::new(ceiling::Ceiling::new(sink))
    } else {
        sink
    };
    let private = media.len();
    let player = player_with_sink(sources, media, sink, output, voice, dl2)?;
    let extra = if secure == 0 {
        String::new()
    } else {
        format!(" and {secure} approved HTTPS")
    };
    let format = match route {
        OutputRoute::SoftwareSpeaker => {
            format!(
                ", adapted to 96 kHz S16LE dual mono for DL2, at most {} dBFS",
                ceiling::CEILING_DBFS
            )
        }
        _ if dl2 => ", adapted to 96 kHz S16LE dual mono for DL2".into(),
        _ => String::new(),
    };
    if private > 0 {
        eprintln!("media: playing from {private} approved private source(s) too");
    }
    eprintln!(
        "announce: playing from {plain} approved loopback{extra} source(s), software output only{format}"
    );
    Ok(player)
}

#[cfg(feature = "media-output")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum OutputRoute {
    #[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
    #[cfg_attr(
        any(feature = "simulated-output", not(feature = "speaker-output")),
        default
    )]
    Software,
    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output"))
    ))]
    SoftwareDl2,
    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output"))
    ))]
    SoftwareSpeaker,
    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output")),
        opendot_aloop
    ))]
    Loopback,
    #[cfg(feature = "speaker-output")]
    #[cfg_attr(not(feature = "simulated-output"), default)]
    Speaker,
}

#[cfg(feature = "media-output")]
fn named_output(name: &str) -> Result<(Arc<output::Output>, OutputRoute), String> {
    match name {
        #[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
        "simulated" => Ok((Arc::new(output::Output::default()), OutputRoute::Software)),
        #[cfg(all(
            feature = "announce",
            any(feature = "simulated-output", not(feature = "speaker-output"))
        ))]
        "simulated-dl2" => Ok((
            Arc::new(output::Output::default()),
            OutputRoute::SoftwareDl2,
        )),
        #[cfg(all(
            feature = "announce",
            any(feature = "simulated-output", not(feature = "speaker-output"))
        ))]
        "simulated-speaker" => Ok((
            Arc::new(output::Output::default()),
            OutputRoute::SoftwareSpeaker,
        )),
        #[cfg(all(
            feature = "announce",
            any(feature = "simulated-output", not(feature = "speaker-output")),
            opendot_aloop
        ))]
        "aloop-dl2" => Ok((Arc::default(), OutputRoute::Loopback)),
        #[cfg(feature = "speaker-output")]
        "speaker" => Ok((Arc::new(output::Output::default()), OutputRoute::Speaker)),
        #[cfg(feature = "announce")]
        _ => Err(format!("unknown output {name:?}: use {OUTPUT_CHOICES}")),
        #[cfg(not(feature = "announce"))]
        _ => Err(format!("unknown output {name:?}: use simulated")),
    }
}

#[cfg(feature = "announce-https")]
#[derive(Default)]
struct Secure {
    sites: Vec<https_source::Site>,
    pins: Vec<https_source::Pin>,
    ca: Option<PathBuf>,
}

#[cfg(feature = "announce-https")]
impl Secure {
    fn sources(&self, learns: bool) -> Result<Vec<http_source::Origin>, String> {
        if self.sites.is_empty() {
            return match (&self.ca, self.pins.is_empty()) {
                (None, true) => Ok(Vec::new()),
                (Some(_), true) if learns => Ok(Vec::new()),
                _ => Err(
                    "--announce-ca and --announce-address need an https --announce-source".into(),
                ),
            };
        }
        let ca = self
            .ca
            .as_deref()
            .ok_or("an https --announce-source needs --announce-ca")?;
        https_source::check_pins(&self.pins, &self.sites)?;
        let trust = Arc::new(https_source::Trust::load(ca)?);
        self.sites
            .iter()
            .map(|site| http_source::Origin::secure(site, &self.pins, &trust))
            .collect()
    }
}

#[cfg(feature = "announce")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnswerWay {
    Auto,
    Https,
    Connection,
}

#[cfg(feature = "announce")]
type Sounder = announce::Player;
#[cfg(not(feature = "announce"))]
enum Sounder {}

fn keep_timers(
    place: &str,
    voice: &Arc<voice::Voice>,
    player: Option<Arc<Sounder>>,
) -> Result<Arc<timers::Timers>, String> {
    let store = match place {
        "memory" => None,
        file => Some(timer_state::Store::open(PathBuf::from(file))?),
    };
    #[cfg(feature = "announce")]
    let chimer = player
        .clone()
        .map(|player| player as Arc<dyn timers::Chimer>);
    #[cfg(not(feature = "announce"))]
    let chimer = player.map(|player| match *player {});
    let kept = if store.is_some() { "a file" } else { "memory" };
    let sound = if chimer.is_some() { "with" } else { "without" };
    let assist = Arc::clone(voice);
    let timers = timers::Timers::start(timers::Parts {
        chimer,
        busy: Box::new(move || assist.occupied()),
        store,
        limit: timers::RING_LIMIT,
    })?;
    if !voice.set_timers(Arc::clone(&timers)) {
        return Err("the voice satellite already has timers".into());
    }
    #[cfg(feature = "announce")]
    if let Some(player) = player {
        let stopped = Arc::clone(&timers);
        player.on_stop(Box::new(move || {
            stopped.dismiss(timers::Dismissal::MediaStop);
        }));
    }
    eprintln!(
        "timers: kept in {kept}, {sound} sounds; commands on stdin: {}",
        timers::COMMANDS
    );
    Ok(timers)
}

#[cfg(any(
    feature = "simulated-output",
    all(feature = "media-output", not(feature = "speaker-output"))
))]
fn ignore(input: &mut dyn BufRead) {
    let _ = io::copy(input, &mut io::sink());
}

fn serve(args: &[OsString]) -> Result<(), String> {
    let signals = stop::Signals::block().map_err(|e| format!("cannot block signals: {e}"))?;
    #[cfg(feature = "weekly-lab")]
    let mut weekly_root = None;
    let mut listen = api::DEFAULT_LISTEN.to_string();
    let mut name = None;
    let mut name_file = None;
    let mut interface = None;
    let mut mac = None;
    let mut key_file = None;
    let mut voice = None;
    let mut mdns_interface = None;
    let mut mdns_listen = None;
    let mut sensors = None;
    let mut room_temperature = None;
    let mut proc = None;
    let mut diagnostics = None;
    let mut acoustic_report = None;
    let mut ultrasound = None;
    let mut playback_disabled = false;
    #[cfg(feature = "announce")]
    let mut follow_up = false;
    #[cfg(feature = "announce")]
    let mut answer_way = None;
    let mut options = Options::default();
    let mut timers = None;
    #[cfg(any(
        feature = "simulated-voice-input",
        all(feature = "satellite", opendot_ul9)
    ))]
    let mut pending: Pending = None;
    #[cfg(not(any(
        feature = "simulated-voice-input",
        all(feature = "satellite", opendot_ul9)
    )))]
    let mut pending = Pending;
    #[cfg(feature = "simulated-peripherals")]
    let mut peripherals = None;
    #[cfg(feature = "simulated-peripherals")]
    let mut ring_history = None;
    #[cfg(feature = "media-output")]
    let mut output = None;
    #[cfg(feature = "announce")]
    let mut route = OutputRoute::default();
    #[cfg(feature = "speaker-output")]
    let mut speaker_ceiling = None;
    #[cfg(feature = "announce")]
    let mut announce_sources = Vec::new();
    #[cfg(feature = "announce")]
    let mut media_sources = Vec::new();
    #[cfg(feature = "announce")]
    #[cfg_attr(
        all(feature = "speaker-output", not(feature = "simulated-output")),
        allow(unused_mut)
    )]
    let mut announce_capture: Option<PathBuf> = None;
    #[cfg(feature = "announce-https")]
    let mut secure = Secure::default();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let flag = flag.to_str().ok_or("arguments must be UTF-8")?;
        if flag == "--playback-disabled" {
            playback_disabled = true;
            continue;
        }
        #[cfg(feature = "announce")]
        if flag == "--follow-up" {
            follow_up = true;
            continue;
        }
        let value = args
            .next()
            .and_then(|v| v.to_str())
            .ok_or(format!("{flag} needs a UTF-8 value"))?
            .to_string();
        match flag {
            #[cfg(feature = "weekly-lab")]
            "--weekly-lab" => {
                if weekly_root.replace(PathBuf::from(value)).is_some() {
                    return Err("--weekly-lab can be given once".into());
                }
            }
            "--listen" => listen = value,
            "--name" if name_file.is_some() => {
                return Err("use --name or --name-file, not both".into());
            }
            "--name-file" if name.is_some() => {
                return Err("use --name or --name-file, not both".into());
            }
            "--name" => name = Some(value),
            "--name-file" => name_file = Some(PathBuf::from(value)),
            "--interface" => interface = Some(value),
            "--mac" => mac = Some(value),
            "--encryption-key-file" => key_file = Some(PathBuf::from(value)),
            "--voice" => voice = Some(value),
            "--timers" => timers = Some(value),
            "--sensors" => sensors = Some(PathBuf::from(value)),
            "--room-temperature" => room_temperature = Some(PathBuf::from(value)),
            "--proc" => proc = Some(PathBuf::from(value)),
            "--diagnostics" => diagnostics = Some(PathBuf::from(value)),
            "--acoustic-report" => acoustic_report = Some(PathBuf::from(value)),
            "--ultrasound-presence" => ultrasound = Some(presence::Mode::parse(&value)?),
            "--wake-word" => options.wake_word = Some(PathBuf::from(value)),
            "--simulated-speech" => options.speech.push(PathBuf::from(value)),
            "--wake-audio" => options.wake_audio = Some(wake_audio(&value)?),
            #[cfg(feature = "simulated-peripherals")]
            "--peripherals" => {
                peripherals = Some(panel::profile(&value).ok_or(format!(
                    "unknown peripherals {value:?}: use {}",
                    panel::PROFILES
                ))?);
            }
            #[cfg(feature = "simulated-peripherals")]
            "--ring-history" => ring_history = Some(PathBuf::from(value)),
            "--mdns" => mdns_interface = Some(value),
            "--mdns-listen" => mdns_listen = Some(value),
            #[cfg(feature = "media-output")]
            "--output" => {
                let (named, adapted) = named_output(&value)?;
                output = Some(named);
                #[cfg(feature = "announce")]
                {
                    route = adapted;
                }
                #[cfg(not(feature = "announce"))]
                let _ = adapted;
            }
            #[cfg(feature = "announce-https")]
            "--announce-source" if value.starts_with("https://") => {
                secure.sites.push(https_source::Site::parse(&value)?);
            }
            #[cfg(feature = "announce-https")]
            "--announce-address" => secure.pins.push(https_source::Pin::parse(&value)?),
            #[cfg(feature = "announce-https")]
            "--announce-ca" if secure.ca.is_some() => {
                return Err("--announce-ca can be given once".into());
            }
            #[cfg(feature = "announce-https")]
            "--announce-ca" => secure.ca = Some(PathBuf::from(value)),
            #[cfg(feature = "announce")]
            "--announce-source" => announce_sources.push(http_source::Origin::parse(&value)?),
            #[cfg(feature = "announce")]
            "--answer-way" => {
                answer_way = Some(match value.as_str() {
                    "auto" => AnswerWay::Auto,
                    "https" => AnswerWay::Https,
                    "connection" => AnswerWay::Connection,
                    _ => {
                        return Err(format!(
                            "invalid --answer-way {value:?}: use auto, https or connection"
                        ));
                    }
                });
            }
            #[cfg(feature = "announce")]
            "--media-source" => http_source::MediaOrigin::add(&mut media_sources, &value)?,
            #[cfg(all(
                feature = "announce",
                any(feature = "simulated-output", not(feature = "speaker-output"))
            ))]
            "--announce-capture" => announce_capture = Some(PathBuf::from(value)),
            #[cfg(feature = "speaker-output")]
            "--speaker-ceiling-dbfs" => speaker_cli::once_ceiling(&mut speaker_ceiling, &value)?,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    if sensors.is_none() && room_temperature.is_some() {
        return Err("--room-temperature needs --sensors".into());
    }
    if sensors.is_none() && diagnostics.is_none() && proc.is_some() {
        return Err("--proc needs --sensors or --diagnostics".into());
    }
    if diagnostics.is_none() && acoustic_report.is_some() {
        return Err("--acoustic-report needs --diagnostics".into());
    }
    let watched = interface.as_deref().unwrap_or(api::DEFAULT_INTERFACE);
    let watched = Interface::new(watched);
    if sensors.is_none() && ultrasound.is_some() {
        return Err("--ultrasound-presence needs --sensors".into());
    }
    #[cfg(feature = "announce")]
    let asked = answer_way.unwrap_or(AnswerWay::Auto);
    #[cfg(feature = "announce")]
    let unsourced =
        announce_sources.is_empty() && voice.is_some() && output.is_some() && key_file.is_some();
    #[cfg(feature = "announce-https")]
    let learns = unsourced && secure.sites.is_empty() && asked != AnswerWay::Connection;
    #[cfg(all(feature = "announce", not(feature = "announce-https")))]
    let learns = false;
    #[cfg(feature = "announce-https")]
    announce_sources.extend(secure.sources(learns)?);
    let voice = match voice.as_deref() {
        None if options.wake_word.is_some() || !options.speech.is_empty() => {
            return Err("--wake-word and --simulated-speech need --voice".into());
        }
        None if options.wake_audio.is_some() => return Err("--wake-audio needs --voice".into()),
        #[cfg(feature = "announce")]
        None if follow_up => return Err("--follow-up needs --voice".into()),
        #[cfg(feature = "announce")]
        None if answer_way.is_some() => return Err("--answer-way needs --voice".into()),
        None => None,
        Some(name) => Some((
            choose(name, &options, key_file.is_some(), &mut pending)?,
            name,
        )),
    };
    let listen: SocketAddr = listen
        .parse()
        .map_err(|_| format!("invalid listen address {listen:?}"))?;
    let mdns_listen = match (&mdns_interface, mdns_listen) {
        (None, Some(_)) => return Err("--mdns-listen needs --mdns".into()),
        (None, None) => None,
        (Some(_), text) => {
            let text = text.unwrap_or_else(|| mdns::DEFAULT_LISTEN.into());
            let addr: SocketAddr = text
                .parse()
                .map_err(|_| format!("invalid mDNS listen address {text:?}"))?;
            if key_file.is_none() {
                return Err(
                    "--mdns advertises the API on the network and needs --encryption-key-file"
                        .into(),
                );
            }
            if listen.ip().is_loopback() && !addr.ip().is_loopback() {
                return Err(format!(
                    "--mdns would advertise {listen}, which only this host can reach"
                ));
            }
            Some(addr)
        }
    };
    let mac = match (mac, interface) {
        (Some(_), Some(_)) => return Err("use --interface or --mac, not both".into()),
        (Some(text), None) => api::Mac::parse(&text).ok_or(format!("invalid MAC {text:?}"))?,
        (None, interface) => {
            api::Mac::from_interface(interface.as_deref().unwrap_or(api::DEFAULT_INTERFACE))?
        }
    };
    let name = match name_file {
        Some(path) => name_file::load(&path),
        None => name,
    };
    let identity = api::Identity::new(name, mac)?;
    let mut config = api::Config::new(identity.clone(), Arc::new(read_uptime));
    if let Some(path) = key_file {
        config.encryption = Some(Arc::new(noise::NoiseKey::load(&path, &identity.mac)?));
    }
    #[cfg(feature = "simulated-peripherals")]
    let panel = match (peripherals, &voice) {
        (None, _) if ring_history.is_some() => {
            return Err("--ring-history needs --peripherals".into());
        }
        (None, _) => None,
        (Some(profile), Some(((voice, _), source))) if panel::allows(source) => {
            let directory = ring_history
                .as_deref()
                .ok_or("--peripherals needs --ring-history DIRECTORY")?;
            let (store, history) = history::Store::open(directory)?;
            let output = output.clone().unwrap_or_default();
            let diagnostics = Arc::new(diagnostics::Diagnostics::default());
            config.diagnostics = Some(Arc::clone(&diagnostics));
            Some(panel::Panel::new(
                profile,
                Arc::clone(voice),
                output,
                diagnostics,
                Health::restore(&history, Instant::now()),
                store,
            )?)
        }
        (Some(_), _) => return Err("--peripherals needs a simulated --voice".into()),
    };
    let (voice, console) = voice.map(|(source, _)| source).unzip();
    let stopping = voice.clone();
    if let Some(voice) = voice {
        config.enable_voice(voice)?;
    }
    if timers.is_some() && config.voice.is_none() {
        return Err("--timers needs --voice".into());
    }
    if playback_disabled {
        eprintln!("playback is disabled, nothing is played");
    }
    #[cfg(feature = "media-output")]
    {
        config.output = output.clone();
    }
    #[cfg(feature = "announce")]
    let mut announcing = None;
    #[cfg(feature = "announce")]
    let capture = announce_capture.as_deref();
    #[cfg(feature = "announce")]
    let connection = asked == AnswerWay::Connection
        || (cfg!(not(feature = "announce-https")) && asked == AnswerWay::Auto && unsourced);
    #[cfg(feature = "announce")]
    if connection && output.is_none() {
        return Err(format!(
            "--answer-way connection needs --output {OUTPUT_CHOICES}"
        ));
    }
    #[cfg(feature = "announce")]
    if connection && config.encryption.is_none() {
        return Err("--answer-way connection needs --encryption-key-file".into());
    }
    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output")),
        opendot_aloop
    ))]
    if route == OutputRoute::Loopback
        && (!listen.ip().is_loopback() || (announce_sources.is_empty() && !connection && !learns))
    {
        return Err("aloop-dl2 needs a loopback listener and --announce-source".into());
    }
    #[cfg(feature = "speaker-output")]
    if speaker_ceiling.is_some() && !(output.is_some() && route == OutputRoute::Speaker) {
        return Err("--speaker-ceiling-dbfs needs --output speaker".into());
    }
    #[cfg(feature = "speaker-output")]
    if output.is_some()
        && route == OutputRoute::Speaker
        && announce_sources.is_empty()
        && !connection
        && !learns
    {
        return Err("--output speaker needs --announce-source".into());
    }
    #[cfg(feature = "announce")]
    if follow_up && announce_sources.is_empty() && !connection && !learns {
        return Err("--follow-up needs --announce-source".into());
    }
    #[cfg(feature = "announce")]
    let playing = !announce_sources.is_empty() || connection || learns;
    #[cfg(feature = "announce")]
    if playing || !media_sources.is_empty() || capture.is_some() {
        if !playing || (announce_sources.is_empty() && !media_sources.is_empty()) {
            return Err("--announce-capture and --media-source need --announce-source".into());
        }
        let output = output
            .clone()
            .ok_or(format!("--announce-source needs --output {OUTPUT_CHOICES}"))?;
        if config.encryption.is_none() {
            return Err(api::OUTPUT_NEEDS_KEY.into());
        }
        if !playback_disabled {
            let player = announcer(
                announce_sources,
                media_sources,
                capture,
                output,
                config.voice.clone(),
                route,
                #[cfg(feature = "speaker-output")]
                speaker_ceiling,
            )?;
            announcing = Some(Arc::clone(&player));
            config.player = Some(player);
        }
    }
    #[cfg(feature = "announce")]
    if connection
        && announcing.is_some()
        && let Some(voice) = &config.voice
    {
        voice.stream_answers(true);
        eprintln!("voice: answers come over the encrypted connection");
    }
    #[cfg(feature = "announce-https")]
    if learns
        && let Some(player) = &announcing
        && let Some(voice) = &config.voice
    {
        let trust = match &secure.ca {
            Some(ca) => https_source::Trust::load(ca)?,
            None => https_source::Trust::public()?,
        };
        let forced = asked == AnswerWay::Https;
        let chooser = way::Chooser::start(forced, Arc::new(trust))
            .map_err(|e| format!("cannot start the HTTPS check: {e}"))?;
        player.learn_from(Arc::clone(&chooser));
        voice.set_chooser(chooser);
        eprintln!(
            "{}",
            if forced {
                "voice: answers come only over HTTPS, from the address Home Assistant names"
            } else {
                "voice: the device picks how the answers come"
            }
        );
    }
    #[cfg(feature = "announce")]
    if follow_up && let Some(voice) = &config.voice {
        if announcing.is_none() {
            eprintln!("follow-up: off, playback is disabled");
        } else if voice.offer_follow_up() {
            eprintln!("follow-up: on, after a question or a started conversation");
        } else {
            eprintln!("follow-up: off, there is no ring to show it");
        }
    }
    let proc = proc.unwrap_or_else(|| "/proc".into());
    if let Some(root) = diagnostics {
        let sources = telemetry::Sources {
            sys: root,
            proc: proc.clone(),
            interface: watched.ok_or("--diagnostics needs a valid interface name")?,
            acoustic_report,
        };
        let timing = telemetry::Timing::default();
        config.telemetry = Some(telemetry::Telemetry::start(sources, timing)?);
    }
    let timers = match (&timers, &config.voice) {
        (Some(place), Some(voice)) => {
            #[cfg(feature = "announce")]
            let player = announcing.clone();
            #[cfg(not(feature = "announce"))]
            let player = None;
            Some(keep_timers(place, voice, player)?)
        }
        _ => None,
    };
    if let Some(root) = sensors {
        if let Some(mode) = ultrasound {
            let sources = presence::Sources {
                sys: root.clone(),
                proc: proc.clone(),
                playback_disabled,
            };
            config.presence = Some(presence::Presence::start(mode, sources, presence::TIMING)?);
        }
        let sources = ambient::Sources {
            sys: root.clone(),
            proc,
            calibration: room_temperature.as_deref().and_then(ambient::calibration),
            telemetry: config.telemetry.clone(),
        };
        config.sensors = Some(sensors::Sensors::start(root, sensors::TIMING)?);
        config.ambient = Some(ambient::Ambient::start(sources, ambient::TIMING)?);
    }
    let mode = if config.encryption.is_some() {
        "Noise encryption"
    } else {
        "plaintext"
    };
    #[cfg(feature = "weekly-lab")]
    let weekly = if let Some(root) = weekly_root {
        if config.encryption.is_none() || !listen.ip().is_loopback() || announcing.is_some() {
            return Err("--weekly-lab requires encrypted loopback without announcements".into());
        }
        let worker = weekly::Worker::start(&root)?;
        config.weekly = Some(Arc::clone(&worker));
        Some(worker)
    } else {
        None
    };
    let server = api::Server::bind(listen, config)?;
    let timers = timers.map(|timers| timers as Arc<dyn stop::Closing>);
    #[cfg(feature = "announce")]
    let closing = announcing.map(|player| player as Arc<dyn stop::Closing>);
    #[cfg(not(feature = "announce"))]
    let closing: Option<Arc<dyn stop::Closing>> = None;
    #[cfg(feature = "weekly-lab")]
    let closing = closing.or_else(|| weekly.map(|worker| worker as Arc<dyn stop::Closing>));
    #[cfg(any(
        feature = "simulated-voice-input",
        all(feature = "satellite", opendot_ul9)
    ))]
    let (closing, satellite) = match pending {
        Some(satellite) => {
            let latch: Arc<dyn stop::Closing> = satellite.latch.clone();
            let closing: Arc<dyn stop::Closing> = match closing {
                Some(other) => Arc::new(stop::Both(other, latch)),
                None => latch,
            };
            (Some(closing), Some(satellite))
        }
        None => (closing, None),
    };
    #[cfg(not(any(
        feature = "simulated-voice-input",
        all(feature = "satellite", opendot_ul9)
    )))]
    let _unused = pending;
    let closing = match (timers, closing) {
        (Some(timers), Some(other)) => {
            Some(Arc::new(stop::Both(timers, other)) as Arc<dyn stop::Closing>)
        }
        (timers, other) => timers.or(other),
    };
    signals
        .watch(stopping, closing)
        .map_err(|e| format!("cannot wait for signals: {e}"))?;
    let bound = server.local_addr().map_err(|e| e.to_string())?;
    if let (Some(interface), Some(addr)) = (mdns_interface, mdns_listen) {
        let advert = mdns::Advert::new(&identity, bound.port());
        eprintln!(
            "advertising {} over mDNS on {interface} ({addr})",
            advert.instance()
        );
        thread::Builder::new()
            .name("mdns".into())
            .spawn(move || {
                loop {
                    let watched = interface.clone();
                    match mdns::Responder::bind(
                        addr,
                        advert.clone(),
                        Box::new(move || mdns::interface_network(&watched)),
                    ) {
                        Ok(responder) => responder.run(),
                        Err(e) => {
                            eprintln!("mDNS: {e}; trying again in 30 s");
                            thread::sleep(MDNS_RETRY);
                        }
                    }
                }
            })
            .map_err(|e| format!("cannot start the mDNS thread: {e}"))?;
    }
    #[cfg(any(
        feature = "simulated-voice-input",
        all(feature = "satellite", opendot_ul9)
    ))]
    if let Some(satellite) = satellite {
        satellite.launch()?;
    }
    eprintln!(
        "serving the ESPHome native API as {} on {bound} with {mode}",
        identity.name
    );
    #[cfg(feature = "simulated-peripherals")]
    let console = match (console, panel) {
        (Some(console), Some(panel)) => Some(panel.run(console)?),
        (console, _) => console,
    };
    #[cfg(any(
        feature = "simulated-output",
        all(feature = "media-output", not(feature = "speaker-output"))
    ))]
    let console = match output {
        #[cfg(feature = "speaker-output")]
        Some(_) if route == OutputRoute::Speaker => console,
        Some(output) => Some(output::console(
            output,
            console.unwrap_or_else(|| Box::new(ignore)),
        )),
        None => console,
    };
    if let Some(console) = console {
        thread::Builder::new()
            .name("voice".into())
            .spawn(move || console(&mut io::stdin().lock()))
            .map_err(|e| format!("cannot start the voice console: {e}"))?;
    }
    server.run()
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let help = |arg: &OsString| arg == "--help" || arg == "-h";
    match args.as_slice() {
        [flag] | [_, flag] if help(flag) => {
            if args.len() == 1 || args[0] == "serve" {
                println!("{}", usage());
                return ExitCode::SUCCESS;
            }
            #[cfg(all(feature = "ul9-input", opendot_ul9))]
            if args[0] == "serve-ul9" {
                println!("{}", live_voice::USAGE);
                return ExitCode::SUCCESS;
            }
            if args[0] == "status" {
                println!(
                    "Usage: opendot-agent status\nPrint a JSON snapshot of the system and exit."
                );
                return ExitCode::SUCCESS;
            }
            if args[0] == "check" {
                println!("{CHECK_USAGE}");
                return ExitCode::SUCCESS;
            }
        }
        _ => {}
    }
    match args.first().and_then(|a| a.to_str()) {
        #[cfg(all(
            target_os = "linux",
            any(not(feature = "ul9-button"), feature = "ul9-improv")
        ))]
        Some("stage1-wifi") if args.len() == 1 => stage1_wifi::run(),
        #[cfg(all(
            target_os = "linux",
            any(not(feature = "ul9-button"), feature = "ul9-improv")
        ))]
        Some("recover-wifi") if args.len() == 1 => {
            if opendot_peripherals::improv::store::Store::recover_wifi().is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        #[cfg(feature = "simulated-peripherals")]
        Some("simulated-ring-owner") if args.len() == 2 => {
            match args[1].to_str().and_then(panel::profile) {
                Some(profile) => panel::worker(profile),
                None => ExitCode::FAILURE,
            }
        }
        Some("status") if args.len() == 1 => {
            let mem = fs::read_to_string("/proc/meminfo").unwrap_or_default();
            let uptime = fs::read_to_string("/proc/uptime").unwrap_or_default();
            println!("{}", report(&mem, &uptime));
            ExitCode::SUCCESS
        }
        Some("check") if args.len() == 1 => match check::run() {
            Ok(()) => {
                println!("the encrypted API answers");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("opendot-agent: {e}");
                ExitCode::FAILURE
            }
        },
        #[cfg(all(feature = "ul9-input", opendot_ul9))]
        Some("serve-ul9") => match live_voice::serve(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("opendot-agent: {e}");
                ExitCode::FAILURE
            }
        },
        Some("serve") => match serve(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("opendot-agent: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("{}", usage());
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linux_snapshot() {
        let mem = "MemFree:  12 kB\nMemTotal:  512000 kB\nMemAvailable:  123456 kB\n";
        assert_eq!(memory_kib(mem, "MemTotal"), Some(512000));
        assert_eq!(memory_kib(mem, "MemAvailable"), Some(123456));
        assert_eq!(uptime_secs("123.45 452.31\n"), Some(123));
    }
    #[test]
    fn unavailable_metrics_are_not_zero() {
        assert!(
            report("", "")
                .ends_with(r#""uptime_s":null,"mem_total_kib":null,"mem_available_kib":null}"#)
        );
        assert_eq!(json_number(Some(0)), "0");
    }
    #[test]
    fn mdns_needs_a_key_and_a_reachable_api() {
        let run = |args: &[&str]| {
            let mut all: Vec<OsString> = vec!["--mac".into(), "02:00:00:00:00:01".into()];
            all.extend(args.iter().map(OsString::from));
            serve(&all).unwrap_err()
        };
        assert!(run(&["--mdns-listen", "127.0.0.1:5353"]).contains("needs --mdns"));
        assert!(run(&["--mdns", "wlan0"]).contains("needs --encryption-key-file"));
        assert!(
            run(&["--mdns", "wlan0", "--encryption-key-file", "/nonexistent"])
                .contains("only this host can reach")
        );
        assert!(
            run(&["--mdns", "wlan0", "--mdns-listen", "nowhere"])
                .contains("invalid mDNS listen address")
        );
    }

    #[test]
    fn invalid_input() {
        assert_eq!(memory_kib("MemTotal: 100 MB", "MemTotal"), None);
        assert_eq!(uptime_secs("42.bad"), None);
    }

    fn refusal(args: &[&str]) -> String {
        let args: Vec<_> = args.iter().map(OsString::from).collect();
        serve(&args).unwrap_err()
    }

    #[test]
    fn the_sensor_options_need_their_sensors() {
        for (args, reason) in [
            (
                &["--room-temperature", "x"][..],
                "--room-temperature needs --sensors",
            ),
            (
                &["--room-temperature", "x", "--diagnostics", "x"],
                "--room-temperature needs --sensors",
            ),
            (&["--proc", "x"], "--proc needs --sensors or --diagnostics"),
            (
                &["--acoustic-report", "x"],
                "--acoustic-report needs --diagnostics",
            ),
            (
                &["--acoustic-report", "x", "--sensors", "x"],
                "--acoustic-report needs --diagnostics",
            ),
        ] {
            assert_eq!(refusal(args), reason);
        }
    }

    fn meaning(flag: &str) -> Option<(&'static str, &'static str)> {
        OPTIONS
            .iter()
            .copied()
            .find(|(option, _)| option.split(' ').next() == Some(flag))
    }

    #[test]
    fn the_usage_lists_exactly_the_options_this_build_supports() {
        let voice_input = cfg!(feature = "simulated-voice-input");
        let wake = voice_input || cfg!(all(feature = "satellite", opendot_ul9));
        let output = cfg!(feature = "media-output");
        let speaker = cfg!(feature = "speaker-output");
        let capture = cfg!(all(
            feature = "announce",
            any(
                feature = "simulated-output",
                not(feature = "speaker-output")
            )
        ));
        let announce = cfg!(feature = "announce");
        let https = cfg!(feature = "announce-https");
        let peripherals = cfg!(feature = "simulated-peripherals");
        let options = [
            ("--listen", true),
            ("--weekly-lab", cfg!(feature = "weekly-lab")),
            ("--name", true),
            ("--name-file", true),
            ("--interface", true),
            ("--mac", true),
            ("--encryption-key-file", true),
            ("--mdns", true),
            ("--mdns-listen", true),
            ("--sensors", true),
            ("--room-temperature", true),
            ("--proc", true),
            ("--diagnostics", true),
            ("--acoustic-report", true),
            ("--ultrasound-presence", true),
            ("--voice", true),
            ("--wake-word", wake),
            ("--simulated-speech", voice_input),
            ("--wake-audio", voice_input || wake),
            ("--follow-up", announce),
            ("--answer-way", announce),
            ("--timers", true),
            ("--playback-disabled", true),
            ("--output", output),
            ("--speaker-ceiling-dbfs", speaker),
            ("--announce-source", announce),
            ("--announce-ca", https),
            ("--announce-address", https),
            ("--media-source", announce),
            ("--announce-capture", capture),
            ("--peripherals", peripherals),
            ("--ring-history", peripherals),
        ];
        let supported: Vec<_> = options.iter().filter(|o| o.1).map(|o| o.0).collect();
        let listed: Vec<_> = OPTIONS
            .iter()
            .map(|(option, _)| option.split(' ').next().unwrap())
            .collect();
        assert_eq!(listed, supported);
        for (flag, supported) in options {
            let refused = match flag {
                "--playback-disabled" => refusal(&[flag, "--end", "x"]),
                "--follow-up" if announce => refusal(&[flag, "--end", "x"]),
                _ => refusal(&[flag, "x", "--end", "x"]),
            };
            let known = refused != format!("unknown option {flag}");
            let unusable = !voice_input
                && !(wake && flag == "--wake-word")
                && ["--wake-word", "--simulated-speech"].contains(&flag);
            assert_eq!(
                known,
                supported || unusable || flag == "--wake-audio",
                "{flag}: {refused}"
            );
            if unusable {
                assert_eq!(
                    refusal(&["--voice", "synthetic", flag, "x"]),
                    "--wake-word and --simulated-speech need --voice simulated-ul9"
                );
            }
        }
        let text = usage();
        assert!(text.starts_with(
            "Usage: opendot-agent status\n       opendot-agent serve [OPTION [VALUE]]...\n       opendot-agent check\n"
        ));
        for (option, meaning) in OPTIONS {
            assert!(text.contains(&format!("\n  {option}\n      {meaning}")));
        }
    }

    #[test]
    fn the_name_and_the_name_file_exclude_each_other() {
        assert_eq!(
            refusal(&["--name", "a", "--name-file", "/nonexistent/name"]),
            "use --name or --name-file, not both"
        );
        assert_eq!(
            refusal(&["--name-file", "/nonexistent/name", "--name", "a"]),
            "use --name or --name-file, not both"
        );
    }

    #[test]
    fn the_check_usage_matches_what_the_check_uses() {
        let seconds = format!("within {} s", check::DEADLINE.as_secs_f32());
        for text in [
            api::DEFAULT_LISTEN,
            api::DEFAULT_INTERFACE,
            check::KEY_FILE,
            name_file::DEVICE_NAME_FILE,
            &seconds,
            "no options",
        ] {
            assert!(CHECK_USAGE.contains(text), "{text}");
        }
        assert!(!CHECK_USAGE.contains("--"));
    }

    #[test]
    fn the_usage_gives_the_defaults_and_names_what_is_simulated() {
        for (flag, default) in [
            ("--listen", api::DEFAULT_LISTEN),
            ("--interface", api::DEFAULT_INTERFACE),
            ("--mdns-listen", mdns::DEFAULT_LISTEN),
        ] {
            let (_, text) = meaning(flag).unwrap();
            assert!(text.contains(&format!("default {default}.")), "{text}");
        }
        let simulated_output = cfg!(any(
            feature = "simulated-output",
            not(feature = "speaker-output")
        ));
        for (flag, kind, present) in [
            ("--voice", "simulated input", true),
            ("--wake-word", "simulated input", true),
            ("--simulated-speech", "simulated input", true),
            ("--output", "simulated output", simulated_output),
            ("--announce-source", "simulated output", simulated_output),
            ("--announce-capture", "simulated output", true),
            ("--peripherals", "simulated ring", true),
            ("--ring-history", "simulated ring", true),
        ] {
            if let Some((_, text)) = meaning(flag).filter(|_| present) {
                assert!(text.to_ascii_lowercase().contains(kind), "{flag}: {text}");
            }
        }
        assert!(!meaning("--sensors").unwrap().1.contains("simulated"));
    }

    #[test]
    fn the_usage_names_the_options_each_option_needs() {
        for (flag, needed) in [
            ("--listen", "needs --encryption-key-file"),
            ("--interface", "excludes --mac"),
            ("--mac", "excludes --interface"),
            ("--mdns", "needs --encryption-key-file"),
            ("--mdns-listen", "needs --mdns"),
            ("--voice", "needs --encryption-key-file"),
            (
                "--wake-word",
                if cfg!(feature = "simulated-voice-input") {
                    "needs --voice simulated-ul9"
                } else {
                    "needs --voice ul9"
                },
            ),
            ("--simulated-speech", "needs --voice simulated-ul9"),
            ("--wake-audio", "needs --wake-word"),
            ("--wake-audio", "off without this option"),
            ("--follow-up", "needs --voice, --output and a ring"),
            ("--answer-way", "needs --voice"),
            ("--answer-way", "--output and --encryption-key-file"),
            ("--answer-way", "auto (the default)"),
            ("--follow-up", "off without this option"),
            ("--follow-up", "takes no value"),
            ("--output", "needs --encryption-key-file"),
            ("--announce-source", "needs --output"),
            ("--announce-ca", "with an HTTPS --announce-source"),
            ("--announce-address", "HTTPS --announce-source"),
            ("--announce-capture", "needs --announce-source"),
            ("--peripherals", "needs --voice and --ring-history"),
            ("--ring-history", "needs --peripherals"),
            ("--room-temperature", "needs --sensors"),
            ("--proc", "needs --sensors or --diagnostics"),
            ("--acoustic-report", "needs --diagnostics"),
            ("--ultrasound-presence", "needs --sensors"),
            ("--ultrasound-presence", "off without this option"),
            ("--timers", "needs --voice"),
            ("--playback-disabled", "takes no value"),
        ] {
            if let Some((_, text)) = meaning(flag) {
                assert!(
                    text.to_ascii_lowercase()
                        .contains(&needed.to_ascii_lowercase()),
                    "{flag}: {text}"
                );
            }
        }
    }

    #[test]
    fn the_wake_audio_needs_a_voice_and_a_sane_length() {
        let device = ["--mac", "02:00:00:00:00:01"];
        for bad in ["0", "99", "5001", "-1", "1.5", "", "all"] {
            assert_eq!(
                refusal(&["--wake-audio", bad]),
                format!("invalid --wake-audio {bad:?}: use 100-5000 milliseconds")
            );
        }
        for good in ["100", "1500", "5000"] {
            let options = [&device[..], &["--wake-audio", good]].concat();
            assert_eq!(refusal(&options), "--wake-audio needs --voice");
            let options = [&options[..], &["--voice", "synthetic"]].concat();
            assert_eq!(
                refusal(&options),
                "--wake-audio needs a --voice that can detect a wake word"
            );
        }
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_follow_up_needs_a_voice_and_an_announcement_source() {
        let device = ["--mac", "02:00:00:00:00:01", "--follow-up"];
        assert_eq!(refusal(&device), "--follow-up needs --voice");
        let options = [&device[..], &["--voice", "synthetic"]].concat();
        assert_eq!(refusal(&options), "--follow-up needs --announce-source");
    }

    #[test]
    fn timers_need_a_voice_and_a_place() {
        let device = ["--mac", "02:00:00:00:00:01"];
        let memory = [&device[..], &["--timers", "memory"]].concat();
        assert_eq!(refusal(&memory), "--timers needs --voice");
        let (voice, _) = synthetic_voice();
        assert!(keep_timers("/", &voice, None).is_err());
        let timers = keep_timers("memory", &voice, None).unwrap();
        assert_eq!(voice.features() & timers::FEATURE, timers::FEATURE);
        assert!(keep_timers("memory", &voice, None).is_err());
        stop::Closing::close(&*timers);
    }

    #[test]
    fn the_playback_switch_takes_no_value() {
        let device = ["--mac", "02:00:00:00:00:01"];
        let refused =
            refusal(&[&["--playback-disabled"], &device[..], &["--timers", "x"]].concat());
        assert_eq!(refused, "--timers needs --voice");
        assert_eq!(
            refusal(&["--playback-disabled", "yes", "x"]),
            "unknown option yes"
        );
    }

    #[test]
    fn the_ultrasound_needs_the_sensors_and_a_known_source() {
        assert_eq!(
            refusal(&["--ultrasound-presence", "hardware"]),
            "--ultrasound-presence needs --sensors"
        );
        assert!(
            refusal(&["--ultrasound-presence", "on", "--sensors", "/nonexistent"])
                .contains("use hardware")
        );
        assert_eq!(
            meaning("--ultrasound-presence")
                .unwrap()
                .0
                .contains("simulated"),
            cfg!(feature = "simulated-ultrasound")
        );
    }

    #[test]
    fn the_usage_names_only_values_this_build_accepts() {
        let voice = meaning("--voice").unwrap().0;
        assert_eq!(
            voice.contains("simulated-ul9"),
            cfg!(feature = "simulated-voice-input")
        );
        #[cfg(feature = "simulated-voice-input")]
        for name in ["simulated-ul9", "simulated-ul9:1000:unverified:stepped"] {
            assert!(voice_input::profile(name).is_some(), "{name}");
            let name = name.replace("ul9", "satellite");
            assert!(voice_input::satellite_profile(&name).is_some(), "{name}");
            assert!(voice.contains(name.split(':').next().unwrap()));
        }
        assert_eq!(
            voice.contains("|ul9"),
            cfg!(all(feature = "satellite", opendot_ul9))
        );
        #[cfg(feature = "media-output")]
        {
            let values = meaning("--output").unwrap().0.strip_prefix("--output ");
            for name in values.unwrap().split('|') {
                assert!(named_output(name).is_ok(), "{name}");
            }
            assert_eq!(
                values.unwrap().contains("simulated-dl2"),
                cfg!(all(
                    feature = "announce",
                    any(
                        feature = "simulated-output",
                        not(feature = "speaker-output")
                    )
                ))
            );
            assert_eq!(
                values.unwrap().split('|').any(|name| name == "speaker"),
                cfg!(feature = "speaker-output")
            );
        }
        #[cfg(feature = "announce")]
        assert_eq!(
            meaning("--announce-source").unwrap().0.contains("https://"),
            cfg!(feature = "announce-https")
        );
        #[cfg(feature = "simulated-peripherals")]
        for chip in ["lp5036", "is31fl3246"] {
            assert!(meaning("--peripherals").unwrap().1.contains(chip));
            for rest in ["1", "255:set-is-muted", "20:set-is-unmuted"] {
                assert!(panel::profile(&format!("simulated-{chip}:{rest}")).is_some());
            }
            assert!(panel::profile(&format!("simulated-{chip}:0")).is_none());
        }
    }

    #[cfg(all(feature = "satellite", opendot_ul9))]
    #[test]
    fn the_satellite_voice_needs_the_key_and_takes_no_simulated_speech() {
        let mut pending: Pending = None;
        let plain = Options::default();
        let refused = choose("ul9", &plain, false, &mut pending).err().unwrap();
        assert_eq!(refused, "--voice ul9 needs --encryption-key-file");
        let speech = Options {
            speech: vec![PathBuf::from("speech.pcm")],
            ..Options::default()
        };
        let refused = choose("ul9", &speech, true, &mut pending).err().unwrap();
        assert_eq!(
            refused,
            "--simulated-speech cannot be used with --voice ul9"
        );
        assert!(pending.is_none());
    }

    #[test]
    fn no_build_opens_a_live_input() {
        for name in [
            "live",
            #[cfg(not(all(feature = "satellite", opendot_ul9)))]
            "ul9",
            "mic",
            "hw:0,0",
            "simulated",
            "simulated-ul9:live",
            "live-ul9",
            "/dev/snd/pcmC0D0c",
            "/dev/input/event0",
        ] {
            let refused = refusal(&["--voice", name]);
            assert!(refused.starts_with("unknown voice source"), "{refused}");
        }
    }

    #[cfg(not(feature = "simulated-peripherals"))]
    #[test]
    fn the_default_build_has_no_peripherals() {
        assert_eq!(
            refusal(&["--peripherals", "simulated-lp5036:20"]),
            "unknown option --peripherals"
        );
    }

    #[cfg(not(feature = "media-output"))]
    #[test]
    fn the_default_build_has_no_output() {
        assert_eq!(
            refusal(&["--output", "simulated"]),
            "unknown option --output"
        );
    }

    #[cfg(not(feature = "announce"))]
    #[test]
    fn a_build_without_the_feature_has_no_announcements() {
        for option in ["--announce-source", "--announce-capture"] {
            assert_eq!(refusal(&[option, "x"]), format!("unknown option {option}"));
        }
    }

    #[cfg(not(feature = "announce-https"))]
    #[test]
    fn a_build_without_the_feature_has_no_https() {
        for option in ["--announce-ca", "--announce-address"] {
            assert_eq!(refusal(&[option, "x"]), format!("unknown option {option}"));
        }
        #[cfg(feature = "announce")]
        assert_eq!(
            refusal(&["--announce-source", "https://192.0.2.1:8123/api/"]),
            "the announcement source must be http://LOOPBACK-IP:PORT/PATH/"
        );
    }

    #[cfg(all(
        feature = "announce-https",
        any(feature = "simulated-output", not(feature = "speaker-output"))
    ))]
    #[test]
    fn an_https_source_needs_a_ca_an_address_and_a_key() {
        let ca = env::temp_dir().join(format!("opendot-main-ca-{}", std::process::id()));
        fs::write(&ca, https_source::tests::authority_pem()).unwrap();
        let with_ca = ["--announce-ca", ca.to_str().unwrap()];
        let pin = ["--announce-address", "ha.example=192.0.2.1"];
        let named = ["--announce-source", "https://ha.example:8123/api/"];
        let pinned = ["--announce-source", "https://192.0.2.1:8123/api/"];
        let rest = [
            "--mac",
            "02:00:00:00:00:01",
            "--output",
            if cfg!(any(
                feature = "simulated-output",
                not(feature = "speaker-output")
            )) {
                "simulated"
            } else {
                "speaker"
            },
        ];
        let cases: [(&[&[&str]], &str); 8] = [
            (&[&pinned], "an https --announce-source needs --announce-ca"),
            (
                &[&with_ca],
                "--announce-ca and --announce-address need an https --announce-source",
            ),
            (
                &[&pin],
                "--announce-ca and --announce-address need an https --announce-source",
            ),
            (
                &[&named, &with_ca],
                "an announcement source with a name needs --announce-address",
            ),
            (
                &[&pinned, &with_ca, &pin],
                "--announce-address names no announcement source",
            ),
            (
                &[&named, &with_ca, &pin, &pin],
                "--announce-address gives one name twice",
            ),
            (
                &[&named, &with_ca, &with_ca, &pin],
                "--announce-ca can be given once",
            ),
            (&[&named, &with_ca, &pin, &rest], api::OUTPUT_NEEDS_KEY),
        ];
        for (args, expected) in cases {
            assert_eq!(refusal(&args.concat()), expected);
        }
        for source in [
            "http://192.0.2.1:8123/api/",
            "https://192.0.2.1:443/secret/",
        ] {
            let refused = refusal(&["--announce-source", source]);
            assert!(!refused.contains("192.0.2.1") && !refused.contains("secret"));
        }
        let missing = refusal(&[&pinned[..], &["--announce-ca", "/nowhere/secret"]].concat());
        assert_eq!(missing, "cannot read the CA file: entity not found");
        fs::remove_file(ca).unwrap();
    }

    #[cfg(feature = "announce")]
    #[test]
    fn announcements_need_an_approved_source_and_a_simulated_output() {
        let source = "http://127.0.0.1:8000/announce/";
        let refused = refusal(&["--announce-source", "http://example.com:80/token/"]);
        assert!(!refused.contains("example") && !refused.contains("token"));
        let device = ["--mac", "02:00:00:00:00:01"];
        assert_eq!(
            refusal(&[&device[..], &["--announce-source", source]].concat()),
            format!("--announce-source needs --output {OUTPUT_CHOICES}")
        );
        #[cfg(all(
            feature = "announce",
            any(feature = "simulated-output", not(feature = "speaker-output"))
        ))]
        assert_eq!(
            refusal(&[&device[..], &["--announce-capture", "/nowhere/x"]].concat()),
            "--announce-capture and --media-source need --announce-source"
        );
    }

    #[cfg(feature = "speaker-output")]
    #[test]
    fn the_speaker_output_needs_a_source_a_key_and_a_valid_ceiling() {
        let source = ["--announce-source", "http://127.0.0.1:8000/announce/"];
        let device = ["--mac", "02:00:00:00:00:01"];
        let speaker = ["--output", "speaker"];
        assert_eq!(
            refusal(&[&device[..], &speaker].concat()),
            "--output speaker needs --announce-source"
        );
        assert_eq!(
            refusal(&[&device[..], &speaker, &source].concat()),
            api::OUTPUT_NEEDS_KEY
        );
        assert_eq!(
            refusal(&[&device[..], &["--speaker-ceiling-dbfs", "-30"]].concat()),
            "--speaker-ceiling-dbfs needs --output speaker"
        );
        for bad in ["-11", "-61", "30", "0", "-30.5", "x", "", "+30"] {
            let refused = refusal(
                &[
                    &device[..],
                    &speaker,
                    &source,
                    &["--speaker-ceiling-dbfs", bad],
                ]
                .concat(),
            );
            assert_eq!(
                refused, "--speaker-ceiling-dbfs must be an integer from -60 to -12",
                "{bad:?}"
            );
        }
        assert_eq!(
            refusal(
                &[
                    &device[..],
                    &speaker,
                    &source,
                    &[
                        "--speaker-ceiling-dbfs",
                        "-30",
                        "--speaker-ceiling-dbfs",
                        "-30"
                    ],
                ]
                .concat()
            ),
            "--speaker-ceiling-dbfs can be given once"
        );
    }

    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output"))
    ))]
    #[test]
    fn a_media_source_needs_an_announce_source() {
        let device = ["--mac", "02:00:00:00:00:01"];
        let media = ["--media-source", "http://10.0.0.2:8095/media/"];
        assert_eq!(
            refusal(&[&device[..], &media].concat()),
            "--announce-capture and --media-source need --announce-source"
        );
        let source = ["--announce-source", "http://127.0.0.1:8000/announce/"];
        assert_eq!(
            refusal(&[&device[..], &media, &source].concat()),
            format!("--announce-source needs --output {OUTPUT_CHOICES}")
        );
        assert_eq!(
            refusal(&[&device[..], &media, &source, &["--output", "simulated"]].concat()),
            api::OUTPUT_NEEDS_KEY
        );
    }

    #[cfg(feature = "announce")]
    #[test]
    fn several_media_sources_are_paths_of_one_server() {
        let with = |sources: &[&str]| {
            let flags = sources.iter().flat_map(|url| ["--media-source", url]);
            refusal(&flags.collect::<Vec<_>>())
        };
        let flow = "http://10.0.0.2:8097/flow/";
        let single = "http://10.0.0.2:8097/single/";
        let source = "http://10.0.0.2:8097/source/";
        let fourth = "http://10.0.0.2:8097/more/";
        let complete = "--announce-capture and --media-source need --announce-source";
        let device = ["--mac", "02:00:00:00:00:01"];
        let four = [flow, single, source, fourth].map(|url| ["--media-source", url]);
        assert_eq!(refusal(&[&device[..], &four.concat()].concat()), complete);
        assert_eq!(
            with(&[flow, single, source, fourth, "http://10.0.0.2:8097/fifth/"]),
            "--media-source can be given at most 4 times"
        );
        let same_server = "every --media-source must name the same address and port";
        assert_eq!(with(&[flow, "http://10.0.0.3:8097/single/"]), same_server);
        assert_eq!(with(&[flow, "http://10.0.0.2:8098/single/"]), same_server);
        assert_eq!(
            with(&[flow, single, flow]),
            "every --media-source must name another path"
        );
        assert!(with(&[flow, "http://10.0.0.2:8097/"]).starts_with("the media source"));
        let long = "http://[fd00:0:0:0:0:0:0:2]:8097/flow/";
        let short = ["--media-source", "http://[fd00::2]:8097/single/"];
        let spelled = [&device[..], &["--media-source", long], &short].concat();
        assert_eq!(refusal(&spelled), complete);
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_media_source_must_be_a_private_address_and_is_never_echoed() {
        for url in [
            "http://127.0.0.1:8095/media/",
            "http://[::1]:8095/media/",
            "http://8.8.8.8:8095/media/",
            "http://169.254.169.254:80/media/",
            "http://100.64.0.2:8095/media/",
            "http://[2001:db8::2]:8095/media/",
            "http://secret-name.invalid:8095/media/",
            "http://10.0.0.2:8095/",
            "http://10.0.0.2:8095/media",
            "https://10.0.0.2:8095/media/",
        ] {
            let refused = refusal(&["--media-source", url]);
            assert!(refused.starts_with("the media source"), "{url}: {refused}");
            assert!(
                !refused.contains("8095")
                    && !refused.contains("secret")
                    && !refused.contains("10.0"),
                "{url}: {refused}"
            );
        }
    }

    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output"))
    ))]
    #[test]
    fn the_speaker_output_is_a_simulated_output_with_a_source() {
        assert_eq!(
            named_output("simulated-speaker").unwrap().1,
            OutputRoute::SoftwareSpeaker
        );
        let device = ["--mac", "02:00:00:00:00:01"];
        let args = ["--output", "simulated-speaker", "--announce-source"];
        let source = "http://127.0.0.1:8000/announce/";
        assert_eq!(
            refusal(&[&device[..], &args, &[source]].concat()),
            api::OUTPUT_NEEDS_KEY
        );
        let (description, _) = meaning("--output").unwrap();
        assert!(description.contains("simulated-speaker"));
    }

    #[cfg(not(feature = "announce"))]
    #[test]
    fn a_build_without_announcements_has_no_media_source() {
        for flag in ["--media-source", "--announce-source"] {
            assert_eq!(
                refusal(&[flag, "http://10.0.0.2:8095/media/"]),
                format!("unknown option {flag}")
            );
        }
        assert!(meaning("--media-source").is_none());
        let refused = refusal(&["--output", "simulated-speaker"]);
        if cfg!(feature = "simulated-output") {
            assert!(refused.starts_with("unknown output"), "{refused}");
        } else {
            assert_eq!(refused, "unknown option --output");
        }
    }

    #[cfg(feature = "announce")]
    #[test]
    fn loopback_output_requires_the_guest_build() {
        let options = meaning("--output").unwrap().0;
        assert_eq!(options.contains("aloop-dl2"), cfg!(opendot_aloop));
        #[cfg(not(opendot_aloop))]
        assert!(refusal(&["--output", "aloop-dl2"]).starts_with("unknown output"));
        #[cfg(opendot_aloop)]
        {
            let args = ["--mac", "02:00:00:00:00:01", "--output", "aloop-dl2"];
            let source = ["--announce-source", "http://127.0.0.1:8000/announce/"];
            assert!(refusal(&args).starts_with("aloop-dl2 needs"));
            assert!(
                refusal(&[&args[..], &source, &["--listen", "0.0.0.0:0"]].concat())
                    .starts_with("aloop-dl2 needs")
            );
            assert_eq!(
                refusal(&[&args[..], &source, &["--listen", "127.0.0.1:0"]].concat()),
                api::OUTPUT_NEEDS_KEY
            );
        }
    }

    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output"))
    ))]
    #[test]
    fn the_dl2_output_is_a_simulated_output_with_its_own_name() {
        let device = ["--mac", "02:00:00:00:00:01"];
        let args = ["--output", "simulated-dl2", "--announce-source"];
        let source = "http://127.0.0.1:8000/announce/";
        assert_eq!(
            refusal(&[&device[..], &args, &[source]].concat()),
            api::OUTPUT_NEEDS_KEY
        );
        let refused = refusal(&["--output", "simulated-dl3"]);
        assert_eq!(
            refused,
            format!("unknown output \"simulated-dl3\": use {OUTPUT_CHOICES}")
        );
    }

    #[cfg(all(
        feature = "announce",
        any(feature = "simulated-output", not(feature = "speaker-output"))
    ))]
    #[test]
    fn the_last_output_flag_decides_the_adaptation() {
        assert_eq!(named_output("simulated").unwrap().1, OutputRoute::Software);
        assert_eq!(
            named_output("simulated-dl2").unwrap().1,
            OutputRoute::SoftwareDl2
        );
        let named = ["simulated-dl2", "simulated", "simulated-dl2", "simulated"]
            .map(|name| named_output(name).unwrap().1 == OutputRoute::SoftwareDl2);
        assert_eq!(named, [true, false, true, false]);
        assert_eq!(
            named_output("simulated-dl3")
                .err()
                .expect("an unknown output is refused"),
            format!("unknown output \"simulated-dl3\": use {OUTPUT_CHOICES}")
        );
    }

    #[cfg(all(feature = "simulated-output", not(feature = "announce")))]
    #[test]
    fn a_build_without_announcements_has_no_dl2_output() {
        assert!(refusal(&["--output", "simulated-dl2"]).starts_with("unknown output"));
    }

    #[cfg(any(
        feature = "simulated-output",
        all(feature = "media-output", not(feature = "speaker-output"))
    ))]
    #[test]
    fn the_output_is_simulated_and_needs_a_key() {
        for name in ["", "live", "hw:0,0", "/dev/snd/pcmC0D0p", "simulated:1"] {
            let refused = refusal(&["--output", name]);
            assert!(refused.starts_with("unknown output"), "{refused}");
        }
        assert_eq!(
            refusal(&["--mac", "02:00:00:00:00:01", "--output", "simulated"]),
            "refusing --output without --encryption-key-file"
        );
    }

    #[cfg(feature = "simulated-peripherals")]
    #[test]
    fn peripherals_are_simulated_and_need_a_simulated_voice() {
        let refused = refusal(&["--peripherals", "lp5036:20"]);
        assert!(refused.starts_with("unknown peripherals"), "{refused}");
        assert_eq!(
            refusal(&[
                "--mac",
                "02:00:00:00:00:01",
                "--peripherals",
                "simulated-lp5036:20"
            ]),
            "--peripherals needs a simulated --voice"
        );
        let simulated = [
            "--mac",
            "02:00:00:00:00:01",
            "--voice",
            "synthetic",
            "--peripherals",
            "simulated-lp5036:20",
        ];
        assert_eq!(
            refusal(&simulated),
            "--peripherals needs --ring-history DIRECTORY"
        );
        let refused = refusal(&[&simulated[..], &["--ring-history", "/proc/self"]].concat());
        assert!(refused.contains("--ring-history /proc/self"), "{refused}");
        assert_eq!(
            refusal(&["--mac", "02:00:00:00:00:01", "--ring-history", "/dev/shm"]),
            "--ring-history needs --peripherals"
        );
    }
}
