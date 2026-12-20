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

fn digest(data: &[u8]) -> String {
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

fn tone() -> Vec<u8> {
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
    let mut child = agent(&format!("http://{}/announce/", source.addr))
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut opened = false;
    let addr = loop {
        let line = lines.next().expect("agent exited before serving").unwrap();
        eprintln!("{line}");
        opened |= line == "announce: ALSA Loopback DL2 in isolated guest";
        if let Some(prefix) = line.strip_suffix(" with Noise encryption") {
            break prefix.rsplit_once(" on ").unwrap().1.parse().unwrap();
        }
    };
    assert!(opened);
    std::fs::remove_file(key).unwrap();
    let capture = record();
    let client = crate::output::tests::play_clip(addr, source.addr, |_| {});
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
    let result = capture.join().unwrap();
    assert!(result.status.success());
    let (clip, _, _) = extract(&result.stdout);
    assert_eq!(
        digest(&clip),
        "a17e10fcf835e98caadd8ce85e930281c6994c779d6c09669ef6cb91bf5e5a01"
    );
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
    for sku in ["tlv320adc5140", "ak5704"] {
        let mut valid = args;
        valid[5] = sku;
        refuse("/agent-ul9", &valid, 1, "unverified microphone mute switch");
    }
    std::fs::remove_file(key).unwrap();
    refuse("/agent-ul9", &args, 1, "cannot read key file");
}
