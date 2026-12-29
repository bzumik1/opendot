use std::io::Write;
use std::process::{Command, Stdio};
use wake_word::{Frontend, quantize};

fn run(data: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_wake-word-bench"))
        .arg("features")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(data).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn reset_and_frame_edges() {
    let mut data = Vec::new();
    let mut expected = Vec::new();
    for n in [0_u32, 479, 480, 639, 640, 641, 3200, 480] {
        let samples: Vec<i16> = (0..n).map(|i| (i * 333) as i16).collect();
        data.extend(n.to_le_bytes());
        data.extend(samples.iter().flat_map(|x| x.to_le_bytes()));
        let mut frontend = Frontend::new();
        let mut rows = Vec::new();
        for sample in samples {
            if let Some(frame) = frontend.push(&mut &[sample][..]) {
                rows.extend(quantize(&frame).map(|q| q as u8));
            }
        }
        expected.extend(((rows.len() / 40) as u32).to_le_bytes());
        expected.extend(rows);
    }
    let output = run(&data);
    assert!(output.status.success());
    assert_eq!(output.stdout, expected);
}

#[test]
fn reject_truncated_or_oversized_input() {
    for data in [&[1, 0, 0][..], &[1, 0, 0, 0, 42], &[255; 4]] {
        assert!(!run(data).status.success());
    }
}
