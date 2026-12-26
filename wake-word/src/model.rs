use std::collections::HashMap;
use std::hint::black_box;
use std::ops::Range;

use crate::frontend::CHANNELS;
use crate::table::{Table, ints};

pub(crate) const INT8: i8 = 9;
const UINT8: i8 = 3;
const RESOURCE: i8 = 13;
const INT32: i8 = 2;
const MAX_TENSOR: usize = 64 * 1024;
const MAX_TENSORS: usize = 1024;
const MAX_RANK: usize = 8;
const MAX_MEMORY: usize = 8 * 1024 * 1024;

enum Step {
    Copy {
        from: usize,
        from_stride: usize,
        to: usize,
        to_stride: usize,
        length: usize,
        count: usize,
    },
    Dot {
        input: Range<usize>,
        output: Range<usize>,
        weights: Vec<i8>,
        scale: Scale,
    },
    Columns {
        input: Range<usize>,
        output: Range<usize>,
        weights: Vec<i8>,
        scale: Scale,
    },
    Map {
        input: Range<usize>,
        output: usize,
        table: Box<[i8; 256]>,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Rounding {
    Stock,
    Twice,
    Once,
}

#[derive(Clone)]
pub(crate) struct Scale {
    bias: Vec<i32>,
    factors: Vec<(i32, i32)>,
    reals: Vec<f64>,
    zero: i32,
    low: i32,
    high: i32,
}

impl Scale {
    pub fn memory(&self) -> usize {
        12 * self.bias.len() + 8 * self.reals.len()
    }

    fn apply(&self, channel: usize, sum: i32) -> i8 {
        let sum = sum.wrapping_add(self.bias[channel]);
        let value = if let Some(real) = self.reals.get(channel) {
            (f64::from(sum) * real).round() as i32
        } else {
            let (multiplier, shift) = self.factors[channel];
            rescale(sum, multiplier, shift)
        };
        value.saturating_add(self.zero).clamp(self.low, self.high) as i8
    }
}

pub struct Model {
    steps: Vec<Step>,
    arena: Vec<i8>,
    scratch: Vec<i32>,
    initial: Vec<(usize, Vec<i8>)>,
    input: Range<usize>,
    output: usize,
}

pub(crate) struct Tensor<'a> {
    pub shape: Vec<usize>,
    pub kind: i8,
    pub data: &'a [u8],
    pub scales: Vec<f32>,
    pub zeros: Vec<i64>,
    pub axis: i32,
    pub at: usize,
}

impl Tensor<'_> {
    pub fn len(&self) -> usize {
        self.shape.iter().product()
    }

    fn place(&self) -> Range<usize> {
        self.at..self.at + self.len()
    }

    pub fn quantization(&self) -> Result<(f32, i32), String> {
        match (&self.scales[..], &self.zeros[..]) {
            ([scale], [zero]) if *scale > 0.0 && scale.is_finite() => {
                let zero = i32::try_from(*zero).map_err(|_| "a zero point is out of range")?;
                let allowed = if self.kind == UINT8 {
                    0..=255
                } else {
                    -128..=127
                };
                if allowed.contains(&zero) {
                    Ok((*scale, zero))
                } else {
                    Err("a zero point is out of range".into())
                }
            }
            _ => Err("a tensor has no single quantization".into()),
        }
    }
}

