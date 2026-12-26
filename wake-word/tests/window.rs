mod synthetic;

use std::{env, fs, path::PathBuf, time::Instant};

use synthetic::{FEATURES, Graph, INT8, Value, encode, held, steps, whole};
use wake_word::{CHANNELS, Stream, Window};

const SEEDS: &str = "OPENDOT_WAKE_WORD_SEEDS";

fn seeds() -> PathBuf {
    env::var_os(SEEDS).expect(SEEDS).into()
}

fn golden(name: &str) -> (Vec<u8>, Vec<Vec<i8>>, Vec<u8>) {
    let read = |end: &str| fs::read(seeds().join(format!("{name}.{end}"))).unwrap();
    let scores = read("scores.u8");
    let windows = read("windows.i8");
    let windows: Vec<i8> = windows.iter().map(|&value| value as i8).collect();
    let size = windows.len() / scores.len();
    let windows = windows.chunks_exact(size).map(<[i8]>::to_vec).collect();
    (read("tflite"), windows, scores)
}

fn frames(values: &[i8]) -> impl Iterator<Item = &[i8; CHANNELS]> {
    values.as_chunks().0.iter()
}

#[test]
#[ignore = "needs OPENDOT_WAKE_WORD_SEEDS"]
fn whole_windows_equal_the_reference() {
    for name in ["T", "T-L", "V"] {
        let (data, windows, scores) = golden(name);
        let mut model = Window::parse(&data).unwrap();
        let start = Instant::now();
        for (at, (window, score)) in windows.iter().zip(&scores).enumerate() {
            model.input().copy_from_slice(window);
            assert_eq!(model.run(), *score, "{name} {at}");
        }
        let spent = start.elapsed() / windows.len() as u32;
        let (cost, memory) = (model.multiplications(), model.memory());
        println!("{name}: {cost} multiplications, {memory} bytes, {spent:?}");
    }
}

#[test]
#[ignore = "needs OPENDOT_WAKE_WORD_SEEDS"]
fn steps_equal_the_reference() {
    for name in ["T", "T-L"] {
        let (data, windows, scores) = golden(name);
        let mut model = Stream::parse(&data).unwrap();
        let hop = model.hop() * CHANNELS;
        assert_eq!(hop, 160);
        let mut last: Option<&Vec<i8>> = None;
        let mut joined = [0; 3];
        for (at, (window, score)) in windows.iter().zip(&scores).enumerate() {
            let old = window.len() - hop;
            let mut skip = 0;
            let feed = if last.is_some_and(|last| last[hop..] == window[..old]) {
                joined[0] += 1;
                &window[old..]
            } else if window[..old].iter().all(|&value| value == -128) {
                joined[1] += 1;
                model.reset();
                &window[old..]
            } else {
                joined[2] += 1;
                model.reset();
                skip = model.hop() - window.len() / CHANNELS % model.hop();
                for _ in 0..skip {
                    assert_eq!(model.push(&[-128; CHANNELS]), None);
                }
                &window[..]
            };
            let mut result = None;
            for (row, frame) in frames(feed).enumerate() {
                let score = model.push(frame);
                assert_eq!(
                    score.is_some(),
                    (row + skip) % model.hop() == model.hop() - 1
                );
                result = score;
            }
            assert_eq!(result, Some(*score), "{name} {at}");
            last = Some(window);
        }
        let start = Instant::now();
        let mut count = 0;
        for window in &windows {
            count += frames(window).filter_map(|frame| model.push(frame)).count();
        }
        let spent = start.elapsed() / count as u32;
        let (cost, memory) = (model.multiplications(), model.memory());
        println!("{name}: {joined:?}, {cost} multiplications, {memory} bytes, {spent:?}");
    }
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn frame(&mut self) -> [i8; CHANNELS] {
        std::array::from_fn(|_| (self.next() >> 32) as i8)
    }
}

fn shifted(rows: &mut Vec<[i8; CHANNELS]>, frame: [i8; CHANNELS]) {
    rows.remove(0);
    rows.push(frame);
}

