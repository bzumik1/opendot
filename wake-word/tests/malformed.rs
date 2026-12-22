mod synthetic;

use synthetic::{Graph, INT8, UINT8, encode, graphs, held};
use wake_word::Model;

fn refusal(change: impl FnOnce(&mut Vec<Graph>)) -> String {
    let mut graphs = graphs();
    change(&mut graphs);
    match Model::parse(&encode(&graphs)) {
        Ok(_) => panic!("a malformed model was accepted"),
        Err(reason) => reason,
    }
}

#[test]
fn a_model_with_every_operator_runs_the_same_after_a_reset() {
    let mut model = Model::parse(&encode(&graphs())).unwrap();
    assert_eq!(model.input().len(), 40);
    let run = |model: &mut Model| {
        (0..4)
            .map(|_| {
                for (i, value) in model.input().iter_mut().enumerate() {
                    *value = i as i8 % 7 + 3;
                }
                model.run()
            })
            .collect::<Vec<_>>()
    };
    let first = run(&mut model);
    assert_ne!(first[0], first[3], "{first:?}");
    assert_eq!(first[2], first[3], "{first:?}");
    model.reset();
    assert_eq!(first, run(&mut model));
}

#[test]
fn a_constant_input_or_output_is_refused() {
    let reason = refusal(|graphs| graphs[0].tensors[0].data = vec![0; 40]);
    assert!(reason.contains("operator 22"), "{reason}");
    let reason = refusal(|graphs| {
        let mut input = held(&[1, 1, 40], INT8, 0.5, 3);
        input.data = vec![0; 40];
        graphs[0].tensors.push(input);
        graphs[0].inputs = vec![24];
    });
    assert_eq!(reason, "the model input is not a block of 40 features");
    let reason = refusal(|graphs| {
        let mut output = held(&[1, 1], UINT8, 1.0 / 256.0, 0);
        output.data = vec![0];
        graphs[0].tensors.push(output);
        graphs[0].outputs = vec![24];
    });
    assert_eq!(reason, "the model output is not one probability");
}

#[test]
fn a_read_of_a_variable_without_an_input_is_refused() {
    let reason = refusal(|graphs| graphs[0].operators[3].inputs.clear());
    assert_eq!(reason, "an input is missing");
}

#[test]
fn a_tensor_with_too_many_axes_is_refused() {
    let reason = refusal(|graphs| {
        graphs[0].tensors.push(held(&[1; 9], INT8, 0.5, 3));
    });
    assert_eq!(reason, "a tensor has too many axes");
}

#[test]
fn the_memory_of_a_model_is_bounded() {
    let reason = refusal(|graphs| {
        let tensor = held(&[1, 256, 256], INT8, 0.5, 3);
        graphs[0].tensors.extend(vec![tensor; 200]);
    });
    assert_eq!(reason, "the model needs too much memory");
    let reason = refusal(|graphs| {
        let reshape = graphs[0].operators[2].clone();
        graphs[0].operators.extend(vec![reshape; 40_000]);
    });
    assert_eq!(reason, "the model needs too much memory");
}
