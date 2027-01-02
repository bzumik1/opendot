use super::{Deadline, Reader};
#[cfg(feature = "announce-https")]
use crate::{http_source, https_source::Fault};
use crate::{
    http_source::{Body, Limits, Refusal, Time},
    pcm::{Format, SAMPLE_BYTES},
    wav::{DecodeError, Decoder, WavError},
};
use std::{
    mem,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_millis(20);
const WINDOW: Duration = Duration::from_secs(1);
const SLOW_WINDOWS: u32 = 2;
const FILE_SPEED: f64 = 1.5;
const STEADY: Duration = Duration::from_secs(60);
const MAX_SHORT: u32 = 3;
const EMPTY_RETRIES: u32 = 5;
const OPENING_BYTES: usize = 32 * 1024;
const LONGEST_BURST: Duration = Duration::from_secs(90);
const FILE_LENGTH: Duration = Duration::from_secs(30);
const LONGEST_SECOND_START: Duration = Duration::from_secs(10);
const PRINT_PRIME: u64 = 0x100_0000_01b3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) position: u64,
    pub(super) print: u64,
}

impl Place {
    pub(super) fn add(&mut self, block: &[u8]) {
        self.position += block.len() as u64;
        for sample in block.as_chunks::<SAMPLE_BYTES>().0 {
            let sample = u64::from(u16::from_le_bytes(*sample));
            self.print = (self.print ^ sample).wrapping_mul(PRINT_PRIME);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Loss {
    pub(super) since: Instant,
    pub(super) again: bool,
}

#[derive(Default)]
pub(super) struct Returns {
    last: Option<(u64, Instant)>,
    short: u32,
    live: bool,
    place: Option<Place>,
    rested: Option<u64>,
    cut: bool,
}

impl Returns {
    pub(super) fn loss(
        &mut self,
        refusal: Refusal,
        format: Format,
        heard: u64,
        place: Place,
    ) -> Option<Loss> {
        let cut = matches!(refusal, Refusal::Io | Refusal::BadResponse);
        let before = match self.last {
            Some((before, since)) if before == heard => {
                let over = refusal == Refusal::Cancelled || cut && self.cut;
                return (!over).then_some(Loss { since, again: true });
            }
            Some((before, _)) => before,
            None => 0,
        };
        let rested = self.rested.take();
        self.cut = cut && rested.is_some_and(|rest| heard - rest <= bytes_in(format, STEADY));
        if !(self.cut || refusal == Refusal::Stalled) || self.place.replace(place) == Some(place) {
            return None;
        }
        if heard - before >= bytes_in(format, STEADY) {
            self.short = 0;
        }
        let now = Instant::now();
        self.last = Some((heard, now));
        self.short += 1;
        (self.short <= MAX_SHORT).then_some(Loss {
            since: now,
            again: false,
        })
    }

    pub(super) fn rested(&mut self, heard: u64) {
        self.rested = Some(heard);
    }

    pub(super) fn ended(&mut self, format: Format, heard: u64, listened: Duration) -> bool {
        let before = self.last.map_or(0, |(before, _)| before);
        if heard - before >= bytes_in(format, listened) {
            self.short = 0;
        } else if !self.live {
            return false;
        }
        self.last = Some((heard, Instant::now()));
        self.short += 1;
        self.short <= MAX_SHORT
    }

    pub(super) fn revived(&mut self) {
        self.live = true;
    }
}

#[derive(Default)]
pub(super) struct Opening(Vec<u8>);

impl Opening {
    pub(super) fn keep(&mut self, block: &[u8]) {
        let wanted = block.len().min(OPENING_BYTES - self.0.len());
        self.0.extend_from_slice(&block[..wanted]);
    }
}

fn bytes_in(format: Format, time: Duration) -> u64 {
    let frames = time.as_millis() as u64 * u64::from(format.rate) / 1000;
    frames * format.frame_bytes() as u64
}

pub(super) struct Back {
    pub(super) decoder: Decoder<Body>,
    pub(super) block: Vec<u8>,
    pub(super) place: Place,
}

struct Search<'a> {
    until: Instant,
    shared: Option<&'a Deadline>,
    untried: bool,
    asked: Instant,
    start: Option<Duration>,
}

impl<'a> Search<'a> {
    fn new(until: Instant, shared: Option<&'a Deadline>) -> Self {
        if let Some(shared) = shared {
            shared.set(Some(until));
        }
        Self {
            until,
            shared,
            untried: true,
            asked: Instant::now(),
            start: None,
        }
    }

    fn ask(&mut self) -> Instant {
        self.asked = Instant::now();
        self.start = None;
        self.asked
    }

    fn lasts_to(&mut self, until: Instant) {
        self.until = self.until.max(until);
        if let Some(shared) = self.shared {
            shared.set(Some(self.until));
        }
    }

    fn sounds(&mut self) {
        self.start.get_or_insert(self.asked.elapsed());
    }

    fn slow_to_start(&self) -> bool {
        self.start.is_none_or(|start| start >= LONGEST_SECOND_START)
    }
}

impl Drop for Search<'_> {
    fn drop(&mut self) {
        if let Some(shared) = self.shared {
            shared.set(None);
        }
    }
}

enum Skipped {
    Reached(Back),
    Live(Back),
    Ended(u64),
}

enum Miss {
    Unreachable,
    Empty,
    Final(String),
}

impl Miss {
    fn once_more(self) -> Self {
        match self {
            Self::Final(_) => Self::Empty,
            miss => miss,
        }
    }
}

pub(super) fn left_the_first_alone(refusal: Refusal) -> bool {
    #[cfg(feature = "announce-https")]
    if matches!(refusal, Refusal::Tls(_)) {
        return true;
    }
    matches!(
        refusal,
        Refusal::NotApproved | Refusal::Connect | Refusal::Status(_) | Refusal::Redirect
    )
}

impl From<Refusal> for Miss {
    fn from(refusal: Refusal) -> Self {
        #[cfg(feature = "announce-https")]
        if let Refusal::Tls(Fault::NoTime | Fault::Handshake | Fault::HandshakeTimeout) = refusal {
            return Self::Unreachable;
        }
        match refusal {
            Refusal::Connect
            | Refusal::Io
            | Refusal::ResponseTimeout
            | Refusal::Stalled
            | Refusal::BadResponse => Self::Unreachable,
            _ => Self::Final(refusal.describe()),
        }
    }
}

impl From<DecodeError> for Miss {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::Io(error) => Refusal::from_io(&error).into(),
            DecodeError::Wav(WavError::Truncated) => Self::Empty,
            error => Self::Final(super::failed(error)),
        }
    }
}

