mod synthetic;

use std::{env, fs, path::PathBuf, time::Instant};

use synthetic::{
    FEATURES, Graph, INT8, Value, blocks, encode, halves, held, steps, versioned, whole,
};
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

fn shared(mut graph: Graph, layer: usize, other: usize, place: usize) -> Graph {
    let from = graph.operators[other].inputs[place];
    let left = std::mem::replace(&mut graph.operators[layer].inputs[place], from);
    graph.tensors.remove(left as usize);
    let operators = graph.operators.iter_mut();
    let places =
        operators.flat_map(|operator| operator.inputs.iter_mut().chain(&mut operator.outputs));
    for at in places.chain(&mut graph.outputs) {
        *at -= i32::from(*at > left);
    }
    graph
}

#[test]
fn layers_may_share_a_constant_that_suits_each_of_them() {
    let mut own = steps();
    own.tensors[8].data = own.tensors[11].data.clone();
    let both = [encode(&[own.clone()]), encode(&[shared(own, 2, 3, 2)])];
    let mut streams = both.map(|data| Stream::parse(&data).unwrap());
    let mut random = Random(261_226);
    for _ in 0..200 {
        let frame = random.frame();
        let [one, other] = &mut streams;
        assert_eq!(one.push(&frame), other.push(&frame));
    }
    let foreign = "a bias has another scale than its layer";
    assert_eq!(reason(&encode(&[shared(steps(), 0, 1, 2)])), foreign);
    let mut left = steps();
    left.operators[2].inputs[2] = 11;
    left.tensors[8].shape = vec![4];
    assert_eq!(reason(&encode(&[left])), "a constant has a wrong length");
}

