use super::{Inner, Phase, Speech, Tts, Voice, answer_url, malformed};
#[cfg(feature = "announce-https")]
use crate::way::Way;
use crate::{
    output::Order,
    proto::{Fields, Value},
    speech::{Feed, Ticket},
};
use std::{
    io,
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

pub(super) const EVENT_STREAM_START: u64 = 98;
pub(super) const EVENT_STREAM_END: u64 = 99;
pub(super) const FEATURE_SPEAKER: u64 = 2;

pub(super) const HELD_BYTES: usize = 64 * 1024;
pub(super) const PIECE_BYTES: usize = 4096;

#[derive(Default)]
pub(super) struct Stream {
    opened: bool,
    ended: bool,
    held: Vec<u8>,
    feed: Option<Box<dyn Feed>>,
}

impl Stream {
    fn taking(&self) -> bool {
        self.opened && !self.ended
    }

    pub(super) fn playing(&self) -> bool {
        self.feed.is_some()
    }
}

impl Inner {
    pub(super) fn expect_stream(&mut self) {
        let streams = self.owner.as_ref().is_some_and(|owner| owner.streams);
        let live = matches!(
            self.phase,
            Phase::Requested { .. } | Phase::Streaming { .. } | Phase::AwaitingEnd { .. }
        );
        if streams && live && self.tts == Tts::Started {
            self.stream = Some(Stream::default());
        }
    }

    pub(super) fn drop_stream(&mut self) {
        self.stream = None;
        self.report_discarded();
    }

    pub(super) fn report_discarded(&mut self) {
        if self.discarded > 0 {
            eprintln!(
                "voice: {} pieces of sound from the connection discarded",
                self.discarded
            );
            self.discarded = 0;
        }
    }

    fn discard(&mut self) {
        self.discarded = self.discarded.saturating_add(1);
    }
}

fn audio_data(payload: &[u8]) -> io::Result<&[u8]> {
    let mut data: &[u8] = &[];
    for field in Fields::new(payload) {
        if let (1, Value::Bytes(bytes)) = field.map_err(malformed)? {
            data = bytes;
        }
    }
    Ok(data)
}

impl Voice {
    pub fn stream_answers(&self, streams: bool) {
        self.streams.store(streams, Ordering::SeqCst);
    }

    pub(super) fn streams(&self) -> bool {
        #[cfg(feature = "announce-https")]
        if let Some(chooser) = self.chooser.get() {
            return chooser.wanted() == Way::Connection && self.speaker.get().is_some();
        }
        self.streams.load(Ordering::SeqCst) && self.speaker.get().is_some()
    }

    pub(super) fn stream_mark(&self, id: u64, event: u64) {
        let mut inner = self.lock();
        if !inner.owned_by(id) {
            return;
        }
        let Some(stream) = &mut inner.stream else {
            return;
        };
        if event == EVENT_STREAM_START && !stream.opened {
            stream.opened = true;
            eprintln!("voice: run {} sound from the connection starts", inner.run);
        } else if event == EVENT_STREAM_END && stream.taking() {
            stream.ended = true;
            if let Some(feed) = stream.feed.take() {
                feed.end();
            }
            eprintln!("voice: run {} sound from the connection ends", inner.run);
        }
    }

    pub(super) fn stream_audio(&self, id: u64, payload: &[u8]) -> io::Result<()> {
        let data = audio_data(payload)?;
        let mut inner = self.lock();
        let owned = inner.owned_by(id);
        let whole = !data.is_empty() && data.len() <= PIECE_BYTES && data.len().is_multiple_of(2);
        let Some(stream) = inner
            .stream
            .as_mut()
            .filter(|stream| owned && whole && stream.taking())
        else {
            inner.discard();
            return Ok(());
        };
        let kept = match &stream.feed {
            Some(feed) => feed.push(data),
            None => {
                let fits = stream.held.len() + data.len() <= HELD_BYTES;
                if fits {
                    stream.held.extend_from_slice(data);
                }
                fits
            }
        };
        if !kept {
            inner.discard();
            if inner
                .stream
                .as_ref()
                .is_some_and(|stream| !stream.playing())
            {
                eprintln!(
                    "voice: run {} too much sound before the end of the answer, dropped",
                    inner.run
                );
                inner.stream = None;
            }
        }
        Ok(())
    }

    pub(super) fn answer_stream(
        &self,
        inner: &mut Inner,
        payload: &[u8],
        order: Order,
    ) -> io::Result<()> {
        if answer_url(payload)?.is_none() {
            inner.drop_stream();
            eprintln!("voice: the answer has no audio");
            return Ok(());
        }
        let (Some(speaker), Some(owner)) = (self.speaker.get(), &inner.owner) else {
            return Ok(());
        };
        let waiting = inner
            .stream
            .as_ref()
            .is_some_and(|stream| !stream.playing());
        if !waiting || inner.speech.is_some() {
            return Ok(());
        }
        let ticket = Ticket::new(Arc::clone(&owner.waker));
        match speaker.stream(order, ticket.completion()) {
            Ok((id, feed)) => {
                inner.responding = true;
                inner.speech = Some(Speech {
                    id,
                    announcement: false,
                    early: false,
                    stopped: false,
                    limit: Some(Instant::now() + self.timing.early),
                    finished: None,
                    ticket,
                });
                if let Some(stream) = &mut inner.stream {
                    let held = std::mem::take(&mut stream.held);
                    for piece in held.chunks(PIECE_BYTES) {
                        feed.push(piece);
                    }
                    if stream.ended {
                        feed.end();
                    } else {
                        stream.feed = Some(feed);
                    }
                }
                eprintln!(
                    "voice: run {} answer playing from the connection",
                    inner.run
                );
            }
            Err(reason) => {
                inner.drop_stream();
                eprintln!("voice: the answer is not played, {reason}");
            }
        }
        Ok(())
    }
}
