#[path = "guard.rs"]
mod guard;
#[path = "../../loopback-pcm.rs"]
#[allow(dead_code)]
mod loopback;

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
    guard::require_marker().unwrap();
    guard::require_virtual(Path::new("/")).unwrap();
    loopback::guard().unwrap();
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
    let frames = Arc::new(AtomicU64::default());
    let errno = Arc::new(Mutex::new(None));
    let report = Arc::new(Mutex::new(Report::default()));
    let device = loopback::Device::open(frames.clone(), errno.clone()).unwrap();
    let sink = Reported::new(
        AlsaSink::new(device, dl2::FORMAT, loopback::BUFFER as u32),
        report.clone(),
    );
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
            "--buffer-size=7680",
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
    crate::output::tests::encrypted_playback(Box::new(sink), &pcm, || {});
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
    let data = &result.stdout;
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
    assert_eq!(
        digest(clip),
        "a17e10fcf835e98caadd8ce85e930281c6994c779d6c09669ef6cb91bf5e5a01"
    );
    println!(
        "encrypted media verified frames=96000 offset={} trailing={}",
        offset / 4,
        tail.len() / 4
    );
}
