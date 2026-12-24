use crate::{guest_guard as guard, loop_pcm as loopback};

use crate::alsa::{AlsaSink, Report, Reported};
use crate::dl2;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub(crate) fn digest(data: &[u8]) -> String {
    let mut child = Command::new("/usr/bin/sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(data).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    String::from_utf8(result.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned()
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn encrypted_media_reaches_loopback() {
    require_guest();
    let pcm = tone();
    let (clip, offset, trailing) = capture(&pcm, |_, _, _| {});
    assert_eq!(
        digest(&clip),
        "a17e10fcf835e98caadd8ce85e930281c6994c779d6c09669ef6cb91bf5e5a01"
    );
    println!(
        "encrypted media verified frames=96000 offset={} trailing={}",
        offset, trailing
    );
}

fn require_guest() {
    guard::require_marker().unwrap();
    guard::require_virtual(Path::new("/")).unwrap();
    loopback::guard().unwrap();
}

fn capture(
    pcm: &[u8],
    playing: impl FnOnce(&mut crate::api::tests::NoiseClient, &AtomicU64, &Mutex<Report>),
) -> (Vec<u8>, usize, usize) {
    require_guest();
    let frames = Arc::new(AtomicU64::default());
    let errno = Arc::new(Mutex::new(None));
    let report = Arc::new(Mutex::new(Report::default()));
    let device = loopback::Device::open(frames.clone(), errno.clone()).unwrap();
    let sink = Reported::new(
        AlsaSink::new(device, dl2::FORMAT, loopback::BUFFER as u32),
        report.clone(),
    );
    let capture = record();
    crate::output::tests::encrypted_playback(Box::new(sink), pcm, |client| {
        playing(client, &frames, &report)
    });
    assert_eq!(Arc::strong_count(&errno), 1);
    assert_eq!(
        std::fs::read_to_string("/proc/asound/card0/pcm0p/sub0/status")
            .unwrap()
            .trim(),
        "closed"
    );
    let result = capture.join().unwrap();
    assert!(result.status.success());
    assert_eq!(frames.load(Ordering::SeqCst), 96000);
    assert_eq!(*report.lock().unwrap(), Report::default());
    assert_eq!(*errno.lock().unwrap(), None);
    extract(&result.stdout)
}

fn record() -> thread::JoinHandle<std::process::Output> {
    let recorder = Command::new("/usr/bin/arecord")
        .args([
            "-q",
            "--fatal-errors",
            "-D",
            "hw:0,1",
            "-t",
            "raw",
            "-f",
            "S16_LE",
            "-c",
            "2",
            "-r",
            "96000",
            "--period-size=960",
            "--buffer-size=30720",
            "-d",
            "3",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let capture = thread::spawn(move || recorder.wait_with_output().unwrap());
    let deadline = Instant::now() + Duration::from_secs(2);
    while !std::fs::read_to_string("/proc/asound/card0/pcm1c/sub0/status")
        .unwrap()
        .contains("RUNNING")
    {
        assert!(
            Instant::now() < deadline && !capture.is_finished(),
            "capture did not start"
        );
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(80));
    capture
}

fn extract(data: &[u8]) -> (Vec<u8>, usize, usize) {
    assert_eq!(data.len(), 3 * 384000);
    let offset = data
        .as_chunks::<4>()
        .0
        .iter()
        .position(|f| *f != [0; 4])
        .unwrap()
        * 4;
    assert!(offset >= 3840 && offset + 384000 + 3840 <= data.len());
    let (clip, tail) = data[offset..].split_at(384000);
    assert!(tail.iter().all(|v| *v == 0));
    (clip.to_vec(), offset / 4, tail.len() / 4)
}

fn position() -> (usize, usize) {
    let status = std::fs::read_to_string("/proc/asound/card0/pcm0p/sub0/status").unwrap();
    assert!(status.contains("RUNNING"), "{status}");
    pointers(&status)
}

fn pointers(status: &str) -> (usize, usize) {
    let field = |key| {
        status
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                (name.trim() == key).then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap()
    };
    (field("hw_ptr"), field("appl_ptr"))
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn encrypted_live_levels() {
    let pcm = 12000i16.to_le_bytes().repeat(48000);
    let mut before = (0, 0);
    let mut after = (0, 0);
    let (clip, _, _) = capture(&pcm, |client, frames, report| {
        let deadline = Instant::now() + Duration::from_secs(3);
        for (at, percent, muted) in [(19200, 25, false), (43200, 25, true), (67200, 100, false)] {
            while frames.load(Ordering::SeqCst) < at {
                assert_eq!(*report.lock().unwrap(), Report::default());
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            if muted {
                let params =
                    std::fs::read_to_string("/proc/asound/card0/pcm0p/sub0/hw_params").unwrap();
                let buffer = format!("buffer_size: {}", loopback::BUFFER);
                assert!(params.lines().any(|line| line.trim() == buffer), "{params}");
                before = position();
            }
            crate::output::tests::set_live(client, percent, muted);
            if muted {
                after = position();
            }
        }
    });
    let samples: Vec<_> = clip
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[a, b, c, d]| {
            assert_eq!([a, b], [c, d]);
            i16::from_le_bytes([a, b])
        })
        .collect();
    for (range, expected) in [
        (64..19200, 12000),
        (30000..43200, 3000),
        (54000..67200, 0),
        (78000..95936, 12000),
    ] {
        for i in range {
            assert_eq!(samples[i], expected, "frame {i}");
        }
    }
    let silence = samples.iter().position(|v| *v == 0).unwrap();
    let resume = silence + samples[silence..].iter().position(|v| *v != 0).unwrap();
    assert!((before.1..=54000).contains(&silence));
    assert!((67200..78000).contains(&resume));
    assert!(silence <= after.1 + loopback::PERIOD as usize);
    assert!(samples[30000..silence].iter().all(|v| *v == 3000));
    for ramp in [&samples[19200..30000], &samples[resume..78000]] {
        let middle = ramp.iter().filter(|v| (4000..11000).contains(*v)).count();
        assert!((1050..1550).contains(&middle), "ramp middle {middle}");
    }
    assert!(before.0 <= after.0 && before.1 <= after.1);
    println!(
        "live levels verified frames=96000 buffer={} hw={} app={} ack_hw={} ack_app={} silence={silence} resume={resume} lag={}",
        loopback::BUFFER,
        before.0,
        before.1,
        after.0,
        after.1,
        silence - before.0
    );
}

#[cfg(feature = "simulated-voice-input")]
#[path = "ul9.rs"]
mod ul9;
#[cfg(feature = "simulated-voice-input")]
pub(crate) use ul9::roundtrip as ul9_roundtrip;
#[cfg(feature = "simulated-voice-input")]
pub(crate) use ul9::{Interruption, stream as ul9_stream};
#[cfg(feature = "simulated-voice-input")]
pub(crate) use ul9::{monotonic, timed_stream};

pub(crate) fn tone() -> Vec<u8> {
    let pcm: Vec<u8> = (0..48000)
        .flat_map(|i| {
            let phase = std::f64::consts::TAU * 550.0 * f64::from(i) / 48000.0;
            ((6000.0 * phase.sin()).round() as i16).to_le_bytes()
        })
        .collect();
    assert_eq!(
        digest(&pcm),
        "7108f7754951666b53489cab3945a9ed22124b8cd767294afafd2410dac8f2cb"
    );
    pcm
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn agent_cli_playback() {
    let data = agent_cli(None, |_, _, _| {});
    let (clip, _, _) = extract(&data);
    assert_eq!(
        digest(&clip),
        "a17e10fcf835e98caadd8ce85e930281c6994c779d6c09669ef6cb91bf5e5a01"
    );
}

type Logs = std::sync::mpsc::Receiver<String>;

fn log_line(logs: &Logs) -> String {
    logs.recv_timeout(Duration::from_secs(5))
        .expect("agent log")
}

fn agent_cli(
    voice: Option<&str>,
    playing: impl FnOnce(std::net::SocketAddr, &mut std::process::Child, &Logs),
) -> Vec<u8> {
    agent_session(voice, &[], |addr, source, child, logs| {
        crate::output::tests::play_clip(addr, source, voice.is_some(), |_| {
            playing(addr, child, logs)
        })
    })
}

fn agent_session(
    voice: Option<&str>,
    extra: &[&str],
    session: impl FnOnce(
        std::net::SocketAddr,
        std::net::SocketAddr,
        &mut std::process::Child,
        &Logs,
    ) -> crate::api::tests::NoiseClient,
) -> Vec<u8> {
    use std::{
        io::{BufRead, BufReader},
        os::unix::fs::OpenOptionsExt,
    };
    require_guest();
    let mac = "02:00:00:00:00:01";
    let key = "/tmp/aloop-key";
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(key)
        .unwrap();
    writeln!(file, "{mac} {}", crate::api::tests::KEY).unwrap();
    drop(file);
    let agent = |url: &str| {
        let mut cmd = Command::new("/opendot-agent");
        cmd.args([
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--mac",
            mac,
            "--encryption-key-file",
            key,
            "--output",
            "aloop-dl2",
            "--announce-source",
            url,
        ]);
        cmd
    };
    let refused = agent("http://127.0.0.1:8000/announce/")
        .env("ALSA_CONFIG_PATH", "/dev/null")
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    assert!(
        String::from_utf8(refused.stderr)
            .unwrap()
            .contains("ALSA_CONFIG_PATH is set")
    );
    assert_eq!(
        std::fs::read_to_string("/proc/asound/card0/pcm0p/sub0/status")
            .unwrap()
            .trim(),
        "closed"
    );
    let pcm = tone();
    let mut wav = crate::wav::tests::header(48000, 1, Some(pcm.len() as u32));
    wav.extend_from_slice(&pcm);
    let source = crate::http_source::tests::serve(move |mut stream| {
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        stream.write_all(&wav).unwrap();
    });
    let mut cmd = agent(&format!("http://{}/announce/", source.addr));
    cmd.args(extra);
    if let Some(profile) = voice {
        cmd.args(["--voice", profile]).stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
    let lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let (send, logs) = std::sync::mpsc::channel();
    let reader = thread::spawn(move || {
        for line in lines {
            let line = line.unwrap();
            eprintln!("{line}");
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let mut opened = false;
    let mut ready = false;
    let addr = loop {
        let line = log_line(&logs);
        ready |= line.starts_with("input: open at frame ");
        opened |= line == "announce: ALSA Loopback DL2 in isolated guest";
        if let Some(prefix) = line.strip_suffix(" with Noise encryption") {
            break prefix.rsplit_once(" on ").unwrap().1.parse().unwrap();
        }
    };
    assert!(opened);
    if voice.is_some() && !ready {
        while !log_line(&logs).starts_with("input: open at frame ") {}
    }
    std::fs::remove_file(key).unwrap();
    let capture = record();
    let client = session(addr, source.addr, &mut child, &logs);
    assert!(
        source
            .handle
            .join()
            .unwrap()
            .unwrap()
            .starts_with("GET /announce/x.wav HTTP/1.1\r\n")
    );
    drop(client);
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    assert!(child.wait().unwrap().success());
    reader.join().unwrap();
    let result = capture.join().unwrap();
    assert!(result.status.success());
    result.stdout
}

#[cfg(feature = "simulated-voice-input")]
#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn agent_cli_voice_handoff() {
    use crate::voice::{
        AUDIO, FRAME_BYTES, RUN_REQUEST,
        tests::{accept, audio, connect, end_run, expect_silence, subscribe},
    };
    let data = agent_cli(Some("simulated-ul9:stepped"), |addr, child, logs| {
        let mut voice = connect(addr);
        subscribe(&mut voice, 4);
        let input = child.stdin.as_mut().unwrap();
        let status = || std::fs::read_to_string("/proc/asound/card0/pcm0p/sub0/status").unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let now = status();
            if now.contains("RUNNING") && pointers(&now).0 >= CUE_FRAMES + 9600 {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        writeln!(input, "start 100").unwrap();
        accept(&mut voice);
        let stopped = status();
        assert!(stopped.contains("SETUP"), "{stopped}");
        let check = |payload: &[u8]| {
            let frame = audio(payload).expect("voice data");
            assert_eq!(frame.len(), FRAME_BYTES);
            assert!(frame.iter().any(|b| *b != 0));
        };
        for _ in 0..3 {
            check(&voice.expect(AUDIO));
        }
        writeln!(input, "press 0").unwrap();
        let mut sent = 3;
        loop {
            let (kind, payload) = voice.receive().unwrap();
            if kind == RUN_REQUEST {
                assert!(payload.is_empty());
                break;
            }
            assert_eq!(kind, AUDIO);
            check(&payload);
            sent += 1;
            assert!(sent < 100);
        }
        end_run(&mut voice);
        expect_silence(&mut voice);
        writeln!(input, "start 3").unwrap();
        let mut interrupted = false;
        let mut requested = false;
        loop {
            let line = log_line(logs);
            interrupted |= line.contains("interrupted by the voice input");
            if line == "voice: run 1 requested" {
                assert!(interrupted);
                requested = true;
            }
            if line == "voice: refused, muted" {
                break;
            }
        }
        assert!(requested);
        expect_silence(&mut voice);
        writeln!(input, "release").unwrap();
        while !log_line(logs).starts_with("input: open at frame ") {}
        writeln!(input, "start 3").unwrap();
        accept(&mut voice);
        for _ in 0..3 {
            check(&voice.expect(AUDIO));
        }
        assert_eq!(voice.expect(AUDIO), [0x10, 1]);
        end_run(&mut voice);
        expect_silence(&mut voice);
    });
    let frames = data.as_chunks::<4>().0;
    let start = frames.iter().position(|f| *f != [0; 4]).unwrap();
    let (cue, tone) = frames[start..].split_at(CUE_FRAMES);
    let peak = cue
        .iter()
        .map(|&[a, b, c, d]| {
            assert_eq!([a, b], [c, d]);
            i16::from_le_bytes([a, b]).unsigned_abs()
        })
        .max()
        .unwrap();
    assert!((8000..=8192).contains(&peak), "cue peak {peak}");
    let gap = tone.iter().position(|f| *f != [0; 4]).unwrap();
    assert!((1..48000).contains(&gap), "gap {gap} after the cue");
    assert_eq!(data.len(), 3 * 384000);
    check_interrupted(tone);
}

#[cfg(feature = "simulated-voice-input")]
const CUE_FRAMES: usize = 15360;

#[cfg(feature = "simulated-voice-input")]
fn check_interrupted(frames: &[[u8; 4]]) {
    let first = frames.iter().position(|f| *f != [0; 4]).unwrap();
    let last = frames.iter().rposition(|f| *f != [0; 4]).unwrap();
    assert!((4800..96000).contains(&(last - first + 1)));
    assert!(frames.len() - last > 96000);
    for (i, &[a, b, c, d]) in frames[first..=last].iter().enumerate() {
        assert_eq!([a, b], [c, d]);
        if (64..4800).contains(&i) {
            let phase = std::f64::consts::TAU * 550.0 * i as f64 / 96000.0;
            let sample = f64::from(i16::from_le_bytes([a, b]));
            assert!(
                (sample - 6000.0 * phase.sin()).abs() < 4.0,
                "frame {i} sample {sample}"
            );
        }
    }
    println!("interrupted playback first={first} last={last}");
}

#[cfg(feature = "simulated-voice-input")]
#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn agent_cli_voice_answer() {
    voice_answer(false);
}

#[cfg(feature = "simulated-voice-input")]
#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn agent_cli_voice_reconnect() {
    voice_answer(true);
}

#[cfg(feature = "simulated-voice-input")]
fn voice_answer(reconnect: bool) {
    use crate::voice::{
        AUDIO, FRAME_BYTES, RESPONSE_FINISHED,
        tests::{accept, audio, connect, end_run, expect_silence, subscribe, tts_answer},
    };
    let wake_args = [
        "--wake-word",
        "/okay_nabu.tflite",
        "--simulated-speech",
        "/word.pcm",
    ];
    let data = agent_session(
        Some("simulated-ul9:stepped"),
        if reconnect { &wake_args } else { &[] },
        |addr, source, child, logs| {
            let mut voice = connect(addr);
            subscribe(&mut voice, 4);
            let input = child.stdin.as_mut().unwrap();
            writeln!(input, "output volume 100").unwrap();
            let ask = |client: &mut crate::api::tests::NoiseClient,
                       input: &mut std::process::ChildStdin| {
                writeln!(input, "start 3").unwrap();
                accept(client);
                for _ in 0..3 {
                    let frame = audio(&client.expect(AUDIO)).unwrap();
                    assert_eq!(frame.len(), FRAME_BYTES);
                    assert!(frame.iter().any(|b| *b != 0));
                }
                assert_eq!(client.expect(AUDIO), [0x10, 1]);
            };
            ask(&mut voice, input);
            tts_answer(&mut voice, &format!("http://{source}/announce/x.wav"));
            let status =
                || std::fs::read_to_string("/proc/asound/card0/pcm0p/sub0/status").unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !status().contains("RUNNING") {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            expect_silence(&mut voice);
            assert!(position().0 > 0);
            if reconnect {
                drop(voice);
                while !log_line(logs).starts_with("voice: client gone,") {}
                let deadline = Instant::now() + Duration::from_secs(2);
                while !status().contains("SETUP") {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(2));
                }
                voice = connect(addr);
                subscribe(&mut voice, 4);
                expect_silence(&mut voice);
                wake_after_reconnect(&mut voice, input, logs);
                drop(voice);
                let mut opened = false;
                loop {
                    let line = log_line(logs);
                    opened |= line.starts_with("input: open at frame ");
                    if line.starts_with("voice: client gone,") {
                        break;
                    }
                }
                voice = connect(addr);
                subscribe(&mut voice, 4);
                if !opened {
                    while !log_line(logs).starts_with("input: open at frame ") {}
                }
                writeln!(input, "start 3").unwrap();
                loop {
                    let line = log_line(logs);
                    assert!(!line.ends_with(" requested"));
                    if line.starts_with("voice: refused,") {
                        assert_eq!(line, "voice: refused, waiting for the previous pipeline");
                        break;
                    }
                }
                expect_silence(&mut voice);
                end_run(&mut voice);
                crate::voice::tests::sync(&mut voice);
                expect_silence(&mut voice);
            } else {
                assert_eq!(voice.expect(RESPONSE_FINISHED), [8, 1]);
            }
            let stopped = status();
            assert!(stopped.contains("SETUP"), "{stopped}");
            ask(&mut voice, input);
            end_run(&mut voice);
            expect_silence(&mut voice);
            voice
        },
    );
    if reconnect {
        assert_eq!(data.len(), 3 * 384000);
        return check_interrupted(data.as_chunks::<4>().0);
    }
    let (clip, _, _) = extract(&data);
    assert_eq!(
        digest(&clip),
        "a17e10fcf835e98caadd8ce85e930281c6994c779d6c09669ef6cb91bf5e5a01"
    );
}

#[cfg(feature = "simulated-voice-input")]
fn wake_after_reconnect(
    voice: &mut crate::api::tests::NoiseClient,
    input: &mut std::process::ChildStdin,
    logs: &Logs,
) {
    use crate::{
        proto::Message,
        voice::{AUDIO, FRAME_BYTES, RUN_REQUEST, RUN_RESPONSE, tests::audio},
    };
    thread::sleep(Duration::from_millis(1600));
    writeln!(input, "say 1").unwrap();
    let settings = Message::default().float(3, 1.0).into_bytes();
    let request = Message::default()
        .bool(1, true)
        .uint(3, 1)
        .bytes(4, &settings)
        .string(5, "Okay Nabu")
        .into_bytes();
    assert_eq!(voice.expect(RUN_REQUEST), request);
    while !log_line(logs).starts_with("wake: heard ") {}
    voice.send(RUN_RESPONSE as u16, &[]);
    for _ in 0..3 {
        assert_eq!(audio(&voice.expect(AUDIO)).unwrap().len(), FRAME_BYTES);
    }
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn agent_ul9_admission() {
    use std::os::unix::fs::OpenOptionsExt;
    require_guest();
    let mac = "02:00:00:00:00:01";
    let key = "/tmp/ul9-key";
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(key)
        .unwrap();
    writeln!(file, "{mac} {}", crate::api::tests::KEY).unwrap();
    drop(file);
    let args = [
        "serve-ul9",
        "127.0.0.1:0",
        mac,
        key,
        "/okay_nabu.tflite",
        "tlv320adc5140",
        "0",
        "/dev/input/event0",
        "/sys/bus/i2c/devices/0-0008",
    ];
    let refuse = |binary: &str, args: &[&str], code, why: &str| {
        let output = Command::new(binary)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code));
        assert!(output.stdout.is_empty());
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(!message.contains(crate::api::tests::KEY));
        assert!(!message.contains("serving encrypted Assist"));
        assert!(message.contains(why), "expected {why}");
    };
    refuse("/opendot-agent", &args, 2, "Usage:");
    for (field, bad) in [
        (5, "tlv"),
        (6, "3"),
        (6, "01"),
        (7, "/dev/input/event00"),
        (8, "/sys/bus/i2c/devices/0-0009"),
    ] {
        let mut changed = args;
        changed[field] = bad;
        refuse("/agent-ul9", &changed, 1, "Usage: opendot-agent serve-ul9");
    }
    for binary in ["/agent-ul9", "/agent-ul9-ring"] {
        for sku in ["tlv320adc5140", "ak5704"] {
            let mut valid = args;
            valid[5] = sku;
            refuse(binary, &valid, 1, "unverified microphone mute switch");
        }
    }
    std::fs::remove_file(key).unwrap();
    refuse("/agent-ul9", &args, 1, "cannot read key file");
}
