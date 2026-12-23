use opendot_speaker_dsp::{Ceiling, Engine, Layout, Rate, Refusal, Start, Tuning, checksum_line};
use std::{hint::black_box, time::Instant};

const BLOCK_FRAMES: usize = 960;

fn largest_profile() -> Vec<u8> {
    let mut body =
        String::from("opendot-speaker-profile 1\namplifier max98396\nsource measured\nstep 100\n");
    for n in 1..=32 {
        body.push_str(&format!("peak {} -1.3 2\n", 400 * n));
    }
    let seal = checksum_line(&body);
    (body + &seal).into_bytes()
}

fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let [profile, rate, channels, blocks] = words[..] else {
        panic!("bench flat|full 48000|96000 1|2 BLOCKS");
    };
    let rate = Rate::ALL
        .into_iter()
        .find(|known| known.hz().to_string() == rate)
        .expect("a known rate");
    let layout = [Layout::Mono, Layout::Stereo]
        .into_iter()
        .find(|layout| layout.channels().to_string() == channels)
        .expect("one or two channels");
    let blocks: usize = blocks.parse().expect("a number of blocks");
    let bytes = match profile {
        "flat" => Err(Refusal::Missing),
        _ => Ok(largest_profile()),
    };
    let tuning = Tuning::load(bytes, rate);
    assert_eq!(tuning.outcome().is_ok(), profile != "flat");
    let mut engine = Engine::new(tuning, Ceiling::new(-12).expect("a known ceiling"));
    let now = Instant::now();
    engine.set_temperature(Some(25.0), now);
    engine.begin(
        Start {
            percent: 100,
            muted: false,
            bypass: false,
        },
        now,
    );
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut input = vec![0_u8; 2 * BLOCK_FRAMES * layout.channels()];
    for sample in input.as_chunks_mut::<2>().0 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        *sample = [(seed >> 32) as u8, (seed >> 40) as u8];
    }
    let mut pcm = input.clone();
    let mut slowest = 0.0_f64;
    let start = Instant::now();
    for _ in 0..blocks {
        pcm.copy_from_slice(&input);
        let block = Instant::now();
        engine
            .process_s16le(black_box(&mut pcm), layout, now)
            .expect("a sound block");
        slowest = slowest.max(block.elapsed().as_secs_f64());
    }
    let seconds = start.elapsed().as_secs_f64();
    black_box(&pcm);
    let frames = (blocks * BLOCK_FRAMES) as f64;
    println!(
        "{profile} {} Hz {channels} ch: {:.1} ns per frame, {:.3} % of real time, slowest block {:.3} ms of {:.1} ms",
        rate.hz(),
        seconds / frames * 1e9,
        seconds / frames * rate.hz() * 100.0,
        slowest * 1e3,
        BLOCK_FRAMES as f64 / rate.hz() * 1e3,
    );
}
