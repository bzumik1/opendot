use std::hint::black_box;

use crate::frontend::CHANNELS;
use crate::model::{
    Builder, INT8, Rounding, Scale, Tensor, columns, factor, finish, index, logistic, one, range,
    rescale, rows, tensor, weighted,
};
use crate::table::Table;

const FEATURE_SCALE: f32 = 26.0 / 255.0;
const ZERO: i8 = -128;
const MAX_COST: usize = 32_000_000;
const VERSIONS: [(i32, i32); 6] = [(0, 2), (3, 3), (4, 3), (9, 4), (14, 2), (22, 1)];

#[derive(Clone)]
struct Slide {
    from: usize,
    to: usize,
    input: [usize; 3],
    output: [usize; 3],
    kernel: [usize; 2],
    stride: [usize; 2],
    dilation: [usize; 2],
    before: [usize; 2],
    depthwise: bool,
    weights: Vec<i8>,
    scale: Scale,
    fill: i8,
}

impl Slide {
    fn patch(&self) -> usize {
        self.kernel[0] * self.kernel[1] * self.input[2]
    }

    fn apply(&self, patch: &[i8], sums: &mut [i32], out: &mut [i8]) {
        let sums = &mut sums[..out.len()];
        if self.depthwise {
            columns(&self.weights, patch, sums);
        } else {
            rows(&self.weights, patch, sums);
        }
        finish(out, sums, &self.scale);
    }

    fn gather(&self, values: &[i8], at: [usize; 2], patch: &mut [i8]) {
        let [height, width, depth] = self.input;
        patch.fill(self.fill);
        for (i, cell) in patch.chunks_exact_mut(depth).enumerate() {
            let place = |axis: usize, step: usize, size: usize| {
                (at[axis] * self.stride[axis] + step * self.dilation[axis])
                    .checked_sub(self.before[axis])
                    .filter(|&place| place < size)
            };
            let row = place(0, i / self.kernel[1], height);
            let column = place(1, i % self.kernel[1], width);
            if let (Some(row), Some(column)) = (row, column) {
                let from = (row * width + column) * depth;
                cell.copy_from_slice(&values[from..from + depth]);
            }
        }
    }

    fn run(&self, arena: &mut [i8], patch: &mut [i8], sums: &mut [i32]) {
        let [height, width, depth] = self.output;
        let patch = &mut patch[..self.patch()];
        let from = self.from..self.from + self.input.iter().product::<usize>();
        for row in 0..height {
            for column in 0..width {
                self.gather(&arena[from.clone()], [row, column], patch);
                let to = self.to + (row * width + column) * depth;
                self.apply(patch, sums, &mut arena[to..to + depth]);
            }
        }
    }
}

struct Sum {
    from: [(usize, i32, (i32, i32)); 2],
    to: usize,
    length: usize,
    factor: (i32, i32),
    zero: i32,
    low: i32,
    high: i32,
}

enum Layer {
    Slide(Slide),
    Sum(Sum),
    Copy(usize, usize, usize),
    Map(usize, usize, usize, Box<[i8; 256]>),
}

impl Layer {
    fn cost(&self) -> usize {
        match self {
            Layer::Slide(slide) => slide.weights.len() * slide.output[0] * slide.output[1],
            Layer::Sum(_) | Layer::Copy(..) | Layer::Map(..) => 0,
        }
    }
}

pub struct Window {
    layers: Vec<Layer>,
    arena: Vec<i8>,
    patch: Vec<i8>,
    sums: Vec<i32>,
    input: usize,
    rows: usize,
    output: usize,
}