impl Reader {
    pub(super) fn rejoin(&self, format: Format, loss: Loss, position: u64) -> Result<Back, String> {
        let mut search = Search::new(loss.since + self.desk.pace.rejoin, None);
        eprintln!("media: the source went silent, asking again");
        if loss.again {
            self.rest(self.desk.pace.retry)?;
        }
        loop {
            let asked = search.ask();
            if asked >= search.until || self.out_of_time(asked) {
                return Err(Refusal::Stalled.describe());
            }
            let pause = match self.back(format, position, &mut search) {
                Ok(back) => {
                    eprintln!(
                        "media: the source is back after {:.1} s",
                        loss.since.elapsed().as_secs_f64()
                    );
                    return Ok(back);
                }
                Err(Miss::Unreachable) => self.desk.pace.retry,
                Err(Miss::Empty) => self.desk.pace.retry * EMPTY_RETRIES,
                Err(Miss::Final(reason)) => return Err(reason),
            };
            self.rest(pause.saturating_sub(asked.elapsed()))?;
        }
    }

    pub(super) fn revive(&self, format: Format, opening: &Opening) -> Result<Option<Back>, String> {
        let begun = Instant::now();
        let mut search = Search::new(begun + self.desk.pace.revive, Some(&self.search));
        loop {
            let asked = search.ask();
            if asked >= search.until || self.clock_closed() {
                return Ok(None);
            }
            let pause = match self.live(format, opening, &mut search) {
                Ok(back) => {
                    if back.is_some() {
                        eprintln!(
                            "media: the live source is back after {:.1} s",
                            begun.elapsed().as_secs_f64()
                        );
                    }
                    return Ok(back);
                }
                Err(Miss::Unreachable) => self.desk.pace.retry,
                Err(Miss::Empty) => self.desk.pace.retry * EMPTY_RETRIES,
                Err(Miss::Final(_)) => return Ok(None),
            };
            self.rest(pause.saturating_sub(asked.elapsed()))?;
        }
    }

