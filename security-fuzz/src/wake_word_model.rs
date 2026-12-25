#[path = "../../wake-word/tests/synthetic/mod.rs"]
mod synthetic;

use crate::source::Source;
use synthetic::{Graph, INT8, Tensor, encode, graphs, held};
use wake_word::{Detector, Model};

const MOST: usize = 8 << 20;

fn exercise(data: &[u8]) -> bool {
    let Ok(mut model) = Model::parse(data) else {
        return false;
    };
    assert!(model.memory() <= MOST);
    let mut first = Vec::new();
    for round in 0..2 {
        let mut steps = Vec::new();
        for step in 0..4i8 {
            let fill = step.wrapping_mul(37).wrapping_sub(60);
            for (i, value) in model.input().iter_mut().enumerate() {
                *value = fill.wrapping_add(i as i8);
            }
            steps.push(model.run());
        }
        if round == 0 {
            first = steps;
        } else {
            assert_eq!(first, steps, "a reset model must repeat itself");
        }
        model.reset();
    }
    true
}

fn dimension(source: &mut Source) -> i32 {
    match source.byte() {
        value @ 0..=199 => i32::from(value % 9),
        _ => source.number() as i32,
    }
}

fn index(source: &mut Source) -> i32 {
    match source.byte() {
        value @ 0..=239 => i32::from(value % 26) - 1,
        _ => source.number() as i32,
    }
}

fn change_list(source: &mut Source, list: &mut Vec<i32>, value: fn(&mut Source) -> i32) {
    match source.below(4) {
        0 if !list.is_empty() => {
            let at = source.below(list.len());
            list[at] = value(source);
        }
        1 if !list.is_empty() => {
            let at = source.below(list.len());
            list.remove(at);
        }
        2 => list.push(value(source)),
        _ if list.len() > 1 => {
            let (a, b) = (source.below(list.len()), source.below(list.len()));
            list.swap(a, b);
        }
        _ => {}
    }
}

fn change_tensor(source: &mut Source, tensor: &mut Tensor) {
    match source.below(8) {
        0 | 1 => change_list(source, &mut tensor.shape, dimension),
        2 => tensor.kind = source.byte().cast_signed(),
        3 => {
            let length = tensor.data.len();
            tensor.data.truncate(source.below(length.max(1)));
        }
        4 => {
            let grown = tensor.data.len() + source.below(65);
            tensor.data.resize(grown, source.byte());
        }
        5 => {
            tensor.scales = (0..source.below(4))
                .map(|_| f32::from_bits(source.u32()))
                .collect()
        }
        6 => {
            tensor.zeros = (0..source.below(4))
                .map(|_| source.number() as i64)
                .collect()
        }
        _ if !tensor.data.is_empty() => {
            let at = source.below(tensor.data.len());
            tensor.data[at] = source.byte();
        }
        _ => tensor.axis = source.number() as i32,
    }
}

fn change(source: &mut Source, graphs: &mut Vec<Graph>) {
    let which = source.below(8) / 7;
    if graphs.len() <= which {
        return;
    }
    let graph = &mut graphs[which];
    match source.below(16) {
        0..=5 if !graph.tensors.is_empty() => {
            let at = source.below(graph.tensors.len());
            change_tensor(source, &mut graph.tensors[at]);
        }
        6 => change_list(source, &mut graph.inputs, index),
        7 => change_list(source, &mut graph.outputs, index),
        8..=12 if !graph.operators.is_empty() => {
            let at = source.below(graph.operators.len());
            let operator = &mut graph.operators[at];
            match source.below(5) {
                0 => change_list(source, &mut operator.inputs, index),
                1 => change_list(source, &mut operator.outputs, index),
                2 => operator.code = i32::from(source.byte()),
                3 => {
                    operator.options.pop();
                }
                _ => {
                    let value = match source.bool() {
                        true => synthetic::Value::Int(source.number() as i32),
                        false => synthetic::Value::Byte(source.byte().cast_signed()),
                    };
                    let slot = source.below(8);
                    operator.options.retain(|(index, _)| *index != slot);
                    operator.options.push((slot, value));
                }
            }
        }
        13 if !graph.operators.is_empty() => {
            let at = source.below(graph.operators.len());
            graph.operators.remove(at);
        }
        14 if !graph.operators.is_empty() => {
            let copy = graph.operators[source.below(graph.operators.len())].clone();
            let at = source.below(graph.operators.len() + 1);
            graph.operators.insert(at, copy);
        }
        15 if graphs.len() > 1 => {
            graphs.pop();
        }
        _ => {}
    }
}

pub fn shaped(data: &[u8]) {
    let mut source = Source::new(data);
    let mut graphs = graphs();
    let changes = source.below(6);
    for _ in 0..changes {
        change(&mut source, &mut graphs);
    }
    let valid = exercise(&encode(&graphs));
    assert!(changes > 0 || valid, "the untouched model must load");
}

pub fn budget(data: &[u8]) {
    let mut source = Source::new(data);
    let mut graphs = graphs();
    let count = source.below(161);
    let mut added = 0;
    for _ in 0..count {
        let rows = 256 - source.below(256);
        graphs[0]
            .tensors
            .push(held(&[256, rows as i32], INT8, 1.0, 0));
        added += 256 * rows;
    }
    let loaded = exercise(&encode(&graphs));
    assert!(count > 0 || loaded, "the untouched model must load");
    assert!(
        !loaded || added <= MOST,
        "a model past the memory limit must not load"
    );
}

pub fn bytes(data: &[u8]) {
    let mut source = Source::new(data);
    let mut model = encode(&graphs());
    match source.below(4) {
        0 => model = source.rest().to_vec(),
        1 => model.truncate(source.below(model.len() + 1)),
        _ => {
            for _ in 0..=source.below(8) {
                let at = source.below(model.len());
                model[at] = source.byte();
            }
        }
    }
    let _ = exercise(&model);
    assert!(
        Detector::load(&model).is_err(),
        "only a pinned model may load"
    );
}