#[test]
fn a_bias_has_its_scales_along_its_only_axis() {
    let mut graph = steps();
    for at in [2, 5] {
        let mut graph = graph.clone();
        graph.tensors[at].axis = 3;
        Stream::parse(&encode(&[graph])).unwrap();
    }
    for (at, count) in [(1, 6), (4, 6)] {
        let weights = &mut graph.tensors[at];
        (weights.scales, weights.zeros) = (vec![0.01; count], vec![0; count]);
    }
    graph.tensors[4].axis = 3;
    let graph = graph.matched();
    Stream::parse(&encode(std::slice::from_ref(&graph))).unwrap();
    for at in [2, 5] {
        for axis in [-1, 1, 3] {
            let mut graph = graph.clone();
            graph.tensors[at].axis = axis;
            let refused = "a bias has scales along another axis";
            assert_eq!(reason(&encode(&[graph])), refused, "{at} {axis}");
        }
    }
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

fn near(random: &mut Random) -> Vec<i8> {
    (0..40).map(|_| (random.next() % 24) as i8 - 12).collect()
}

#[test]
fn a_full_connection_rounds_once_like_the_reference() {
    const REFERENCE: [u8; 40] = [
        150, 179, 45, 125, 144, 150, 131, 187, 197, 94, 122, 156, 156, 197, 171, 162, 138, 100,
        174, 165, 106, 179, 162, 82, 43, 141, 103, 118, 122, 197, 88, 109, 134, 147, 115, 138, 128,
        194, 147, 88,
    ];
    let mut model = Window::parse(&encode(&[halves()])).unwrap();
    let mut random = Random(5);
    let scores = [(); 40].map(|()| {
        model.input().copy_from_slice(&near(&mut random));
        model.run()
    });
    assert_eq!(scores, REFERENCE);
}

fn refusal(mut graph: Graph, change: impl FnOnce(&mut Graph)) -> String {
    change(&mut graph);
    reason(&encode(&[graph.matched()]))
}

fn reason(data: &[u8]) -> String {
    match Window::parse(data) {
        Err(reason) => reason,
        Ok(_) => Stream::parse(data).err().expect("the model was accepted"),
    }
}

#[test]
fn another_version_of_an_operator_is_refused() {
    for graph in [steps(), whole()] {
        let codes = graph.operators.iter().map(|operator| operator.code);
        for code in codes {
            for change in [-1, 1, 996] {
                let version = |other| {
                    let own = [(0, 2), (3, 3), (4, 3), (9, 4), (14, 2), (22, 1)];
                    let own = own.iter().find(|(known, _)| *known == other).unwrap().1;
                    if other == code { own + change } else { own }
                };
                assert_eq!(
                    reason(&versioned(std::slice::from_ref(&graph), version)),
                    format!("operator {code} has another version")
                );
            }
        }
    }
}

#[test]
fn a_bias_that_does_not_suit_its_layer_is_refused() {
    type Case = fn(&mut synthetic::Tensor);
    let cases: [Case; 3] = [
        |bias| bias.scales[0] *= 1.0001,
        |bias| bias.zeros[0] = 1,
        |bias| {
            bias.scales.push(bias.scales[0]);
            bias.zeros.push(0);
        },
    ];
    for bias in [2, 5, 14] {
        for change in cases {
            let mut graph = steps();
            change(&mut graph.tensors[bias]);
            assert_eq!(
                reason(&encode(&[graph])),
                "a bias has another scale than its layer"
            );
        }
    }
}

fn chain(shared: usize) -> Graph {
    let mut graph = steps();
    graph.tensors[10] = synthetic::weights(&[1, 1, 1, 5]);
    graph.tensors[9].shape = vec![1, 1, 1, 5];
    graph.tensors[7] = synthetic::weights(&[5, 7, 1, 6]);
    graph.operators[2].options[2].1 = Value::Int(1024);
    graph.operators[3].options[2].1 = Value::Int(1024);
    let again = graph.operators[3].clone();
    let place = graph.tensors[12].clone();
    let end = graph.operators.split_off(4);
    for _ in 0..shared {
        let mut next = again.clone();
        next.inputs[0] = graph.operators.last().unwrap().outputs[0];
        next.outputs = vec![graph.tensors.len() as i32];
        graph.tensors.push(place.clone());
        graph.operators.push(next);
    }
    let last = graph.operators.last().unwrap().outputs[0];
    graph.operators.extend(end);
    graph.operators[4 + shared].inputs[0] = last;
    graph
}

#[test]
fn a_step_longer_than_the_window_is_refused() {
    let refused = "the model cannot run step by step";
    for shared in 0..=6 {
        assert_eq!(refusal(chain(shared), |_| ()), refused, "{shared}");
    }
    let strides = |first: i32, second: i32| {
        let mut graph = chain(0);
        graph.operators[2].options[2].1 = Value::Int(first);
        graph.operators[3].options[2].1 = Value::Int(second);
        encode(&[graph.matched()])
    };
    for (first, second, hop) in [(1, 1, 2), (5, 2, 20), (10, 1, 20)] {
        assert_eq!(Stream::parse(&strides(first, second)).unwrap().hop(), hop);
    }
    assert_eq!(reason(&strides(11, 1)), refused);
}

#[test]
fn the_work_of_a_step_is_counted() {
    let data = encode(&[steps()]);
    let step = 5 * 40 * 6 * 2 + 3 * 6 * 2 + 3 * 6 * 5 + 3 * 5 + 5;
    assert_eq!(Stream::parse(&data).unwrap().multiplications(), step);
    let whole = 5 * 40 * 6 * 9 + 3 * 6 * 7 + 3 * 6 * 5 * 3 + 3 * 5 + 5;
    assert_eq!(Window::parse(&data).unwrap().multiplications(), whole);
}

#[test]
fn a_spread_kernel_that_fits_by_its_padding_runs_only_as_a_whole() {
    let graph = |padding, dilation| {
        let mut graph = steps();
        graph.tensors[4] = synthetic::weights(&[1, 4, 1, 6]);
        graph.tensors[6].shape = vec![1, 6, 1, 6];
        graph.tensors[7] = synthetic::weights(&[5, 2, 1, 6]);
        let options = &mut graph.operators[2].options;
        options[0].1 = Value::Byte(padding);
        options.push((5, Value::Int(dilation)));
        encode(&[graph.matched()])
    };
    for padding in [0, 1] {
        assert!(Stream::parse(&graph(padding, 1)).is_ok());
    }
    let spread = graph(0, 2);
    assert!(Window::parse(&spread).is_ok());
    assert_eq!(reason(&spread), "the model cannot run step by step");
}

#[test]
fn a_layer_that_skips_the_one_before_it_runs_only_as_a_whole() {
    let mut graph = steps();
    let mut skipped = graph.operators[2].clone();
    let place = graph.tensors.len() as i32;
    skipped.inputs = vec![6, place, place + 1];
    skipped.outputs = vec![place + 2];
    skipped.options[2].1 = Value::Int(1);
    graph.tensors.push(synthetic::weights(&[6, 1, 1, 6]));
    graph.tensors.push(synthetic::constant(&[6], &[0; 6]));
    graph.tensors.push(graph.tensors[6].clone());
    graph.operators.insert(2, skipped);
    let mut chained = graph.clone();
    chained.operators[3].inputs[0] = place + 2;
    assert!(Stream::parse(&encode(&[chained.matched()])).is_ok());
    let data = encode(&[graph.matched()]);
    assert!(Window::parse(&data).is_ok());
    assert_eq!(reason(&data), "the model cannot run step by step");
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
    let cases: [Case; 28] = [
        ("the model input does not hold features", |graph| {
            graph.tensors[0].scales = vec![0.1];
        }),
        ("the model input does not hold features", |graph| {
            graph.tensors[0].zeros = vec![-127];
        }),
        ("the model output is not one probability", |graph| {
            graph.tensors.push(graph.tensors[16].clone());
            graph.outputs = vec![17];
        }),
        ("a full connection is not supported", |graph| {
            graph.operators[4].options = vec![(2, Value::Byte(1))];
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
        ("activation 2 is not supported", |graph| {
            graph.operators[0].options[3].1 = Value::Byte(2);
        }),
        ("operator 25 is not supported", |graph| {
            graph.operators[5].code = 25
        }),
        ("an output cannot be written", |graph| {
            graph.tensors[6].data = vec![0; 42]
        }),
        ("the bias has a wrong size", |graph| {
            graph.tensors[2] = synthetic::constant(&[5], &[0; 5])
        }),
        ("a convolution has wrong weights", |graph| {
            graph.operators[1].options[3].1 = Value::Int(2)
        }),
        ("a convolution does not fit its input", |graph| {
            graph.tensors[10] = synthetic::weights(&[1, 4, 1, 5])
        }),
        ("a logistic has a wrong output", |graph| {
            graph.tensors[16].zeros = vec![-127]
        }),
        ("a logistic has a wrong output", |graph| {
            graph.tensors[16].shape = vec![1, 2]
        }),
        ("the model output is not one probability", |graph| {
            graph.tensors[13] = synthetic::weights(&[2, 5]);
            graph.tensors[14] = synthetic::constant(&[2], &[0; 2]);
            graph.tensors[15].shape = vec![1, 2];
            graph.tensors[16].shape = vec![1, 2];
        }),
        ("a full connection is not supported", |graph| {
            graph.operators[4].options = vec![(1, Value::Byte(1))];
        }),
    ];
    for (reason, change) in cases {
        assert_eq!(refusal(steps(), change), reason);
    }
    let cases: [Case; 3] = [
        ("a sum has a wrong scale", |graph| {
            graph.tensors[10].scales = vec![1e-8]
        }),
        ("a reshape changes the values", |graph| {
            graph.tensors[12].scales = vec![0.05]
        }),
        ("a reshape changes the values", |graph| {
            graph.tensors[12].shape = vec![1, 17]
        }),
    ];
    for (reason, change) in cases {
        assert_eq!(refusal(whole(), change), reason);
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

#[test]
fn a_model_steps_by_no_more_than_its_window() {
    let stream = Stream::parse(&encode(&[blocks(21)])).unwrap();
    assert_eq!(stream.hop(), 21);
    assert_eq!(
        reason(&encode(&[blocks(22)])),
        "the model cannot run step by step"
    );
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
