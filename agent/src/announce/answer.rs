use super::{Report, Shared, Target, Task, deck::shape, failed, log_start, millis, output_failed};
use crate::{
    http_source::{self, Limits, Refusal},
    output::Order,
    pcm::{Format, Sink},
    speech::Feed,
    wav::{DecodeError, Decoder},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) const EARLY_RESPONSE: Duration = Duration::from_secs(30);
pub(super) const EARLY_STALL: Duration = Duration::from_secs(20);

const QUEUE: Duration = Duration::from_secs(2);
const MAX_QUEUE_BYTES: usize = 256 * 1024;
const FIRST: Duration = Duration::from_millis(100);
const STEP: Duration = Duration::from_millis(10);
const DRY: Duration = Duration::from_millis(20);
const MARGIN: Duration = Duration::from_millis(20);
const AHEAD: Duration = Duration::from_millis(50);
const REFILL: Duration = Duration::from_millis(300);
const SLICE: Duration = Duration::from_millis(5);
const FED_FORMAT: Format = Format {
    rate: 16_000,
    channels: 1,
};
const FED_BYTES: usize = 1024 * 1024;

fn bytes(format: Format, length: Duration) -> usize {
    let frames = u128::from(format.rate) * length.as_millis() / 1000;
    frames as usize * format.frame_bytes()
}

fn length(format: Format, bytes: usize) -> Duration {
    Duration::from_secs_f64((bytes / format.frame_bytes()) as f64 / f64::from(format.rate))
}

#[derive(Default)]
struct Fill {
    format: Option<Format>,
    pcm: VecDeque<u8>,
    limit: usize,
    response: Option<Instant>,
    first: Option<Instant>,
    end: Option<Result<(), String>>,
    closed: bool,
    deadline: Option<Instant>,
}

impl Fill {
    fn ready(&self, held: usize) -> usize {
        match self.end {
            Some(_) => self.pcm.len(),
            None => self.pcm.len().saturating_sub(held),
        }
    }

    fn finish(&mut self, end: Result<(), &str>) {
        self.end.get_or_insert_with(|| end.map_err(str::to_owned));
    }

    fn expire(&mut self) {
        if self.deadline.is_some_and(|limit| Instant::now() >= limit) {
            self.finish(Err("the sound from Home Assistant stalled"));
        }
    }
}

#[derive(Default)]
pub(super) struct Queue {
    fill: Mutex<Fill>,
    changed: Condvar,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Fill> {
        self.fill.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, fill: MutexGuard<'a, Fill>, limit: Duration) -> MutexGuard<'a, Fill> {
        let waited = self.changed.wait_timeout(fill, limit);
        waited.unwrap_or_else(PoisonError::into_inner).0
    }

    fn open(&self, format: Format, response: Instant) {
        let mut fill = self.lock();
        fill.limit = bytes(format, QUEUE).min(MAX_QUEUE_BYTES);
        let limit = fill.limit;
        fill.pcm.reserve_exact(limit);
        fill.format = Some(format);
        fill.response = Some(response);
    }

    fn push(&self, block: &[u8]) -> bool {
        let full = |fill: &mut Fill| !fill.closed && fill.pcm.len() + block.len() > fill.limit;
        let waited = self.changed.wait_while(self.lock(), full);
        let mut fill = waited.unwrap_or_else(PoisonError::into_inner);
        if fill.closed {
            return false;
        }
        fill.first.get_or_insert_with(Instant::now);
        fill.pcm.extend(block);
        self.changed.notify_all();
        true
    }

    fn offer(&self, block: &[u8], stall: Duration) -> bool {
        let mut fill = self.lock();
        fill.expire();
        if fill.closed || fill.end.is_some() {
            return false;
        }
        let kept = fill.pcm.len() + block.len() <= fill.limit;
        if kept {
            let now = Instant::now();
            fill.first.get_or_insert(now);
            fill.deadline = Some(now + stall);
            fill.pcm.extend(block);
        } else {
            fill.finish(Err("the sound came faster than it can be played"));
        }
        self.changed.notify_all();
        kept
    }

    fn settle(&self, end: impl FnOnce(&Fill) -> Result<(), &'static str>) {
        let mut fill = self.lock();
        let end = end(&fill);
        fill.finish(end);
        self.changed.notify_all();
    }

    fn take(&self, mut fill: MutexGuard<'_, Fill>, count: usize) -> Vec<u8> {
        let piece = fill.pcm.drain(..count).collect();
        self.changed.notify_all();
        piece
    }
}

struct Fed {
    queue: Arc<Queue>,
    stall: Duration,
}

impl Feed for Fed {
    fn push(&self, pcm: &[u8]) -> bool {
        self.queue.offer(pcm, self.stall)
    }