impl Model {
    pub fn parse(data: &[u8]) -> Result<Model, String> {
        let root = Table::root(data, b"TFL3").ok_or("not a TensorFlow Lite model")?;
        let buffers = root.tables(4);
        let graphs = root.tables(2);
        let main = graphs.first().ok_or("the model has no graph")?;
        let mut builder = Builder::new(&root);
        let mut tensors = builder.tensors(main, &buffers)?;
        let input = one(&main.ints(1))?;
        let output = one(&main.ints(2))?;
        for operator in main.tables(3) {
            if builder.code(&operator)? == 129 {
                let index = operator.table(4).map_or(0, |options| options.int(0));
                let graph = usize::try_from(index)
                    .ok()
                    .and_then(|index| graphs.get(index))
                    .ok_or("the start graph is missing")?;
                builder.start(graph, &buffers)?;
            } else {
                builder.operator(&operator, &mut tensors)?;
            }
        }
        let input = tensor(&tensors, input)?;
        if input.kind != INT8
            || !input.data.is_empty()
            || input.shape.len() != 3
            || input.shape[2] != CHANNELS
        {
            return Err("the model input is not a block of 40 features".into());
        }
        let output = tensor(&tensors, output)?;
        if output.kind != UINT8
            || !output.data.is_empty()
            || output.len() != 1
            || output.quantization()? != (1.0 / 256.0, 0)
        {
            return Err("the model output is not one probability".into());
        }
        if builder.initial.len() != builder.variables.len() {
            return Err("a variable has no initial value".into());
        }
        let widest = builder
            .steps
            .iter()
            .map(|step| match step {
                Step::Dot { output, .. } | Step::Columns { output, .. } => output.len(),
                _ => 0,
            })
            .max()
            .unwrap_or(0);
        let mut model = Model {
            input: input.place(),
            output: output.at,
            steps: builder.steps,
            arena: vec![0; builder.arena],
            scratch: vec![0; widest],
            initial: builder.initial,
        };
        model.reset();
        Ok(model)
    }

    pub fn input(&mut self) -> &mut [i8] {
        &mut self.arena[self.input.clone()]
    }

    pub fn reset(&mut self) {
        self.arena.fill(0);
        self.scratch.fill(0);
        for (at, values) in &self.initial {
            self.arena[*at..*at + values.len()].copy_from_slice(values);
        }
        black_box(&self.arena);
        black_box(&self.scratch);
    }

    pub fn memory(&self) -> usize {
        let steps: usize = self
            .steps
            .iter()
            .map(|step| match step {
                Step::Dot { weights, scale, .. } | Step::Columns { weights, scale, .. } => {
                    weights.len() + scale.bias.len() * 4 + scale.factors.len() * 8
                }
                Step::Map { .. } => 256,
                Step::Copy { .. } => 0,
            })
            .sum();
        let initial: usize = self.initial.iter().map(|(_, values)| values.len()).sum();
        steps
            + initial
            + self.arena.len()
            + self.scratch.len() * 4
            + self.steps.len() * size_of::<Step>()
    }

    pub fn run(&mut self) -> u8 {
        let arena = &mut self.arena;
        for step in &self.steps {
            match step {
                Step::Copy {
                    from,
                    from_stride,
                    to,
                    to_stride,
                    length,
                    count,
                } => {
                    for i in 0..*count {
                        let from = from + i * from_stride;
                        arena.copy_within(from..from + length, to + i * to_stride);
                    }
                }
                Step::Dot {
                    input,
                    output,
                    weights,
                    scale,
                } => {
                    let sums = &mut self.scratch[..output.len()];
                    rows(weights, &arena[input.clone()], sums);
                    finish(&mut arena[output.clone()], sums, scale);
                }
                Step::Columns {
                    input,
                    output,
                    weights,
                    scale,
                } => {
                    let sums = &mut self.scratch[..output.len()];
                    columns(weights, &arena[input.clone()], sums);
                    finish(&mut arena[output.clone()], sums, scale);
                }
                Step::Map {
                    input,
                    output,
                    table,
                } => {
                    for (i, from) in input.clone().enumerate() {
                        arena[output + i] = table[usize::from(arena[from] as u8)];
                    }
                }
            }
        }
        arena[self.output] as u8
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        self.reset();
    }
}

pub(crate) fn rows(weights: &[i8], values: &[i8], sums: &mut [i32]) {
    for (sum, row) in sums.iter_mut().zip(weights.chunks_exact(values.len())) {
        *sum = row
            .iter()
            .zip(values)
            .map(|(&a, &b)| i32::from(i16::from(a) * i16::from(b)))
            .sum();
    }
}

pub(crate) fn columns(weights: &[i8], values: &[i8], sums: &mut [i32]) {
    sums.fill(0);
    let rows = values.chunks_exact(sums.len());
    for (row, weights) in rows.zip(weights.chunks_exact(sums.len())) {
        for ((sum, &a), &b) in sums.iter_mut().zip(row).zip(weights) {
            *sum += i32::from(i16::from(a) * i16::from(b));
        }
    }
}

pub(crate) fn finish(output: &mut [i8], sums: &[i32], scale: &Scale) {
    for (channel, (out, &sum)) in output.iter_mut().zip(sums).enumerate() {
        *out = scale.apply(channel, sum);
    }
}

