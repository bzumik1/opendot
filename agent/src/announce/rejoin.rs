use super::{Reader, unread};
use crate::{
    http_source::{self, Body, Refusal},
    pcm::Format,
    wav::Decoder,
};
use std::{
    io,
    sync::{Arc, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_millis(20);
const WINDOW: Duration = Duration::from_secs(1);
const SLOW_WINDOWS: u32 = 2;
const FILE_SPEED: f64 = 1.5;
const STEADY_SECONDS: u64 = 60;
const MAX_SHORT: u32 = 3;

#[derive(Default)]
pub(super) struct Returns {
    last: Option<u64>,
    short: u32,
}

impl Returns {
    pub(super) fn allow(&mut self, format: Format, sent: u64) -> bool {
        let steady = STEADY_SECONDS * u64::from(format.rate) * format.frame_bytes() as u64;
        let new = sent - self.last.unwrap_or(0);
        if new >= steady {
            self.short = 0;
        }
        self.last = Some(sent);
        self.short += 1;
        new > 0 && self.short <= MAX_SHORT
    }
}

pub(super) fn stalled(error: &io::Error) -> bool {
    Refusal::from_io(error) == Refusal::Stalled
}

fn unreachable(refusal: Refusal) -> bool {
    #[cfg(feature = "announce-https")]
    if let Refusal::Tls(fault) = refusal {
        use crate::https_source::Fault;
        return matches!(fault, Fault::NoTime | Fault::HandshakeTimeout);
    }
    matches!(refusal, Refusal::Connect | Refusal::Io)
}

impl Reader {
    pub(super) fn rejoin(
        &self,
        format: Format,
        sent: u64,
    ) -> Result<(Decoder<Body>, Vec<u8>), String> {
        let lost = Instant::now();
        let until = lost + self.desk.pace.rejoin;
        eprintln!("media: the source went silent, asking again");
        loop {
            let asked = Instant::now();
            if asked >= until || self.clock_closed() {
                return Err(Refusal::Stalled.describe());
            }
            match self.ask() {
                Ok(body) => {
                    let mut decoder = Decoder::open(body).map_err(super::failed)?;
                    if decoder.format() != format {
                        return Err("the stream came back in another format".into());
                    }
                    let block = self
                        .skip(&mut decoder, format, sent, until)
                        .map_err(unread)?;
                    eprintln!(
                        "media: the source is back after {:.1} s",
                        lost.elapsed().as_secs_f64()
                    );
                    return Ok((decoder, block));
                }
                Err(refusal) if unreachable(refusal) => {}
                Err(refusal) => return Err(refusal.describe()),
            }
            while asked.elapsed() < self.desk.pace.retry {
                if self.cancel.load(Ordering::SeqCst) {
                    return Err(Refusal::Cancelled.describe());
                }
                thread::sleep(WAIT);
            }
        }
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

    fn ask(&self) -> Result<Body, Refusal> {
        let limits = self.desk.limits;
        let mut body = http_source::fetch(
            &self.entry.target.origin,
            &self.entry.target.path,
            limits,
            None,
            Arc::clone(&self.cancel),
            &self.entry.order,
        )?;
        body.within(Instant::now() + limits.stall, Refusal::Stalled);
        Ok(body)
    }

    fn skip(
        &self,
        decoder: &mut Decoder<Body>,
        format: Format,
        sent: u64,
        until: Instant,
    ) -> io::Result<Vec<u8>> {
        let second = f64::from(format.rate) * format.frame_bytes() as f64;
        let stall = self.desk.limits.stall;
        let mut left = sent;
        let mut slow = 0;
        let mut window = (Instant::now(), left);
        while left > 0 {
            let limit = (Instant::now() + stall).min(until);
            decoder.source().within(limit, Refusal::Stalled);
            let Some(part) = decoder.next_block()? else {
                break;
            };
            let known = usize::try_from(left).map_or(part.len(), |left| left.min(part.len()));
            if known < part.len() {
                return Ok(part[known..].to_vec());
            }
            left -= known as u64;
            let spent = window.0.elapsed();
            if spent >= WINDOW {
                let speed = (window.1 - left) as f64 / second / spent.as_secs_f64();
                slow = if speed < FILE_SPEED { slow + 1 } else { 0 };
                if slow == SLOW_WINDOWS {
                    eprintln!("media: the source is live, going on from now");
                    break;
                }
                window = (Instant::now(), left);
            }
        }
        Ok(Vec::new())
    }
}