    fn end(self: Box<Self>) {
        self.queue.settle(|fill| match fill.first {
            Some(_) => Ok(()),
            None => Err("no audio in the stream"),
        });
    }
}

impl Drop for Fed {
    fn drop(&mut self) {
        self.queue
            .settle(|_| Err("the sound from Home Assistant stopped"));
    }
}

pub(super) fn fed(limits: Limits) -> (Arc<Queue>, Box<dyn Feed>) {
    let queue = Arc::new(Queue::default());
    let now = Instant::now();
    *queue.lock() = Fill {
        format: Some(FED_FORMAT),
        limit: FED_BYTES,
        response: Some(now),
        deadline: Some(now + limits.response),
        ..Fill::default()
    };
    let feed = Fed {
        queue: Arc::clone(&queue),
        stall: limits.stall,
    };
    (queue, Box::new(feed))
}

struct Reader {
    queue: Arc<Queue>,
    target: Target,
    limits: Limits,
    early: bool,
    cancel: Arc<AtomicBool>,
    hold: Arc<OnceLock<Instant>>,
    order: Order,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut fill = self.queue.lock();
        fill.end
            .get_or_insert_with(|| Err("the stream reader stopped".into()));
        self.queue.changed.notify_all();
    }
}

impl Reader {
    fn run(self) {
        let end = self.read();
        self.queue.lock().end = Some(end);
    }

    fn read(&self) -> Result<(), String> {
        let address = self.target.resolve(&self.cancel, &self.hold)?;
        let started = Instant::now();
        let mut body = http_source::fetch(
            &address.origin,
            &address.path,
            self.limits,
            Arc::clone(&self.cancel),
            &self.order,
        )
        .map_err(Refusal::describe)?;
        let response = body.responded;
        if self.early {
            body.within(started + self.limits.response, Refusal::ResponseTimeout);
        }
        let mut decoder = Decoder::open(body).map_err(failed)?;
        self.queue.open(decoder.format(), response);
        let mut heard = false;
        loop {
            if self.early && heard {
                let limit = Instant::now() + self.limits.stall;
                decoder.source().within(limit, Refusal::Stalled);
            }
            let block = decoder
                .next_block()
                .map_err(|e| failed(DecodeError::Io(e)))?;
            let Some(block) = block else {
                break;
            };
            heard = true;
            if !self.queue.push(block) {
                return Ok(());
            }
        }
        if heard {
            #[cfg(feature = "announce-https")]
            decoder.source().delivered();
            Ok(())
        } else {
            Err("no audio in the stream".into())
        }
    }
}