pub(crate) struct Builder {
    pub codes: Vec<i32>,
    variables: HashMap<Vec<u8>, (usize, usize)>,
    handles: HashMap<usize, Vec<u8>>,
    steps: Vec<Step>,
    initial: Vec<(usize, Vec<i8>)>,
    pub arena: usize,
    left: usize,
}

impl Builder {
    pub fn new(root: &Table) -> Builder {
        let codes = root.tables(1);
        let codes = codes
            .iter()
            .map(|code| code.int(3).max(i32::from(code.byte(0))));
        Builder {
            codes: codes.collect(),
            variables: HashMap::new(),
            handles: HashMap::new(),
            steps: Vec::new(),
            initial: Vec::new(),
            arena: 0,
            left: MAX_MEMORY,
        }
    }

    pub fn code(&self, operator: &Table) -> Result<i32, String> {
        usize::try_from(operator.int(0))
            .ok()
            .and_then(|index| self.codes.get(index).copied())
            .ok_or_else(|| "an operator has no code".into())
    }

    pub fn spend(&mut self, bytes: usize) -> Result<(), String> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or("the model needs too much memory")?;
        Ok(())
    }

    fn reserve(&mut self, length: usize) -> usize {
        let at = self.arena;
        self.arena += length;
        at
    }

    pub fn tensors<'a>(
        &mut self,
        graph: &Table<'a>,
        buffers: &[Table<'a>],
    ) -> Result<Vec<Tensor<'a>>, String> {
        let tables = graph.tables(0);
        if tables.len() > MAX_TENSORS {
            return Err("the model has too many tensors".into());
        }
        self.spend((tables.len() + 1) * size_of::<Tensor>())?;
        tables
            .iter()
            .map(|table| {
                let quantization = table.table(4);
                let vector = |index, width| {
                    quantization
                        .and_then(|table| table.vector(index, width))
                        .unwrap_or(&[])
                };
                let (scales, zeros) = (vector(2, 4), vector(3, 8));
                self.spend(scales.len() + zeros.len())?;
                let shape = table.ints(0);
                if shape.len() > MAX_RANK {
                    return Err("a tensor has too many axes".into());
                }
                let shape = shape
                    .into_iter()
                    .map(|size| usize::try_from(size).ok().filter(|&size| size > 0))
                    .collect::<Option<Vec<usize>>>()
                    .ok_or("a tensor has a size that is not positive")?;
                let length = shape
                    .iter()
                    .try_fold(1usize, |length, &size| length.checked_mul(size))
                    .filter(|&length| length <= MAX_TENSOR)
                    .ok_or("a tensor is too large")?;
                let data = usize::try_from(table.int(2))
                    .ok()
                    .and_then(|index| buffers.get(index))
                    .and_then(|buffer| buffer.vector(0, 1))
                    .unwrap_or(&[]);
                let kind = table.byte(1);
                let width = match kind {
                    INT32 => 4,
                    INT8 | UINT8 => 1,
                    RESOURCE => 0,
                    _ => return Err(format!("tensor type {kind} is not supported")),
                };
                if !data.is_empty() && data.len() != length * width {
                    return Err("a constant has a wrong length".into());
                }
                let scales = scales.as_chunks::<4>().0;
                let zeros = zeros.as_chunks::<8>().0;
                let held = data.is_empty() && matches!(kind, INT8 | UINT8);
                if held {
                    self.spend(length)?;
                }
                Ok(Tensor {
                    at: if held { self.reserve(length) } else { 0 },
                    shape,
                    kind,
                    data,
                    scales: scales.iter().copied().map(f32::from_le_bytes).collect(),
                    zeros: zeros.iter().copied().map(i64::from_le_bytes).collect(),
                    axis: quantization.map_or(0, |table| table.int(6)),
                })
            })
            .collect()
    }

    fn start<'a>(&mut self, graph: &Table<'a>, buffers: &[Table<'a>]) -> Result<(), String> {
        let before = self.arena;
        let tensors = self.tensors(graph, buffers)?;
        self.arena = before;
        let mut names = HashMap::new();
        for operator in graph.tables(3) {
            match self.code(&operator)? {
                142 => {
                    let name = name(&operator)?;
                    self.spend(name.len() + 64)?;
                    names.insert(one(&operator.ints(2))?, name);
                }
                144 => {
                    let [handle, value] = operator.ints(1)[..] else {
                        return Err("an assignment has wrong inputs".into());
                    };
                    let name = names.get(&index(handle)?).ok_or("an unknown variable")?;
                    let value = tensor(&tensors, index(value)?)?;
                    if value.kind != INT8 || value.data.is_empty() {
                        return Err("an initial value is not constant".into());
                    }
                    if self.variables.contains_key(name) {
                        return Err("a variable has two initial values".into());
                    }
                    self.spend(name.len() + 2 * value.len())?;
                    let at = self.reserve(value.len());
                    self.variables.insert(name.clone(), (at, value.len()));
                    self.initial.push((at, signed(value.data)));
                }
                code => return Err(format!("operator {code} is not expected at the start")),
            }
        }
        Ok(())
    }

    fn variable(&self, handle: i32, length: usize) -> Result<usize, String> {
        self.handles
            .get(&index(handle)?)
            .and_then(|name| self.variables.get(name))
            .filter(|(_, size)| *size == length)
            .map(|(at, _)| *at)
            .ok_or_else(|| "a variable is unknown or has another size".into())
    }

    fn copy(&mut self, from: usize, to: usize, length: usize) {
        self.steps.push(Step::Copy {
            from,
            from_stride: 0,
            to,
            to_stride: 0,
            length,
            count: 1,
        });
    }

    fn operator(&mut self, operator: &Table, tensors: &mut [Tensor]) -> Result<(), String> {
        let code = self.code(operator)?;
        let inputs = operator.ints(1);
        let outputs = operator.ints(2);
        let options = operator.table(4);
        let option = |index| options.map_or(0, |options| options.int(index));
        let flag = |index| options.map_or(0, |options| options.byte(index));
        let input = |at: usize| -> Result<&Tensor, String> {
            tensor(
                tensors,
                index(*inputs.get(at).ok_or("an input is missing")?)?,
            )
        };
        let output = |at: usize| -> Result<&Tensor, String> {
            tensor(
                tensors,
                index(*outputs.get(at).ok_or("an output is missing")?)?,
            )
        };
        self.spend(size_of::<Step>() + 256)?;
        let held = |tensor: &Tensor| {
            if matches!(tensor.kind, INT8 | UINT8) && tensor.data.is_empty() {
                Ok(())
            } else {
                Err(format!("operator {code} uses a tensor of a wrong kind"))
            }
        };
        match code {
            142 => {
                let name = name(operator)?;
                self.spend(name.len())?;
                self.handles.insert(one(&outputs)?, name);
            }
            143 => {
                let to = output(0)?;
                held(to)?;
                let handle = *inputs.first().ok_or("an input is missing")?;
                let from = self.variable(handle, to.len())?;
                self.copy(from, to.at, to.len());
            }
            144 => {
                let from = input(1)?;
                held(from)?;
                let handle = *inputs.first().ok_or("an input is missing")?;
                let to = self.variable(handle, from.len())?;
                self.copy(from.at, to, from.len());
            }
            22 => {
                let (from, to) = (input(0)?, output(0)?);
                held(from)?;
                held(to)?;
                if from.len() != to.len() {
                    return Err("a reshape changes the size".into());
                }
                self.copy(from.at, to.at, to.len());
            }
            2 => {
                let to = output(0)?;
                held(to)?;
                let axis = axis(option(0), to)?;
                if flag(1) != 0 {
                    return Err("a concatenation has an activation".into());
                }
                self.spend(inputs.len() * size_of::<Step>())?;
                let mut at = 0;
                for i in 0..inputs.len() {
                    let from = input(i)?;
                    held(from)?;
                    same_except(from, to, axis)?;
                    if from.quantization()? != to.quantization()? {
                        return Err("a concatenation changes the quantization".into());
                    }
                    self.steps
                        .push(part(to, axis, at, from.shape[axis], (from, 0), false));
                    at += from.shape[axis];
                }
                if at != to.shape[axis] {
                    return Err("a concatenation has a wrong size".into());
                }
            }
            102 => {
                let from = input(0)?;
                held(from)?;
                let axis = axis(*constants(input(2)?)?.first().ok_or("no axis")?, from)?;
                self.spend(outputs.len() * size_of::<Step>())?;
                let mut at = 0;
                for i in 0..outputs.len() {
                    let to = output(i)?;
                    held(to)?;
                    same_except(to, from, axis)?;
                    let size = to.shape[axis];
                    if at + size > from.shape[axis] {
                        return Err("a split has a wrong size".into());
                    }
                    self.steps.push(part(from, axis, at, size, (to, 0), true));
                    at += size;
                }
                if at != from.shape[axis] {
                    return Err("a split has a wrong size".into());
                }
            }
            45 => {
                let (from, to) = (input(0)?, output(0)?);
                held(from)?;
                held(to)?;
                let begin = constants(input(1)?)?;
                let end = constants(input(2)?)?;
                let strides = constants(input(3)?)?;
                let rank = from.shape.len();
                if [begin.len(), end.len(), strides.len(), to.shape.len()] != [rank; 4]
                    || strides.iter().any(|&stride| stride != 1)
                    || (2..5).any(|index| option(index) != 0)
                    || flag(5) != 0
                {
                    return Err("a slice is not supported".into());
                }
                let mut cut = None;
                for (i, &size) in from.shape.iter().enumerate() {
                    let limit = |value: i32, masked: bool, default: usize| {
                        let size = size as i64;
                        let value = i64::from(value);
                        match (masked, value < 0) {
                            (true, _) => default,
                            (_, true) => (value + size).clamp(0, size) as usize,
                            (_, false) => value.min(size) as usize,
                        }
                    };
                    let first = limit(begin[i], option(0) >> i & 1 == 1, 0);
                    let last = limit(end[i], option(1) >> i & 1 == 1, size);
                    if first >= last || to.shape[i] != last - first {
                        return Err("a slice has a wrong size".into());
                    }
                    if (first, last) != (0, size) && cut.replace((i, first)).is_some() {
                        return Err("a slice cuts two axes".into());
                    }
                }
                let (axis, first) = cut.unwrap_or((0, 0));
                let step = part(from, axis, first, to.shape[axis], (to, 0), true);
                self.steps.push(step);
            }
            3 | 4 | 9 => {
                let (from, weights, bias, to) = (input(0)?, input(1)?, input(2)?, output(0)?);
                held(from)?;
                held(to)?;
                self.spend(weights.data.len() + to.len() * 12)?;
                let step = match code {
                    9 => {
                        if flag(1) != 0 || weights.shape != [to.len(), from.len()] {
                            return Err("a full connection is not supported".into());
                        }
                        dot(from, weights, bias, to, flag(0), 0)?
                    }
                    3 => {
                        let [count, height, width, depth] = weights.shape[..] else {
                            return Err("a convolution has wrong weights".into());
                        };
                        if from.shape != [1, height, width, depth]
                            || to.shape != [1, 1, 1, count]
                            || (flag(0) != 1 && (height, width) != (1, 1))
                        {
                            return Err("a convolution slides over its input".into());
                        }
                        dot(from, weights, bias, to, flag(3), 0)?
                    }
                    _ => {
                        let [1, height, 1, depth] = weights.shape[..] else {
                            return Err("a depthwise convolution has wrong weights".into());
                        };
                        if from.shape != [1, height, 1, depth]
                            || to.shape != [1, 1, 1, depth]
                            || (flag(0) != 1 && height != 1)
                            || option(3) != 1
                        {
                            return Err("a depthwise convolution slides over its input".into());
                        }
                        dot(from, weights, bias, to, flag(4), 3)?
                    }
                };
                self.steps.push(step);
            }
            14 => {
                let (from, to) = (input(0)?, output(0)?);
                held(from)?;
                held(to)?;
                let (scale, zero) = from.quantization()?;
                if from.len() != to.len() || to.quantization()? != (1.0 / 256.0, -128) {
                    return Err("a logistic has a wrong output".into());
                }
                let table = logistic(scale, zero);
                self.steps.push(map(from, to, table));
            }
            114 => {
                let (from, to) = (input(0)?, output(0)?);
                held(from)?;
                held(to)?;
                let ((before, low), (after, high)) = (from.quantization()?, to.quantization()?);
                if (from.kind, to.kind) != (INT8, UINT8)
                    || from.len() != to.len()
                    || before != after
                    || (low, high) != (-128, 0)
                {
                    return Err("a conversion is not supported".into());
                }
                let table = std::array::from_fn(|i| (i as u8 ^ 0x80) as i8);
                self.steps.push(map(from, to, table));
            }
            _ => return Err(format!("operator {code} is not supported")),
        }
        Ok(())
    }
}