    fn live(
        &self,
        format: Format,
        opening: &Opening,
        search: &mut Search,
    ) -> Result<Option<Back>, Miss> {
        let mut decoder = self.open_again(format, Self::time)?;
        let mut start = Opening::default();
        while start.0.len() < opening.0.len() {
            let limit = (Instant::now() + self.desk.limits.stall).min(search.until);
            decoder.source().within(limit, Refusal::Stalled);
            let block = decoder.next_block().map_err(DecodeError::from)?;
            start.keep(block.ok_or(Miss::Empty)?);
            search.sounds();
        }
        if start.0.starts_with(&opening.0) {
            return Ok(None);
        }
        let burst = bytes_in(format, LONGEST_BURST);
        match self.skip(decoder, format, burst, search)? {
            Skipped::Live(first) => self.afresh(format, Self::time, first, search).map(Some),
            Skipped::Ended(position) if position < bytes_in(format, FILE_LENGTH) => {
                Err(Miss::Empty)
            }
            Skipped::Ended(_) | Skipped::Reached(_) => Ok(None),
        }
    }

    fn rest(&self, pause: Duration) -> Result<(), String> {
        let begun = Instant::now();
        while begun.elapsed() < pause {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(Refusal::Cancelled.describe());
            }
            thread::sleep(WAIT);
        }
        Ok(())
    }

    #[cfg(feature = "announce-https")]
    fn kept_time(&self, now: Instant) -> Time {
        let clock = self.entry.order.clock.as_ref()?;
        let kept = self.kept.get()?;
        (clock.is_closed() && kept.usable_at(now)).then_some(kept)
    }

    #[cfg(feature = "announce-https")]
    fn clock_closed(&self) -> bool {
        let clock = self.entry.order.clock.as_ref();
        self.entry.target.origin.secured() && clock.is_none_or(|clock| clock.is_closed())
    }

    #[cfg(not(feature = "announce-https"))]
    fn clock_closed(&self) -> bool {
        false
    }

    #[cfg(feature = "announce-https")]
    fn out_of_time(&self, now: Instant) -> bool {
        self.clock_closed() && self.kept_time(now).is_none()
    }

    #[cfg(not(feature = "announce-https"))]
    fn out_of_time(&self, _: Instant) -> bool {
        false
    }

    #[cfg(feature = "announce-https")]
    fn time_again(&self) -> Result<Time, Refusal> {
        let entry = &self.entry;
        match http_source::last_time(&entry.target.origin, &self.cancel, &entry.order) {
            Err(Refusal::Tls(Fault::NoTime)) => {
                let kept = self.kept_time(Instant::now());
                kept.map(Some).ok_or(Fault::NoTime.into())
            }
            Ok(time) => {
                self.kept.set(time);
                Ok(time)
            }
            refused => refused,
        }
    }

    #[cfg(not(feature = "announce-https"))]
    fn time_again(&self) -> Result<Time, Refusal> {
        self.time()
    }

    fn open_again(
        &self,
        format: Format,
        time: impl FnOnce(&Self) -> Result<Time, Refusal>,
    ) -> Result<Decoder<Body>, Miss> {
        let late = Instant::now() + self.desk.limits.response;
        let time = time(self)?;
        let body = self.fetch(time, self.desk.limits)?;
        Self::decode(format, body, late)
    }

    fn decode(format: Format, mut body: Body, late: Instant) -> Result<Decoder<Body>, Miss> {
        body.within(late, Refusal::ResponseTimeout);
        let decoder = Decoder::open(body)?;
        if decoder.format() != format {
            return Err(Miss::Final("the stream came back in another format".into()));
        }
        Ok(decoder)
    }

    fn back(&self, format: Format, position: u64, search: &mut Search) -> Result<Back, Miss> {
        let decoder = self.open_again(format, Self::time_again)?;
        match self.skip(decoder, format, position, search)? {
            Skipped::Reached(back) => Ok(back),
            Skipped::Live(far) if far.place.position >= bytes_in(format, LONGEST_BURST) => Ok(far),
            Skipped::Live(first) => self.afresh(format, Self::time_again, first, search),
            Skipped::Ended(_) => Err(Miss::Empty),
        }
    }

    fn afresh(
        &self,
        format: Format,
        time: impl FnOnce(&Self) -> Result<Time, Refusal>,
        first: Back,
        search: &mut Search,
    ) -> Result<Back, Miss> {
        if search.slow_to_start() || !mem::take(&mut search.untried) {
            return Ok(first);
        }
        let longest = self.desk.limits.response.min(LONGEST_SECOND_START);
        let late = Instant::now() + longest;
        search.lasts_to(late + self.desk.pace.spare);
        let body = match time(self).and_then(|time| self.fetch(time, self.limits_to(late))) {
            Err(refusal) if left_the_first_alone(refusal) => return Ok(first),
            body => body,
        };
        drop(first);
        body.map_err(Miss::from)
            .and_then(|body| Self::decode(format, body, late))
            .and_then(Self::beginning)
            .map_err(Miss::once_more)
    }

    fn limits_to(&self, late: Instant) -> Limits {
        let left = late.saturating_duration_since(Instant::now());
        let usual = self.desk.limits;
        Limits {
            connect: usual.connect.min(left),
            #[cfg(feature = "announce-https")]
            handshake: usual.handshake.min(left),
            response: usual.response.min(left),
            ..usual
        }
    }

    fn beginning(mut decoder: Decoder<Body>) -> Result<Back, Miss> {
        let block = decoder.next_block().map_err(DecodeError::from)?;
        let block = block.ok_or(Miss::Empty)?.to_vec();
        Ok(Back {
            decoder,
            block,
            place: Place::default(),
        })
    }

    fn skip(
        &self,
        mut decoder: Decoder<Body>,
        format: Format,
        position: u64,
        search: &mut Search,
    ) -> Result<Skipped, Miss> {
        let second = f64::from(format.rate) * format.frame_bytes() as f64;
        let stall = self.desk.limits.stall;
        let mut left = position;
        let mut place = Place::default();
        let mut slow = 0;
        let mut window = (Instant::now(), left);
        let mut block = Vec::new();
        let mut live = false;
        while left > 0 {
            let limit = (Instant::now() + stall).min(search.until);
            decoder.source().within(limit, Refusal::Stalled);
            let Some(part) = decoder.next_block().map_err(DecodeError::from)? else {
                return Ok(Skipped::Ended(place.position));
            };
            search.sounds();
            let known = usize::try_from(left).map_or(part.len(), |left| left.min(part.len()));
            place.add(&part[..known]);
            block = part[known..].to_vec();
            left -= known as u64;
            let spent = window.0.elapsed();
            if spent >= WINDOW {
                let speed = (window.1 - left) as f64 / second / spent.as_secs_f64();
                slow = if speed < FILE_SPEED { slow + 1 } else { 0 };
                if slow == SLOW_WINDOWS {
                    eprintln!("media: the source is live, going on from now");
                    live = true;
                    break;
                }
                window = (Instant::now(), left);
            }
        }
        let back = Back {
            decoder,
            block,
            place,
        };
        Ok(if live {
            Skipped::Live(back)
        } else {
            Skipped::Reached(back)
        })
    }
}
