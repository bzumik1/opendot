#![allow(dead_code)]

pub const INT8: i8 = 9;
pub const UINT8: i8 = 3;
pub const INT32: i8 = 2;
pub const RESOURCE: i8 = 13;

#[derive(Clone)]
pub enum Value {
    Byte(i8),
    Int(i32),
    Vector(usize, Vec<u8>),
    Table(Vec<(usize, Value)>),
    Tables(Vec<Value>),
}

#[derive(Clone)]
pub struct Tensor {
    pub shape: Vec<i32>,
    pub kind: i8,
    pub data: Vec<u8>,
    pub scales: Vec<f32>,
    pub zeros: Vec<i64>,
    pub axis: i32,
}

#[derive(Clone)]
pub struct Operator {
    pub code: i32,
    pub inputs: Vec<i32>,
    pub outputs: Vec<i32>,
    pub options: Vec<(usize, Value)>,
}

#[derive(Clone)]
pub struct Graph {
    pub tensors: Vec<Tensor>,
    pub inputs: Vec<i32>,
    pub outputs: Vec<i32>,
    pub operators: Vec<Operator>,
}

impl Graph {
    pub fn matched(mut self) -> Graph {
        for operator in &self.operators {
            let (3 | 4 | 9, &[from, weights, bias]) = (operator.code, &operator.inputs[..]) else {
                continue;
            };
            let from = f64::from(self.tensors[from as usize].scales[0]);
            let weights = self.tensors[weights as usize].scales.clone();
            let scales = weights.iter().map(|&part| (from * f64::from(part)) as f32);
            let bias = &mut self.tensors[bias as usize];
            (bias.scales, bias.zeros) = (scales.collect(), vec![0; weights.len()]);
        }
        self
    }
}

fn version(code: i32) -> i32 {
    match code {
        3 | 4 => 3,
        9 => 4,
        0 | 14 => 2,
        _ => 1,
    }
}

impl Value {
    pub fn ints(values: &[i32]) -> Value {
        let bytes = values.iter().flat_map(|value| value.to_le_bytes());
        Value::Vector(4, bytes.collect())
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Value::Byte(value) => out.push(value.cast_unsigned()),
            Value::Int(value) => out.extend(value.to_le_bytes()),
            Value::Vector(width, bytes) => {
                out.extend(((bytes.len() / width) as u32).to_le_bytes());
                out.extend(bytes);
            }
            Value::Table(_) => unreachable!("a table is written by its parent"),
            Value::Tables(tables) => {
                out.extend((tables.len() as u32).to_le_bytes());
                let slots = out.len();
                out.resize(slots + 4 * tables.len(), 0);
                for (i, table) in tables.iter().enumerate() {
                    table.follow(out, slots + 4 * i);
                }
            }
        }
    }

    fn follow(&self, out: &mut Vec<u8>, slot: usize) {
        let at = match self {
            Value::Table(fields) => table(out, fields),
            other => {
                let at = out.len();
                other.write(out);
                at
            }
        };
        out[slot..slot + 4].copy_from_slice(&((at - slot) as u32).to_le_bytes());
    }
}

fn table(out: &mut Vec<u8>, fields: &[(usize, Value)]) -> usize {
    let slots = fields.iter().map(|(index, _)| index + 1).max().unwrap_or(0);
    let directory = out.len();
    let size = 4 + 2 * slots;
    out.extend((size as u16).to_le_bytes());
    out.extend((4 + 4 * fields.len() as u16).to_le_bytes());
    out.resize(directory + size, 0);
    for (i, (index, _)) in fields.iter().enumerate() {
        let entry = directory + 4 + 2 * index;
        out[entry..entry + 2].copy_from_slice(&(4 + 4 * i as u16).to_le_bytes());
    }
    let at = out.len();
    out.extend((size as i32).to_le_bytes());
    out.resize(at + 4 + 4 * fields.len(), 0);
    for (i, (_, value)) in fields.iter().enumerate() {
        let slot = at + 4 + 4 * i;
        match value {
            Value::Byte(value) => out[slot] = value.cast_unsigned(),
            Value::Int(value) => out[slot..slot + 4].copy_from_slice(&value.to_le_bytes()),
            value => value.follow(out, slot),
        }
    }
    at
}