impl Window {
    pub fn parse(data: &[u8]) -> Result<Window, String> {
        let root = Table::root(data, b"TFL3").ok_or("not a TensorFlow Lite model")?;
        let buffers = root.tables(4);
        let graphs = root.tables(2);
        let [main] = &graphs[..] else {
            return Err("the model does not have one graph".into());
        };
        let mut builder = Builder::new(&root);
        let versions: Vec<i32> = root
            .tables(1)
            .iter()
            .map(|code| if code.has(2) { code.int(2) } else { 1 })
            .collect();
        let tensors = builder.tensors(main, &buffers)?;
        let input = one(&main.ints(1))?;
        let output = one(&main.ints(2))?;
        let mut ready = vec![false; tensors.len()];
        let source = tensor(&tensors, input)?;
        let (scale, zero) = source.quantization()?;
        if source.kind != INT8
            || !source.data.is_empty()
            || (scale - FEATURE_SCALE).abs() > 1e-6
            || zero != i32::from(ZERO)
        {
            return Err("the model input does not hold features".into());
        }
        let rows = match source.shape[..] {
            [1, rows, 1, CHANNELS] | [1, rows, CHANNELS, 1] => rows,
            _ => return Err("the model input is not a window of 40 features".into()),
        };
        ready[input] = true;
        let mut layers = Vec::new();
        for operator in main.tables(3) {
            builder.spend(size_of::<Layer>() + 256)?;
            let code = builder.code(&operator)?;
            let version = usize::try_from(operator.int(0))
                .ok()
                .and_then(|index| versions.get(index))
                .copied();
            if VERSIONS
                .iter()
                .any(|&(known, only)| known == code && version != Some(only))
            {
                return Err(format!("operator {code} has another version"));
            }
            layers.push(layer(&mut builder, code, &operator, &tensors, &mut ready)?);
        }
        if layers.iter().map(Layer::cost).sum::<usize>() > MAX_COST {
            return Err("the model needs too much work".into());
        }
        let result = tensor(&tensors, output)?;
        if !ready[output]
            || result.kind != INT8
            || result.len() != 1
            || result.quantization()? != (1.0 / 256.0, i32::from(ZERO))
        {
            return Err("the model output is not one probability".into());
        }
        let slides = layers.iter().filter_map(|layer| match layer {
            Layer::Slide(slide) => Some((slide.patch(), slide.output[2])),
            _ => None,
        });
        let (patch, sums) = slides.fold((0, 0), |(a, b), (c, d)| (a.max(c), b.max(d)));
        builder.spend(patch + 4 * sums)?;
        Ok(Window {
            layers,
            arena: vec![0; builder.arena],
            patch: vec![0; patch],
            sums: vec![0; sums],
            input: source.at,
            rows,
            output: result.at,
        })
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn input(&mut self) -> &mut [i8] {
        &mut self.arena[self.input..self.input + self.rows * CHANNELS]
    }

    pub fn reset(&mut self) {
        self.arena.fill(0);
        self.patch.fill(0);
        self.sums.fill(0);
        black_box(&self.arena);
        black_box(&self.patch);
        black_box(&self.sums);
    }

    pub fn multiplications(&self) -> usize {
        self.layers.iter().map(Layer::cost).sum()
    }

    pub fn memory(&self) -> usize {
        let layer = |layer: &Layer| match layer {
            Layer::Slide(slide) => slide.weights.len() + slide.scale.memory(),
            Layer::Map(..) => 256,
            Layer::Sum(_) | Layer::Copy(..) => 0,
        };
        self.layers.iter().map(layer).sum::<usize>()
            + self.layers.len() * size_of::<Layer>()
            + self.arena.len()
            + self.patch.len()
            + 4 * self.sums.len()
    }

    pub fn run(&mut self) -> u8 {
        let arena = &mut self.arena;
        for layer in &self.layers {
            match layer {
                Layer::Slide(slide) => slide.run(arena, &mut self.patch, &mut self.sums),
                Layer::Sum(sum) => {
                    for i in 0..sum.length {
                        let [a, b] = sum.from.map(|(from, zero, (multiplier, shift))| {
                            let value = (i32::from(arena[from + i]) - zero) << 20;
                            rescale(value, multiplier, shift)
                        });
                        let (multiplier, shift) = sum.factor;
                        let value = rescale(a + b, multiplier, shift) + sum.zero;
                        arena[sum.to + i] = value.clamp(sum.low, sum.high) as i8;
                    }
                }
                Layer::Copy(from, to, length) => arena.copy_within(*from..from + length, *to),
                Layer::Map(from, to, length, table) => {
                    for i in 0..*length {
                        arena[to + i] = table[usize::from(arena[from + i] as u8)];
                    }
                }
            }
        }
        score(arena[self.output])
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.reset();
    }
}

struct Stage {
    slide: Slide,
    kept: Vec<i8>,
    wait: usize,
}

pub struct Stream {
    stages: Vec<Stage>,
    table: Box<[i8; 256]>,
    primed: Vec<(Vec<i8>, usize)>,
    row: Vec<i8>,
    next: Vec<i8>,
    sums: Vec<i32>,
    hop: usize,
    rows: usize,
}

impl Stream {
    pub fn parse(data: &[u8]) -> Result<Stream, String> {
        let mut window = Window::parse(data)?;
        let layers = std::mem::take(&mut window.layers);
        let mut stages = Vec::new();
        let mut table = None;
        let mut at = window.input;
        let mut shape = [window.rows, 1, CHANNELS];
        let mut hop = 1;
        for layer in layers {
            let refused = "the model cannot run step by step";
            if table.is_some() {
                return Err(refused.into());
            }
            match layer {
                Layer::Slide(slide) => {
                    let [height, width, _] = slide.input;
                    let (kernel, stride) = (slide.kernel[0], slide.stride[0]);
                    if slide.from != at
                        || slide.input != shape
                        || width != 1
                        || slide.kernel[1] != 1
                        || slide.dilation != [1, 1]
                        || (slide.output[0] - 1) * stride + kernel != height
                    {
                        return Err(refused.into());
                    }
                    hop = usize::checked_mul(hop, stride)
                        .filter(|&hop| hop <= window.rows)
                        .ok_or(refused)?;
                    (at, shape) = (slide.to, slide.output);
                    stages.push(Stage {
                        kept: vec![0; slide.patch()],
                        wait: kernel,
                        slide,
                    });
                }
                Layer::Map(from, to, 1, map) if from == at && shape == [1, 1, 1] => {
                    at = to;
                    table = Some(map);
                }
                _ => return Err(refused.into()),
            }
        }
        let table = table
            .filter(|_| at == window.output)
            .ok_or("the model does not end with a logistic")?;
        let widest = stages.iter().map(|stage| stage.slide.output[2]).max();
        let widest = widest.unwrap_or(0).max(CHANNELS);
        let mut stream = Stream {
            stages,
            table,
            primed: Vec::new(),
            row: vec![0; widest],
            next: vec![0; widest],
            sums: vec![0; widest],
            hop,
            rows: window.rows,
        };
        let scores = (0..window.rows)
            .filter(|_| stream.push(&[ZERO; CHANNELS]).is_some())
            .count();
        if scores != 1 {
            return Err("the model does not fill its window once".into());
        }
        let primed = |stage: &Stage| (stage.kept.clone(), stage.wait);
        stream.primed = stream.stages.iter().map(primed).collect();
        Ok(stream)
    }

