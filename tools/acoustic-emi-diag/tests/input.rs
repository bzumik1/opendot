mod common;

use acoustic_emi_diag::input::{Capture, Format, Layout};
use common::*;

const RATE: u32 = 8_000;
const FORMATS: [Format; 5] = [
    Format::S16,
    Format::S24Packed,
    Format::S24,
    Format::S32,
    Format::Float,
];

fn raw(format: Format, channels: u16) -> Option<Layout> {
    Some(Layout {
        format,
        rate: RATE,
        channels,
    })
}

#[track_caller]
fn refused(bytes: &[u8], layout: Option<Layout>, why: &str) {
    let folder = Folder::new();
    let path = folder.file("capture", bytes);
    let error = Capture::open(&path, layout)
        .and_then(|capture| capture.channel(0))
        .unwrap_err()
        .to_string();
    assert!(error.contains(why), "{error}");
}

fn quiet() -> Vec<Vec<f64>> {
    vec![noise(RATE, 2.0, -40.0, 1)]
}

#[test]
fn every_format_reads_the_same_samples() {
    let folder = Folder::new();
    let channels = [
        noise(RATE, 2.0, -20.0, 1),
        sine(RATE, 2.0, 440.0, -6.0),
        vec![-1.0; 16_000],
    ];
    for format in FORMATS {
        let step = if format == Format::S16 {
            1.0 / 32_768.0
        } else {
            1.0 / 8_388_608.0
        };
        let mut files = vec![(
            folder.file("raw", interleave(format, &channels)),
            raw(format, 3),
        )];
        if format != Format::S24 {
            files.push((folder.file("wav", wav(format, RATE, &channels)), None));
        }
        for (path, layout) in files {
            let capture = Capture::open(&path, layout).unwrap();
            assert_eq!(
                (capture.layout, capture.frames),
                (raw(format, 3).unwrap(), 16_000)
            );
            for (number, expected) in channels.iter().enumerate() {
                let samples = capture.channel(number as u16).unwrap();
                assert_eq!(samples.len(), expected.len());
                for (sample, expected) in samples.iter().zip(expected) {
                    near(*sample, *expected, 0.51 * step);
                }
            }
            assert!(capture.channel(3).is_err());
        }
    }
}

#[test]
fn the_top_byte_of_s24_le_is_ignored() {
    let folder = Folder::new();
    let mut bytes = interleave(Format::S24, &[vec![-0.5; 16_000]]);
    bytes
        .iter_mut()
        .skip(3)
        .step_by(4)
        .for_each(|top| *top = 0xff);
    let path = folder.file("raw", bytes);
    let capture = Capture::open(&path, raw(Format::S24, 1)).unwrap();
    assert!(capture.channel(0).unwrap().iter().all(|x| *x == -0.5));
}