pub fn encode(graphs: &[Graph]) -> Vec<u8> {
    versioned(graphs, version)
}

pub fn versioned(graphs: &[Graph], version: impl Fn(i32) -> i32) -> Vec<u8> {
    let mut codes: Vec<i32> = Vec::new();
    let mut buffers = vec![Value::Table(Vec::new())];
    let mut written = Vec::new();
    for graph in graphs {
        let mut tensors = Vec::new();
        for tensor in &graph.tensors {
            let buffer = if tensor.data.is_empty() {
                0
            } else {
                buffers.push(Value::Table(vec![(
                    0,
                    Value::Vector(1, tensor.data.clone()),
                )]));
                buffers.len() as i32 - 1
            };
            let scales = tensor.scales.iter().flat_map(|scale| scale.to_le_bytes());
            let zeros = tensor.zeros.iter().flat_map(|zero| zero.to_le_bytes());
            tensors.push(Value::Table(vec![
                (0, Value::ints(&tensor.shape)),
                (1, Value::Byte(tensor.kind)),
                (2, Value::Int(buffer)),
                (
                    4,
                    Value::Table(vec![
                        (2, Value::Vector(4, scales.collect())),
                        (3, Value::Vector(8, zeros.collect())),
                        (6, Value::Int(tensor.axis)),
                    ]),
                ),
            ]));
        }
        let mut operators = Vec::new();
        for operator in &graph.operators {
            let code = codes.iter().position(|&code| code == operator.code);
            let code = code.unwrap_or_else(|| {
                codes.push(operator.code);
                codes.len() - 1
            });
            operators.push(Value::Table(vec![
                (0, Value::Int(code as i32)),
                (1, Value::ints(&operator.inputs)),
                (2, Value::ints(&operator.outputs)),
                (4, Value::Table(operator.options.clone())),
            ]));
        }
        written.push(Value::Table(vec![
            (0, Value::Tables(tensors)),
            (1, Value::ints(&graph.inputs)),
            (2, Value::ints(&graph.outputs)),
            (3, Value::Tables(operators)),
        ]));
    }
    let codes = codes
        .into_iter()
        .map(|code| {
            let version = Some(version(code)).filter(|&version| version != 1);
            let mut fields: Vec<_> = version.map(|n| (2, Value::Int(n))).into_iter().collect();
            fields.push((3, Value::Int(code)));
            Value::Table(fields)
        })
        .collect();
    let mut out = b"\0\0\0\0TFL3".to_vec();
    let root = table(
        &mut out,
        &[
            (1, Value::Tables(codes)),
            (2, Value::Tables(written)),
            (4, Value::Tables(buffers)),
        ],
    );
    out[..4].copy_from_slice(&(root as u32).to_le_bytes());
    out
}

pub fn held(shape: &[i32], kind: i8, scale: f32, zero: i64) -> Tensor {
    Tensor {
        shape: shape.to_vec(),
        kind,
        data: Vec::new(),
        scales: vec![scale],
        zeros: vec![zero],
        axis: 0,
    }
}

pub fn constant(shape: &[i32], values: &[i32]) -> Tensor {
    let mut tensor = held(shape, INT32, 1.0, 0);
    tensor.data = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    tensor
}

pub fn weights(shape: &[i32]) -> Tensor {
    let mut tensor = held(shape, INT8, 0.01, 0);
    let length: i32 = shape.iter().product();
    tensor.data = (0..length).map(|i| (i * 37 % 251) as u8).collect();
    tensor
}

fn operator(code: i32, inputs: &[i32], outputs: &[i32], options: &[(usize, Value)]) -> Operator {
    Operator {
        code,
        inputs: inputs.to_vec(),
        outputs: outputs.to_vec(),
        options: options.to_vec(),
    }
}