#[test]
fn steps_equal_whole_windows_in_every_phase() {
    let data = encode(&[steps()]);
    let mut model = Window::parse(&data).unwrap();
    let mut stream = Stream::parse(&data).unwrap();
    assert_eq!((model.rows(), stream.rows(), stream.hop()), (21, 21, 4));
    let mut random = Random(26_001_226);
    let mut seen = [false; 256];
    for lead in 0..12 {
        stream.reset();
        let mut rows = vec![[-128; CHANNELS]; model.rows()];
        for step in 1..=80 {
            let frame = if step <= lead {
                [-128; CHANNELS]
            } else {
                random.frame()
            };
            shifted(&mut rows, frame);
            let score = stream.push(&frame);
            assert_eq!(score.is_some(), step % 4 == 0);
            if let Some(score) = score {
                model.input().copy_from_slice(rows.as_flattened());
                assert_eq!(score, model.run(), "{lead} {step}");
                seen[usize::from(score)] = true;
            }
        }
    }
    assert!(seen.iter().filter(|&&seen| seen).count() > 20);
}

#[test]
fn a_reset_forgets_every_frame() {
    let mut stream = Stream::parse(&encode(&[steps()])).unwrap();
    let mut random = Random(5);
    let frames: Vec<_> = (0..60).map(|_| random.frame()).collect();
    let run =
        |stream: &mut Stream| -> Vec<_> { frames.iter().map(|frame| stream.push(frame)).collect() };
    let first = run(&mut stream);
    for used in 0..30 {
        stream.reset();
        for _ in 0..used {
            stream.push(&random.frame());
        }
        stream.reset();
        assert_eq!(run(&mut stream), first, "{used}");
    }
}

#[test]
fn a_window_with_padding_and_sums_equals_the_reference_twice() {
    const REFERENCE: [u8; 40] = [
        255, 255, 244, 213, 40, 0, 220, 246, 255, 255, 255, 0, 0, 55, 255, 246, 255, 0, 244, 51, 0,
        254, 207, 252, 255, 103, 255, 20, 255, 0, 11, 1, 0, 13, 255, 5, 255, 134, 255, 0,
    ];
    let mut model = Window::parse(&encode(&[whole()])).unwrap();
    let mut random = Random(9);
    let inputs: Vec<Vec<i8>> = (0..40)
        .map(|_| (0..12).flat_map(|_| random.frame()).collect())
        .collect();
    let mut run = || -> Vec<u8> {
        inputs
            .iter()
            .map(|input| {
                model.input().copy_from_slice(input);
                let score = model.run();
                model.reset();
                assert!(model.input().iter().all(|&value| value == 0));
                score
            })
            .collect()
    };
    assert_eq!(run(), REFERENCE);
    assert_eq!(run(), REFERENCE);
}

fn refusal(mut graph: Graph, change: impl FnOnce(&mut Graph)) -> String {
    change(&mut graph);
    let data = encode(&[graph]);
    match Window::parse(&data) {
        Err(reason) => reason,
        Ok(_) => Stream::parse(&data).err().expect("the model was accepted"),
    }
}

#[test]
fn a_model_that_cannot_run_step_by_step_is_refused() {
    let refused = "the model cannot run step by step";
    assert_eq!(refusal(whole(), |_| ()), refused);
    let same = |graph: &mut Graph| {
        graph.operators[1].options[0].1 = Value::Byte(0);
        graph.tensors[6].shape[1] = 9;
        graph.tensors[7] = synthetic::weights(&[5, 5, 1, 6]);
    };
    assert_eq!(refusal(steps(), same), refused);
    let loose = |graph: &mut Graph| graph.tensors[0].shape[1] = 22;
    assert_eq!(refusal(steps(), loose), refused);
}