    pub fn hop(&self) -> usize {
        self.hop
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn multiplications(&self) -> usize {
        let mut every = 1;
        self.stages.iter().fold(0, |sum, stage| {
            every *= stage.slide.stride[0];
            sum + stage.slide.weights.len() * self.hop / every
        })
    }

    pub fn memory(&self) -> usize {
        let stage = |stage: &Stage| {
            let slide = &stage.slide;
            2 * stage.kept.len() + slide.weights.len() + slide.scale.memory() + size_of::<Stage>()
        };
        self.stages.iter().map(stage).sum::<usize>() + 6 * self.row.len() + 256
    }

    pub fn reset(&mut self) {
        for (stage, (kept, wait)) in self.stages.iter_mut().zip(&self.primed) {
            stage.kept.copy_from_slice(kept);
            stage.wait = *wait;
            black_box(&stage.kept);
        }
        self.row.fill(0);
        self.next.fill(0);
        self.sums.fill(0);
        black_box(&self.row);
        black_box(&self.next);
        black_box(&self.sums);
    }

    pub fn push(&mut self, features: &[i8; CHANNELS]) -> Option<u8> {
        self.row[..CHANNELS].copy_from_slice(features);
        for stage in &mut self.stages {
            let depth = stage.slide.input[2];
            let last = stage.kept.len() - depth;
            stage.kept.copy_within(depth.., 0);
            stage.kept[last..].copy_from_slice(&self.row[..depth]);
            stage.wait -= 1;
            if stage.wait > 0 {
                return None;
            }
            stage.wait = stage.slide.stride[0];
            let out = &mut self.next[..stage.slide.output[2]];
            stage.slide.apply(&stage.kept, &mut self.sums, out);
            std::mem::swap(&mut self.row, &mut self.next);
        }
        Some(score(self.table[usize::from(self.row[0] as u8)]))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.reset();
    }
}

fn score(value: i8) -> u8 {
    (i16::from(value) + 128) as u8
}

fn volume(tensor: &Tensor) -> Result<[usize; 3], String> {
    match tensor.shape[..] {
        [1, height, width, depth] => Ok([height, width, depth]),
        _ => Err("a tensor does not have four axes".into()),
    }
}

fn suited(from: &Tensor, weights: &Tensor, bias: &Tensor) -> Result<(), String> {
    if bias.scales.len() > 1 && bias.axis != 0 {
        return Err("a bias has scales along another axis".into());
    }
    let (scale, _) = from.quantization()?;
    let same = |(&part, &have): (&f32, &f32)| {
        let (due, have) = (f64::from(scale) * f64::from(part), f64::from(have));
        (have - due).abs() <= 1e-6 * have.abs().max(due.abs())
    };
    if weights.scales.len() == bias.scales.len()
        && weights.scales.iter().zip(&bias.scales).all(same)
        && bias.zeros.iter().all(|&zero| zero == 0)
    {
        Ok(())
    } else {
        Err("a bias has another scale than its layer".into())
    }
}

fn layer(
    builder: &mut Builder,
    code: i32,
    operator: &Table,
    tensors: &[Tensor],
    ready: &mut [bool],
) -> Result<Layer, String> {
    let inputs = operator.ints(1);
    let options = operator.table(4);
    let option = |index| options.map_or(0, |options| options.int(index));
    let flag = |index| options.map_or(0, |options| options.byte(index));
    let input = |at: usize| -> Result<&Tensor, String> {
        tensor(
            tensors,
            index(*inputs.get(at).ok_or("an input is missing")?)?,
        )
    };
    let given = |at: usize| -> Result<&Tensor, String> {
        let place = index(*inputs.get(at).ok_or("an input is missing")?)?;
        if ready.get(place) == Some(&true) {
            tensor(tensors, place)
        } else {
            Err("an input is used before it exists".into())
        }
    };
    let result = one(&operator.ints(2))?;
    let to = tensor(tensors, result)?;
    if to.kind != INT8 || !to.data.is_empty() || ready[result] {
        return Err("an output cannot be written".into());
    }
    let from = given(0)?;
    let layer = match code {
        0 => {
            let second = given(1)?;
            if from.shape != to.shape || second.shape != to.shape {
                return Err("a sum changes the shape".into());
            }
            let ((a, low), (b, high)) = (from.quantization()?, second.quantization()?);
            let (scale, zero) = to.quantization()?;
            let twice = 2.0 * f64::from(a.max(b));
            let part = |scale: f32| factor(f64::from(scale) / twice);
            let total = factor(twice / (f64::from(1 << 20) * f64::from(scale)))?;
            if total.1 > 0 {
                return Err("a sum has a wrong scale".into());
            }
            let (least, most) = range(flag(0), scale, zero)?;
            Layer::Sum(Sum {
                from: [(from.at, low, part(a)?), (second.at, high, part(b)?)],
                to: to.at,
                length: to.len(),
                factor: total,
                zero,
                low: least,
                high: most,
            })
        }
        3 | 4 => {
            let (weights, bias) = (input(1)?, input(2)?);
            suited(from, weights, bias)?;
            let (source, target) = (volume(from)?, volume(to)?);
            let depthwise = code == 4;
            let at = usize::from(depthwise);
            let sizes = match weights.shape[..] {
                [count, height, width, depth]
                    if [count, depth] == [target[2], source[2]] && !depthwise =>
                {
                    [height, width]
                }
                [1, height, width, depth]
                    if [depth; 2] == [target[2], source[2]] && depthwise && option(3) == 1 =>
                {
                    [height, width]
                }
                _ => return Err("a convolution has wrong weights".into()),
            };
            if bias.len() != target[2] {
                return Err("the bias has a wrong size".into());
            }
            let positive = |value: i32| {
                let value = usize::try_from(value).map_err(|_| "a step is negative")?;
                match value {
                    0 => Err("a step is zero"),
                    1..=1024 => Ok(value),
                    _ => Err("a step is too large"),
                }
            };
            let spread = |index| match options {
                Some(options) if options.has(index) => positive(options.int(index)),
                _ => Ok(1),
            };
            let stride = [positive(option(2))?, positive(option(1))?];
            let dilation = [spread(5 + at)?, spread(4 + at)?];
            let mut before = [0; 2];
            for axis in 0..2 {
                let reach = (sizes[axis] - 1) * dilation[axis] + 1;
                let size = source[axis];
                let count = match flag(0) {
                    0 => {
                        let count = size.div_ceil(stride[axis]);
                        before[axis] =
                            ((count - 1) * stride[axis] + reach).saturating_sub(size) / 2;
                        count
                    }
                    1 if reach <= size => (size - reach) / stride[axis] + 1,
                    _ => return Err("a convolution does not fit its input".into()),
                };
                if count != target[axis] {
                    return Err("a convolution has a wrong output".into());
                }
            }
            builder.spend(weights.data.len() + target[2] * 12)?;
            let axis = if depthwise { 3 } else { 0 };
            let (values, scale) =
                weighted(from, weights, bias, to, flag(3 + at), axis, Rounding::Twice)?;
            Layer::Slide(Slide {
                from: from.at,
                to: to.at,
                input: source,
                output: target,
                kernel: sizes,
                stride,
                dilation,
                before,
                depthwise,
                weights: values,
                scale,
                fill: from.quantization()?.1 as i8,
            })
        }
        9 => {
            let (weights, bias) = (input(1)?, input(2)?);
            if [flag(1), flag(2)] != [0; 2]
                || weights.shape != [to.len(), from.len()]
                || bias.len() != to.len()
            {
                return Err("a full connection is not supported".into());
            }
            suited(from, weights, bias)?;
            builder.spend(weights.data.len() + to.len() * 12)?;
            let (values, scale) = weighted(from, weights, bias, to, flag(0), 0, Rounding::Once)?;
            let source = volume(from).unwrap_or([1, 1, from.len()]);
            Layer::Slide(Slide {
                from: from.at,
                to: to.at,
                input: source,
                output: [1, 1, to.len()],
                kernel: [source[0], source[1]],
                stride: [1, 1],
                dilation: [1, 1],
                before: [0, 0],
                depthwise: false,
                weights: values,
                scale,
                fill: from.quantization()?.1 as i8,
            })
        }
        14 => {
            let (scale, zero) = from.quantization()?;
            if from.len() != to.len() || to.quantization()? != (1.0 / 256.0, i32::from(ZERO)) {
                return Err("a logistic has a wrong output".into());
            }
            let table = Box::new(logistic(scale, zero));
            Layer::Map(from.at, to.at, to.len(), table)
        }
        22 => {
            if from.len() != to.len() || from.quantization()? != to.quantization()? {
                return Err("a reshape changes the values".into());
            }
            Layer::Copy(from.at, to.at, to.len())
        }
        _ => return Err(format!("operator {code} is not supported")),
    };
    ready[result] = true;
    Ok(layer)
}