pub fn graphs() -> Vec<Graph> {
    let variable = [(1, Value::Vector(1, b"stream".to_vec()))];
    let half = 0.5;
    let handle = held(&[1], RESOURCE, 1.0, 0);
    let mut initial = held(&[1, 2, 1, 40], INT8, half, 3);
    initial.data = vec![3; 80];
    let mut last = weights(&[1, 2]);
    last.scales = vec![0.001];
    let main = Graph {
        tensors: vec![
            held(&[1, 1, 40], INT8, half, 3),
            held(&[1, 1, 1, 40], INT8, half, 3),
            handle.clone(),
            held(&[1, 2, 1, 40], INT8, half, 3),
            held(&[1, 3, 1, 40], INT8, half, 3),
            constant(&[4], &[0, 1, 0, 0]),
            constant(&[4], &[1, 3, 1, 40]),
            constant(&[4], &[1, 1, 1, 1]),
            held(&[1, 2, 1, 40], INT8, half, 3),
            constant(&[3], &[1, 2, 0]),
            constant(&[1], &[1]),
            held(&[1, 1, 1, 40], INT8, half, 3),
            held(&[1, 2, 1, 40], INT8, half, 3),
            weights(&[1, 3, 1, 40]),
            constant(&[40], &[7; 40]),
            held(&[1, 1, 1, 40], INT8, half, -5),
            weights(&[2, 1, 1, 40]),
            constant(&[2], &[-9, 9]),
            held(&[1, 1, 1, 2], INT8, 4.0, 0),
            last,
            constant(&[1], &[1]),
            held(&[1, 1], INT8, 0.1, 0),
            held(&[1, 1], INT8, 1.0 / 256.0, -128),
            held(&[1, 1], UINT8, 1.0 / 256.0, 0),
        ],
        inputs: vec![0],
        outputs: vec![23],
        operators: vec![
            operator(129, &[], &[], &[(0, Value::Int(1))]),
            operator(142, &[], &[2], &variable),
            operator(22, &[0], &[1], &[]),
            operator(143, &[2], &[3], &[]),
            operator(2, &[3, 1], &[4], &[(0, Value::Int(1))]),
            operator(45, &[4, 5, 6, 7], &[8], &[]),
            operator(144, &[2, 8], &[], &[]),
            operator(102, &[4, 9, 10], &[11, 12], &[]),
            operator(
                4,
                &[4, 13, 14],
                &[15],
                &[(0, Value::Byte(1)), (3, Value::Int(1)), (4, Value::Byte(1))],
            ),
            operator(3, &[15, 16, 17], &[18], &[(0, Value::Byte(1))]),
            operator(9, &[18, 19, 20], &[21], &[]),
            operator(14, &[21], &[22], &[]),
            operator(114, &[22], &[23], &[]),
        ],
    };
    let start = Graph {
        tensors: vec![handle, initial],
        inputs: Vec::new(),
        outputs: Vec::new(),
        operators: vec![
            operator(142, &[], &[0], &variable),
            operator(144, &[0, 1], &[], &[]),
        ],
    };
    vec![main, start]
}

pub const FEATURES: f32 = 26.0 / 255.0;

fn shifted(shape: &[i32], step: i32) -> Tensor {
    let mut tensor = weights(shape);
    tensor.data = (0..tensor.data.len() as i32)
        .map(|i| ((i + step) * 73 % 241 - 120) as i8 as u8)
        .collect();
    tensor
}

pub fn steps() -> Graph {
    let six = 6.0 / 255.0;
    let bias = |count: usize, value: i32| constant(&[count as i32], &vec![value; count]);
    let convolution = |stride: i32| {
        vec![
            (0, Value::Byte(1)),
            (1, Value::Int(1)),
            (2, Value::Int(stride)),
            (3, Value::Byte(3)),
        ]
    };
    let depthwise = [
        (0, Value::Byte(1)),
        (1, Value::Int(1)),
        (2, Value::Int(1)),
        (3, Value::Int(1)),
        (4, Value::Byte(3)),
    ];
    let mut last = shifted(&[1, 5], 7);
    last.scales = vec![0.02];
    Graph {
        tensors: vec![
            held(&[1, 21, 1, 40], INT8, FEATURES, -128),
            shifted(&[6, 5, 1, 40], 0),
            bias(6, 300),
            held(&[1, 9, 1, 6], INT8, six, -128),
            shifted(&[1, 3, 1, 6], 3),
            bias(6, 900),
            held(&[1, 7, 1, 6], INT8, six, -128),
            shifted(&[5, 3, 1, 6], 5),
            bias(5, 400),
            held(&[1, 3, 1, 5], INT8, six, -128),
            shifted(&[1, 3, 1, 5], 9),
            bias(5, 700),
            held(&[1, 1, 1, 5], INT8, six, -128),
            last,
            bias(1, 50),
            held(&[1, 1], INT8, 0.05, 0),
            held(&[1, 1], INT8, 1.0 / 256.0, -128),
        ],
        inputs: vec![0],
        outputs: vec![16],
        operators: vec![
            operator(3, &[0, 1, 2], &[3], &convolution(2)),
            operator(4, &[3, 4, 5], &[6], &depthwise),
            operator(3, &[6, 7, 8], &[9], &convolution(2)),
            operator(4, &[9, 10, 11], &[12], &depthwise),
            operator(9, &[12, 13, 14], &[15], &[]),
            operator(14, &[15], &[16], &[]),
        ],
    }
    .matched()
}

