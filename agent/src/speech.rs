use crate::output::Order;
use std::{
    io::Write,
    os::unix::net::UnixStream,
    sync::{Arc, OnceLock},
};

pub trait Feed: Send {
    fn push(&self, pcm: &[u8]) -> bool;
    fn end(self: Box<Self>);
}

pub trait Speaker: Send + Sync {
    fn speak(&self, urls: &[&str], order: Order, done: Completion) -> Result<u64, String>;
    fn answer(&self, url: &str, _: bool, order: Order, done: Completion) -> Result<u64, String> {
        self.speak(&[url], order, done)
    }
    fn stream(&self, _: Order, _: Completion) -> Result<(u64, Box<dyn Feed>), String> {
        Err("this output cannot play sound from the connection".into())
    }
    fn hush(&self, id: u64);
    fn interrupt(&self);
    fn generation(&self) -> u64;
    fn playing(&self) -> bool;
    fn quiet(&self) -> bool;
    fn audible(&self) -> bool {
        true
    }
    fn healthy(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Played,
    Unheard,
    Broken,
}

pub struct Ticket {
    end: OnceLock<End>,
    waker: Arc<UnixStream>,
}

impl Ticket {
    pub fn new(waker: Arc<UnixStream>) -> Arc<Self> {
        Arc::new(Self {
            end: OnceLock::new(),
            waker,
        })
    }

    pub fn completion(self: &Arc<Self>) -> Completion {
        Completion(Arc::clone(self))
    }

    pub fn end(&self) -> Option<End> {
        self.end.get().copied()
    }

    pub fn played(&self) -> Option<bool> {
        self.end().map(|end| end == End::Played)
    }

    fn settle(&self, end: End) {
        if self.end.set(end).is_ok() {
            let _ = (&*self.waker).write(&[0]);
        }
    }
}

pub struct Completion(Arc<Ticket>);

impl Completion {
    pub fn finish(self, end: End) {
        self.0.settle(end);
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        self.0.settle(End::Unheard);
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
        for (finish, end) in [
            (Some(End::Played), End::Played),
            (Some(End::Broken), End::Broken),
            (Some(End::Unheard), End::Unheard),
            (None, End::Unheard),
        ] {
            let ticket = Ticket::new(Arc::clone(&waker));
            let completion = ticket.completion();
            assert_eq!(ticket.played(), None);
            match finish {
                Some(end) => completion.finish(end),
                None => drop(completion),
            }
            assert_eq!(ticket.end(), Some(end));
            assert_eq!(ticket.played(), Some(end == End::Played));
            let mut bytes = [0u8; 8];
            assert_eq!(wake.read(&mut bytes).unwrap(), 1);
        }
    }
}