#[test]
fn extensible_and_extra_chunks_are_read() {
    let folder = Folder::new();
    let mut content = format_chunk(0xfffe, 24, RATE, 1);
    content.extend([22, 0, 24, 0, 0, 0, 0, 0, 1, 0]);
    content.extend([0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
    let data = interleave(Format::S24Packed, &quiet());
    let bytes = riff(&[
        chunk(b"LIST", b"odd"),
        chunk(b"fmt ", &content),
        chunk(b"fact", &[0; 4]),
        chunk(b"data", &data),
        chunk(b"LIST", b"after"),
    ]);
    let capture = Capture::open(&folder.file("wav", bytes), None).unwrap();
    assert_eq!(capture.layout.format, Format::S24Packed);
    near(capture.channel(0).unwrap()[7], quiet()[0][7], 1e-6);

    content[30] = 1;
    let bytes = riff(&[chunk(b"fmt ", &content), chunk(b"data", &data)]);
    refused(&bytes, None, "not 16, 24 or 32 bit");
}

#[test]
fn lengths_and_layouts_have_limits() {
    let sample = |count: usize| vec![0; count * 2];
    refused(&sample(15_999), raw(Format::S16, 1), "shorter than 2 s");
    refused(&sample(960_001), raw(Format::S16, 1), "longer than 120 s");
    refused(&[0; 32_001], raw(Format::S16, 1), "inside a frame");
    refused(&sample(16_000), raw(Format::S16, 0), "number of channels");
    refused(&sample(16_000), raw(Format::S16, 17), "number of channels");
    for rate in [0, 7_999, 192_001, u32::MAX] {
        let layout = Layout {
            format: Format::S16,
            rate,
            channels: 1,
        };
        refused(&sample(16_000), Some(layout), "rate");
    }
    refused(b"", None, "too early");
    refused(b"", raw(Format::S16, 1), "shorter than 2 s");
    let folder = Folder::new();
    for count in [16_000, 960_000] {
        let path = folder.file("raw", sample(count));
        assert!(Capture::open(&path, raw(Format::S16, 1)).is_ok());
    }
    let error = Capture::open(&folder.0, None).unwrap_err().to_string();
    assert!(error.contains("not a regular file"));
    let error = Capture::open(&folder.0.join("secret-name"), None).unwrap_err();
    assert!(!error.to_string().contains("secret-name"));
}

#[test]
fn wrong_wav_files_are_refused() {
    let data = chunk(b"data", &interleave(Format::S16, &quiet()));
    let header = |tag, bits, rate, channels| {
        riff(&[
            chunk(b"fmt ", &format_chunk(tag, bits, rate, channels)),
            data.clone(),
        ])
    };
    refused(&header(1, 8, RATE, 1), None, "not 16, 24 or 32 bit");
    refused(&header(3, 64, RATE, 1), None, "not 16, 24 or 32 bit");
    refused(&header(7, 16, RATE, 1), None, "not 16, 24 or 32 bit");
    refused(&header(1, 16, 0, 1), None, "rate");
    refused(&header(1, 16, RATE, 0), None, "number of channels");
    refused(&header(1, 16, RATE, 40_000), None, "number of channels");
    refused(b"RIFX\0\0\0\0WAVE", None, "not a WAV file");
    refused(
        &riff(std::slice::from_ref(&data)),
        None,
        "data before its format",
    );

    let format = chunk(b"fmt ", &format_chunk(1, 16, RATE, 1));
    refused(
        &riff(&[format.clone(), format.clone(), data.clone()]),
        None,
        "two format chunks",
    );
    refused(&riff(&[chunk(b"fmt ", &[0; 15])]), None, "wrong size");
    refused(&riff(&[chunk(b"fmt ", &[0; 1025])]), None, "wrong size");
    refused(&riff(std::slice::from_ref(&format)), None, "too early");
    let mut many = vec![format];
    many.extend(vec![chunk(b"LIST", b""); 64]);
    many.push(data.clone());
    refused(&riff(&many), None, "too many chunks");

    let mut wrong_frame = header(1, 16, RATE, 1);
    wrong_frame[32] = 4;
    refused(&wrong_frame, None, "frame size");
}

#[test]
fn floats_must_be_sane() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 16.5] {
        let mut bytes = interleave(Format::Float, &quiet());
        bytes[400..404].copy_from_slice(&bad.to_le_bytes());
        refused(&bytes, raw(Format::Float, 1), "not a sane number");
    }
}

#[test]
fn a_truncated_wav_is_always_refused() {
    let bytes = wav(Format::S16, RATE, &quiet());
    for length in (0..64).chain([bytes.len() / 2, bytes.len() - 1]) {
        refused(&bytes[..length], None, "");
    }
}

#[test]
fn damaged_headers_never_panic() {
    let folder = Folder::new();
    let good = wav(Format::S16, RATE, &quiet());
    let mut random = Random(2);
    let mut opened = 0;
    for _ in 0..3_000 {
        let mut bytes = good.clone();
        for _ in 0..=random.below(3) {
            bytes[random.below(44)] = random.next() as u8;
        }
        let path = folder.file("wav", &bytes);
        if let Ok(capture) = Capture::open(&path, None) {
            let samples = capture.channel(0).unwrap();
            assert_eq!(samples.len() as u64, capture.frames);
            opened += 1;
        }
    }
    assert!(opened > 0);
}

#[test]
fn a_capture_that_shrinks_is_an_error() {
    let folder = Folder::new();
    let bytes = interleave(Format::S16, &quiet());
    let path = folder.file("raw", &bytes);
    let capture = Capture::open(&path, raw(Format::S16, 1)).unwrap();
    folder.file("raw", &bytes[..1000]);
    assert!(capture.channel(0).is_err());
}