pub(crate) fn weighted(
    from: &Tensor,
    weights: &Tensor,
    bias: &Tensor,
    to: &Tensor,
    activation: i8,
    axis: i32,
    rounding: Rounding,
) -> Result<(Vec<i8>, Scale), String> {
    let channels = bias.len();
    if weights.kind != INT8
        || weights.data.is_empty()
        || weights.zeros.iter().any(|&zero| zero != 0)
        || (weights.scales.len() != 1 && (weights.scales.len() != channels || weights.axis != axis))
    {
        return Err("the weights are not supported".into());
    }
    let values = signed(weights.data);
    let mut bias = constants(bias)?;
    let mut reach = Vec::with_capacity(channels);
    if !values.len().is_multiple_of(channels) {
        return Err("the bias has a wrong size".into());
    }
    let (scale, zero) = from.quantization()?;
    let (out_scale, out_zero) = to.quantization()?;
    let rows = values.len() / channels;
    let farthest = 128 + i64::from(zero).abs();
    for (channel, bias) in bias.iter_mut().enumerate() {
        let (first, step) = if axis == 0 {
            (channel * rows, 1)
        } else {
            (channel, channels)
        };
        let (mut sum, mut size) = (0i64, 0i64);
        for &value in values[first..].iter().step_by(step).take(rows) {
            sum += i64::from(value);
            size += i64::from(value).abs();
        }
        reach.push(i64::from(*bias).abs() + size * farthest);
        *bias = i32::try_from(i64::from(*bias) - i64::from(zero) * sum)
            .map_err(|_| "a sum can overflow")?;
    }
    let reals: Vec<f64> = (0..channels)
        .map(|channel| {
            let part = *weights.scales.get(channel).unwrap_or(&weights.scales[0]);
            let product = if weights.scales.len() == 1 && rounding == Rounding::Stock {
                f64::from(scale * part)
            } else {
                f64::from(scale) * f64::from(part)
            };
            product / f64::from(out_scale)
        })
        .collect();
    let factors = reals.iter().map(|&real| factor(real));
    let factors = factors.collect::<Result<Vec<_>, _>>()?;
    let fits =
        |(&most, &(_, shift)): (&i64, &(i32, i32))| most <= i64::from(i32::MAX) >> shift.max(0);
    if !reach.iter().zip(&factors).all(fits) {
        return Err("a sum can overflow".into());
    }
    let reals = if rounding == Rounding::Once {
        reals
    } else {
        Vec::new()
    };
    let (low, high) = range(activation, out_scale, out_zero)?;
    let scale = Scale {
        bias,
        factors,
        reals,
        zero: out_zero,
        low,
        high,
    };
    Ok((values, scale))
}

