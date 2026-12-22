use crate::level::{median, power};

pub const BEACON_SECONDS: f64 = 0.1024;
const BLOCKS_PER_SECOND: u32 = 1000;
const THRESHOLD: f64 = 10.0;
const SMALLEST_FLOOR: f64 = 1e-14;
const JOIN_BLOCKS: usize = 2;
const LONGEST_SECONDS: f64 = 0.05;
const SHORTEST_PERIOD: f64 = 0.01;
const LONGEST_PERIOD: f64 = 1.0;
const MIN_EVENTS: usize = 8;
const REGULAR: f64 = 0.8;
const TOLERANCE: f64 = 0.1;
const BEACON_TOLERANCE: f64 = 0.01;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Impulses {
    pub events: usize,
    pub long_events: usize,
    pub per_second: f64,
    pub duty: f64,
    pub peak: f64,
    pub excess: Option<f64>,
    pub period: Option<f64>,
    pub beacon: bool,
}

struct Event {
    first: usize,
    last: usize,
}

pub fn measure(samples: &[f64], rate: u32) -> Impulses {
    let steps: Vec<f64> = samples.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let size = (rate / BLOCKS_PER_SECOND) as usize;
    let powers: Vec<f64> = steps.chunks_exact(size).map(power).collect();
    let floor = median(&mut powers.clone()).max(SMALLEST_FLOOR);
    let limit = THRESHOLD * floor;

    let mut events: Vec<Event> = Vec::new();
    for (block, _) in powers.iter().enumerate().filter(|(_, p)| **p > limit) {
        match events.last_mut() {
            Some(event) if block - event.last <= JOIN_BLOCKS => event.last = block,
            _ => events.push(Event {
                first: block,
                last: block,
            }),
        }
    }
    let seconds = |blocks: usize| (blocks * size) as f64 / f64::from(rate);
    let (short, long): (Vec<Event>, Vec<Event>) = events
        .into_iter()
        .partition(|event| seconds(event.last + 1 - event.first) <= LONGEST_SECONDS);

    let mut peak = 0f64;
    let mut loud = Vec::with_capacity(short.len());
    let mut onsets = Vec::with_capacity(short.len());
    let mut blocks = 0;
    for event in &short {
        let range = event.first * size..(event.last + 1) * size;
        peak = samples[range.start..=range.end]
            .iter()
            .fold(peak, |peak, x| peak.max(x.abs()));
        loud.push(
            powers[event.first..=event.last]
                .iter()
                .copied()
                .fold(0.0, f64::max),
        );
        let onset = steps[range.clone()]
            .iter()
            .position(|step| step * step > limit);
        onsets.push((range.start + onset.unwrap_or(0)) as f64 / f64::from(rate));
        blocks += event.last + 1 - event.first;
    }
    let period = period(&onsets);
    let duration = samples.len() as f64 / f64::from(rate);
    Impulses {
        events: short.len(),
        long_events: long.len(),
        per_second: short.len() as f64 / duration,
        duty: seconds(blocks) / duration,
        peak,
        excess: (!loud.is_empty()).then(|| 10.0 * (median(&mut loud) / floor).log10()),
        period,
        beacon: period
            .is_some_and(|p| (p - BEACON_SECONDS).abs() <= BEACON_TOLERANCE * BEACON_SECONDS),
    }
}

fn period(onsets: &[f64]) -> Option<f64> {
    if onsets.len() < MIN_EVENTS {
        return None;
    }
    let gaps: Vec<f64> = onsets.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let typical = median(&mut gaps.clone());
    if !(SHORTEST_PERIOD..=LONGEST_PERIOD).contains(&typical) {
        return None;
    }
    let (mut regular, mut time, mut count) = (0, 0.0, 0.0);
    for gap in &gaps {
        let number = (gap / typical).round();
        if number >= 1.0 && (gap / typical - number).abs() <= TOLERANCE {
            regular += 1;
            time += gap;
            count += number;
        }
    }
    (f64::from(regular) >= REGULAR * gaps.len() as f64).then_some(time / count)
}