#[test]
fn a_model_with_a_wrong_part_is_refused() {
    type Case = (&'static str, fn(&mut Graph));
    let cases: [Case; 18] = [
        ("the model input does not hold features", |graph| {
            graph.tensors[0].scales = vec![0.1];
        }),
        ("the model input is not a window of 40 features", |graph| {
            graph.tensors[0].shape = vec![1, 21, 40];
        }),
        ("the model output is not one probability", |graph| {
            graph.outputs = vec![15]
        }),
        ("an input is used before it exists", |graph| {
            graph.operators.swap(0, 1)
        }),
        ("an output cannot be written", |graph| {
            graph.operators[1].outputs = vec![3]
        }),
        ("an input is missing", |graph| {
            graph.operators[0].inputs.truncate(2)
        }),
        ("a convolution has a wrong output", |graph| {
            graph.tensors[3].shape[1] = 8
        }),
        ("a convolution has wrong weights", |graph| {
            graph.tensors[1].shape = vec![6, 5, 2, 20]
        }),
        ("a step is negative", |graph| {
            graph.operators[0].options[2].1 = Value::Int(-1)
        }),
        ("a step is too large", |graph| {
            graph.operators[0].options[2].1 = Value::Int(1025)
        }),
        ("a step is zero", |graph| {
            graph.operators[0].options[2].1 = Value::Int(0)
        }),
        ("a step is zero", |graph| {
            graph.operators[0].options.push((5, Value::Int(0)));
        }),
        ("a zero point is out of range", |graph| {
            graph.tensors[3].zeros = vec![128]
        }),
        ("a sum can overflow", |graph| {
            graph.tensors[2].data[..4].copy_from_slice(&i32::MIN.to_le_bytes());
        }),
        ("a sum can overflow", |graph| {
            graph.tensors[1].scales = vec![1e6];
        }),
        ("the model cannot run step by step", |graph| {
            let one = synthetic::constant(&[5], &[0; 5]);
            graph.tensors[10] = synthetic::weights(&[1, 1, 1, 5]);
            graph.tensors[11] = one;
            graph.tensors[9].shape = vec![1, 1, 1, 5];
            graph.tensors[7] = synthetic::weights(&[5, 7, 1, 6]);
            graph.operators[2].options[2].1 = Value::Int(1024);
            graph.operators[3].options[2].1 = Value::Int(1024);
            let again = graph.operators[3].clone();
            let place = graph.tensors[12].clone();
            graph.operators.truncate(4);
            for _ in 0..6 {
                let to = graph.tensors.len() as i32;
                let mut next = again.clone();
                next.inputs[0] = graph.operators.last().unwrap().outputs[0];
                next.outputs = vec![to];
                graph.tensors.push(place.clone());
                graph.operators.push(next);
            }
            let last = graph.operators.last().unwrap().outputs[0];
            let mut end = steps().operators.split_off(4);
            end[0].inputs[0] = last;
            graph.operators.extend(end);
        }),
        ("activation 2 is not supported", |graph| {
            graph.operators[0].options[3].1 = Value::Byte(2);
        }),
        ("operator 25 is not supported", |graph| {
            graph.operators[5].code = 25
        }),
    ];
    for (reason, change) in cases {
        assert_eq!(refusal(steps(), change), reason);
    }
    let work = refusal(steps(), |graph| {
        let input = held(&[1, 1600, 1, 40], INT8, FEATURES, -128);
        graph.tensors[0] = input;
        graph.tensors[1] = synthetic::weights(&[40, 40, 1, 40]);
        graph.tensors[2] = synthetic::constant(&[40], &[0; 40]);
        graph.tensors[3].shape = vec![1, 781, 1, 40];
        graph.operators.truncate(1);
        graph.outputs = vec![3];
    });
    assert_eq!(work, "the model needs too much work");
}

fn damage(graph: Graph, seed: u64) -> [usize; 2] {
    let mut random = Random(seed);
    let mut counts = [0; 2];
    let data = encode(&[graph]);
    for _ in 0..10_000 {
        let mut damaged = data.clone();
        for _ in 0..=random.next() % 3 {
            let at = random.next() as usize % damaged.len();
            damaged[at] = (random.next() >> 40) as u8;
        }
        let whole = Window::parse(&damaged).map(|mut model| {
            model.input().fill(7);
            model.run()
        });
        counts[usize::from(whole.is_err())] += 1;
        if let Ok(mut stream) = Stream::parse(&damaged) {
            for _ in 0..8 {
                stream.push(&[7; CHANNELS]);
            }
        }
    }
    counts
}

#[test]
fn a_damaged_model_never_panics() {
    let runs: Vec<_> = (1..=4)
        .flat_map(|seed| [(steps(), seed), (whole(), seed)])
        .map(|(graph, seed)| std::thread::spawn(move || damage(graph, seed)))
        .collect();
    for run in runs {
        let counts = run.join().unwrap();
        assert!(counts.iter().all(|&count| count > 100), "{counts:?}");
    }
}