struct Reading {
    queue: Arc<Queue>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Reading {
    fn start(task: &Task, target: &Target, early: bool) -> Result<Self, String> {
        let queue = Arc::new(Queue::default());
        let cancel = Arc::clone(&task.job.fetch);
        let reader = Reader {
            queue: Arc::clone(&queue),
            target: target.clone(),
            limits: task.limits,
            early,
            cancel: Arc::clone(&cancel),
            hold: Arc::clone(&task.job.hold),
            order: task.order.clone(),
        };
        let thread = thread::Builder::new()
            .name("answer-reader".into())
            .spawn(move || reader.run())
            .map_err(|_| "cannot start a thread")?;
        Ok(Self {
            queue,
            cancel,
            thread: Some(thread),
        })
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.queue.lock().closed = true;
        self.queue.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Line<'a> {
    sink: &'a mut (dyn Sink + Send),
    cancel: &'a AtomicBool,
    format: Format,
    until: Instant,
    rising: Option<u64>,
}

impl Line<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn write(&mut self, pcm: &[u8]) -> Result<(), String> {
        let before = Instant::now();
        if !self.sink.write(pcm, self.cancel) {
            return Err(output_failed());
        }
        self.until = self.until.max(before) + length(self.format, pcm.len());
        Ok(())
    }

    fn rise(&mut self, piece: &mut [u8]) {
        let Some(done) = self.rising else {
            return;
        };
        let frame = self.format.frame_bytes();
        let total = (bytes(self.format, STEP) / frame) as u64;
        shape(piece, frame, |index| (done + index + 1).min(total), total);
        let done = done + (piece.len() / frame) as u64;
        self.rising = (done < total).then_some(done);
    }

    fn fall(&mut self, piece: &mut [u8]) {
        self.rise(piece);
        let frame = self.format.frame_bytes();
        let total = (piece.len() / frame) as u64;
        shape(piece, frame, |index| total - index - 1, total);
    }

    fn sound(&mut self, report: &mut Report, piece: &[u8]) -> Result<(), String> {
        self.write(piece)?;
        let frames = piece.len() / self.format.frame_bytes();
        report.frames += frames as u64;
        report.seconds += frames as f64 / f64::from(self.format.rate);
        Ok(())
    }

    fn play(&mut self, queue: &Queue, report: &mut Report) -> Result<(), String> {
        let step = bytes(self.format, STEP);
        loop {
            let mut fill = queue.lock();
            let mut dry = None;
            while fill.ready(step) == 0 && fill.end.is_none() {
                if self.cancelled() {
                    return Ok(());
                }
                fill.expire();
                let now = Instant::now();
                let limit = *dry.get_or_insert_with(|| {
                    let empty = self.until.checked_sub(MARGIN).unwrap_or(now);
                    empty.min(now + DRY)
                });
                if now >= limit {
                    break;
                }
                fill = queue.wait(fill, (limit - now).min(SLICE));
            }
            if self.cancelled() {
                return Ok(());
            }
            let ready = fill.ready(step);
            if ready > 0 {
                let mut piece = queue.take(fill, ready.min(step));
                self.rise(&mut piece);
                self.sound(report, &piece)?;
            } else if let Some(end) = &fill.end {
                return end.clone();
            } else {
                let held = fill.pcm.len();
                let mut piece = queue.take(fill, held);
                self.fall(&mut piece);
                self.sound(report, &piece)?;
                report.gaps += 1;
                self.pause(queue, report)?;
                self.rising = Some(0);
            }
        }
    }

    fn pause(&mut self, queue: &Queue, report: &mut Report) -> Result<(), String> {
        let silence = vec![0; bytes(self.format, STEP)];
        let held = silence.len();
        let enough = bytes(self.format, REFILL);
        let mut resumed: Option<Instant> = None;
        while !self.cancelled() {
            let mut fill = queue.lock();
            fill.expire();
            let queued = fill.pcm.len();
            if queued > 0 {
                resumed.get_or_insert_with(Instant::now);
            }
            let waited = resumed.is_some_and(|since| since.elapsed() >= REFILL);
            if fill.end.is_some() || queued >= enough || waited && queued > held {
                break;
            }
            if self.until.saturating_duration_since(Instant::now()) >= AHEAD {
                drop(queue.wait(fill, SLICE));
                continue;
            }
            drop(fill);
            self.write(&silence)?;
            report.silence += length(self.format, silence.len());
        }
        Ok(())
    }
}

pub(super) fn play(
    task: &Task,
    early: bool,
    shared: &Shared,
    sink: &mut (dyn Sink + Send),
    report: &mut Report,
    pending: &mut bool,
) -> Result<(), String> {
    let Some(target) = task.targets.first() else {
        return Ok(());
    };
    let reading = Reading::start(task, target, early)?;
    sound(task, &reading.queue, shared, sink, report, pending)
}

struct Closing<'a>(&'a Queue);

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        self.0.lock().closed = true;
    }
}

pub(super) fn play_fed(
    task: &Task,
    queue: &Queue,
    shared: &Shared,
    sink: &mut (dyn Sink + Send),
    report: &mut Report,
    pending: &mut bool,
) -> Result<(), String> {
    let _closing = Closing(queue);
    sound(task, queue, shared, sink, report, pending)
}

fn sound(
    task: &Task,
    queue: &Queue,
    shared: &Shared,
    sink: &mut (dyn Sink + Send),
    report: &mut Report,
    pending: &mut bool,
) -> Result<(), String> {
    let mut fill = queue.lock();
    loop {
        if task.job.cancelled() {
            return Ok(());
        }
        fill.expire();
        let enough = |format| fill.pcm.len() >= bytes(format, FIRST);
        let waited = fill.first.is_some_and(|first| first.elapsed() >= FIRST);
        if fill.end.is_some() || fill.format.is_some_and(enough) || waited {
            break;
        }
        fill = queue.wait(fill, SLICE);
    }
    let (Some(format), Some(response), Some(first)) = (fill.format, fill.response, fill.first)
    else {
        return fill.end.clone().unwrap_or(Ok(()));
    };
    drop(fill);
    report.response = Some(response - task.order.received);
    report.first_block = Some(first - task.order.received);
    report.format = Some(format);
    log_start(report, false);
    sink.begin(format);
    *pending = true;
    shared.started(task.job.id);
    let mut line = Line {
        sink,
        cancel: &task.job.cancel,
        format,
        until: Instant::now(),
        rising: None,
    };
    line.play(queue, report)
}

pub(super) fn log_gaps(report: &Report) {
    if report.gaps > 0 {
        eprintln!(
            "announce: the answer paused {} times, {} of silence in all",
            report.gaps,
            millis(report.silence)
        );
    }
}

#[cfg(test)]
#[path = "answer_tests.rs"]
mod tests;