pub(crate) fn range(activation: i8, scale: f32, zero: i32) -> Result<(i32, i32), String> {
    let low = zero.clamp(-128, 127);
    match activation {
        0 => Ok((-128, 127)),
        1 => Ok((low, 127)),
        3 => {
            let six = zero.saturating_add((6.0 / scale).round() as i32);
            Ok((low, six.clamp(low, 127)))
        }
        _ => Err(format!("activation {activation} is not supported")),
    }
}

fn dot(
    from: &Tensor,
    weights: &Tensor,
    bias: &Tensor,
    to: &Tensor,
    activation: i8,
    axis: i32,
) -> Result<Step, String> {
    if bias.len() != to.len() {
        return Err("the bias has a wrong size".into());
    }
    let (weights, scale) = weighted(from, weights, bias, to, activation, axis, Rounding::Stock)?;
    let (input, output) = (from.place(), to.place());
    Ok(if axis == 0 {
        Step::Dot {
            input,
            output,
            weights,
            scale,
        }
    } else {
        Step::Columns {
            input,
            output,
            weights,
            scale,
        }
    })
}

fn map(from: &Tensor, to: &Tensor, table: [i8; 256]) -> Step {
    Step::Map {
        input: from.place(),
        output: to.at,
        table: Box::new(table),
    }
}

