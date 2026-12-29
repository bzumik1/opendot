use crate::output::Order;
use std::{
    io::Write,
    os::unix::net::UnixStream,
    sync::{Arc, OnceLock},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sounding {
    Speech(u64),
    Media(u64),
}

pub trait Speaker: Send + Sync {
    fn sounding(&self) -> Option<Sounding> {
        None
    }
    fn hush_speech(&self, _job: u64, _still: &dyn Fn() -> bool) -> bool {
        false
    }
    fn pause_session(&self, _session: u64, _still: &dyn Fn() -> bool) -> bool {
        false
    }
    fn speak(&self, urls: &[&str], order: Order, done: Completion) -> Result<u64, String>;
    fn hush(&self, id: u64);
    fn interrupt(&self);
    fn generation(&self) -> u64;
    fn playing(&self) -> bool;
    fn quiet(&self) -> bool;
    fn healthy(&self) -> bool {
        true
    }
}

pub struct Ticket {
    played: OnceLock<bool>,
    waker: Arc<UnixStream>,
}

impl Ticket {
    pub fn new(waker: Arc<UnixStream>) -> Arc<Self> {
        Arc::new(Self {
            played: OnceLock::new(),
            waker,
        })
    }

    pub fn completion(self: &Arc<Self>) -> Completion {
        Completion(Arc::clone(self))
    }

    pub fn played(&self) -> Option<bool> {
        self.played.get().copied()
    }

    fn settle(&self, played: bool) {
        if self.played.set(played).is_ok() {
            let _ = (&*self.waker).write(&[0]);
        }
    }
}

pub struct Completion(Arc<Ticket>);

impl Completion {
    pub fn finish(self, played: bool) {
        self.0.settle(played);
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        self.0.settle(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn a_completion_settles_once_and_fails_when_it_is_lost() {
        let (mut wake, waker) = UnixStream::pair().unwrap();
        wake.set_nonblocking(true).unwrap();
        let waker = Arc::new(waker);
        for (finish, played) in [(Some(true), true), (Some(false), false), (None, false)] {
            let ticket = Ticket::new(Arc::clone(&waker));
            let completion = ticket.completion();
            assert_eq!(ticket.played(), None);
            match finish {
                Some(played) => completion.finish(played),
                None => drop(completion),
            }
            assert_eq!(ticket.played(), Some(played));
            let mut bytes = [0u8; 8];
            assert_eq!(wake.read(&mut bytes).unwrap(), 1);
        }
    }
}