pub fn whole() -> Graph {
    let six = 6.0 / 255.0;
    let bias = |count: usize, value: i32| constant(&[count as i32], &vec![value; count]);
    let convolution = |padding, strides: i32, activation, dilation| {
        vec![
            (0, Value::Byte(padding)),
            (1, Value::Int(strides)),
            (2, Value::Int(strides)),
            (3, Value::Byte(activation)),
            (5, Value::Int(dilation)),
        ]
    };
    Graph {
        tensors: vec![
            held(&[1, 12, 40, 1], INT8, FEATURES, -128),
            shifted(&[4, 5, 5, 1], 0),
            bias(4, 300),
            held(&[1, 6, 20, 4], INT8, six, -128),
            shifted(&[3, 1, 20, 4], 3),
            bias(3, 200),
            held(&[1, 6, 1, 3], INT8, six, -128),
            shifted(&[3, 3, 1, 3], 5),
            bias(3, 100),
            held(&[1, 6, 1, 3], INT8, 0.06, 4),
            held(&[1, 6, 1, 3], INT8, six, -128),
            constant(&[2], &[1, 18]),
            held(&[1, 18], INT8, six, -128),
            shifted(&[1, 18], 7),
            bias(1, 50),
            held(&[1, 1], INT8, 0.05, 0),
            held(&[1, 1], INT8, 1.0 / 256.0, -128),
        ],
        inputs: vec![0],
        outputs: vec![16],
        operators: vec![
            operator(3, &[0, 1, 2], &[3], &convolution(0, 2, 3, 1)),
            operator(3, &[3, 4, 5], &[6], &convolution(1, 1, 3, 1)),
            operator(3, &[6, 7, 8], &[9], &convolution(0, 1, 0, 2)),
            operator(0, &[6, 9], &[10], &[(0, Value::Byte(3))]),
            operator(22, &[10, 11], &[12], &[]),
            operator(9, &[12, 13, 14], &[15], &[]),
            operator(14, &[15], &[16], &[]),
        ],
    }
    .matched()
}

pub fn blocks(stride: i32) -> Graph {
    Graph {
        tensors: vec![
            held(&[1, 21, 1, 40], INT8, FEATURES, -128),
            shifted(&[1, 21, 1, 40], 0),
            constant(&[1], &[300]),
            held(&[1, 1, 1, 1], INT8, 0.05, 0),
            held(&[1, 1, 1, 1], INT8, 1.0 / 256.0, -128),
        ],
        inputs: vec![0],
        outputs: vec![4],
        operators: vec![
            operator(
                3,
                &[0, 1, 2],
                &[3],
                &[
                    (0, Value::Byte(1)),
                    (1, Value::Int(1)),
                    (2, Value::Int(stride)),
                ],
            ),
            operator(14, &[3], &[4], &[]),
        ],
    }
    .matched()
}

pub fn halves() -> Graph {
    let mut last = held(&[1, 40], INT8, 0.15, 0);
    last.data = (0..40).map(|i| [1u8, 0, 255, 0, 2][i % 5]).collect();
    Graph {
        tensors: vec![
            held(&[1, 1, 1, 40], INT8, FEATURES, -128),
            last,
            constant(&[1], &[-2048]),
            held(&[1, 1], INT8, 0.05, 0),
            held(&[1, 1], INT8, 1.0 / 256.0, -128),
        ],
        inputs: vec![0],
        outputs: vec![4],
        operators: vec![
            operator(9, &[0, 1, 2], &[3], &[]),
            operator(14, &[3], &[4], &[]),
        ],
    }
    .matched()
}