fn part(
    whole: &Tensor,
    axis: usize,
    first: usize,
    size: usize,
    (piece, offset): (&Tensor, usize),
    out: bool,
) -> Step {
    let count = whole.shape[..axis].iter().product();
    let inner: usize = whole.shape[axis + 1..].iter().product();
    let length = size * inner;
    let stride = whole.shape[axis] * inner;
    let (at, near) = (whole.at + first * inner, piece.at + offset);
    let (from, from_stride, to, to_stride) = if out {
        (at, stride, near, length)
    } else {
        (near, length, at, stride)
    };
    Step::Copy {
        from,
        from_stride,
        to,
        to_stride,
        length,
        count,
    }
}

fn same_except(a: &Tensor, b: &Tensor, axis: usize) -> Result<(), String> {
    let equal = a.shape.len() == b.shape.len()
        && (0..a.shape.len()).all(|i| i == axis || a.shape[i] == b.shape[i]);
    if equal {
        Ok(())
    } else {
        Err("the sizes of a joined tensor differ".into())
    }
}

fn axis(value: i32, tensor: &Tensor) -> Result<usize, String> {
    let rank = tensor.shape.len() as i64;
    let value = i64::from(value);
    let value = if value < 0 { value + rank } else { value };
    if (0..rank).contains(&value) {
        Ok(value as usize)
    } else {
        Err("an axis is out of range".into())
    }
}

pub(crate) fn index(value: i32) -> Result<usize, String> {
    usize::try_from(value).map_err(|_| "a tensor is missing".into())
}

pub(crate) fn one(values: &[i32]) -> Result<usize, String> {
    match values {
        [value] => index(*value),
        _ => Err("exactly one tensor is expected".into()),
    }
}

pub(crate) fn tensor<'a, 'b>(
    tensors: &'a [Tensor<'b>],
    index: usize,
) -> Result<&'a Tensor<'b>, String> {
    tensors
        .get(index)
        .ok_or_else(|| "a tensor is missing".into())
}

fn name(operator: &Table) -> Result<Vec<u8>, String> {
    operator
        .table(4)
        .and_then(|options| options.vector(1, 1))
        .map(<[u8]>::to_vec)
        .ok_or_else(|| "a variable has no name".into())
}

fn constants(tensor: &Tensor) -> Result<Vec<i32>, String> {
    if tensor.kind == INT32 && !tensor.data.is_empty() {
        Ok(ints(tensor.data))
    } else {
        Err("a parameter is not constant".into())
    }
}

fn signed(data: &[u8]) -> Vec<i8> {
    data.iter().map(|&value| value as i8).collect()
}

pub(crate) fn factor(value: f64) -> Result<(i32, i32), String> {
    if !(value.is_finite() && value > 0.0) {
        return Err("a scale is out of range".into());
    }
    let mut shift = 0;
    let mut part = value;
    while part >= 1.0 {
        part /= 2.0;
        shift += 1;
    }
    while part < 0.5 {
        part *= 2.0;
        shift -= 1;
    }
    let mut multiplier = (part * (1i64 << 31) as f64).round() as i64;
    if multiplier == 1 << 31 {
        multiplier /= 2;
        shift += 1;
    }
    if shift < -31 {
        return Ok((0, 0));
    }
    if shift > 30 {
        return Err("a scale is out of range".into());
    }
    Ok((multiplier as i32, shift))
}

pub(crate) fn rescale(value: i32, multiplier: i32, shift: i32) -> i32 {
    let value = value.wrapping_shl(shift.max(0) as u32);
    let product = i64::from(value) * i64::from(multiplier);
    let nudge = if product >= 0 { 1 << 30 } else { 1 - (1 << 30) };
    let high = ((product + nudge) / (1 << 31)) as i32;
    let right = (-shift).max(0) as u32;
    let mask = ((1i64 << right) - 1) as i32;
    let rest = high & mask;
    let threshold = (mask >> 1) + i32::from(high < 0);
    (high >> right) + i32::from(rest > threshold)
}

pub(crate) fn logistic(scale: f32, zero: i32) -> [i8; 256] {
    std::array::from_fn(|i| {
        let value = scale * (i32::from(i as u8 as i8) - zero) as f32;
        let probability = 1.0 / (1.0 + (-value).exp());
        ((probability * 256.0).round() as i32 - 128).clamp(-128, 127) as i8
    })
}
