use std::cell::RefCell;
use std::rc::Rc;

use crate::record::{LEB_SIZE, ParseError, Record, parse};
use crate::seq;
use crate::store::{COPIES, IoError, RecordStore};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Copy {
    Valid { record: Record, raw: Vec<u8> },
    Invalid(ParseError),
    Unreadable(IoError),
}

impl Copy {
    pub fn record(&self) -> Option<&Record> {
        match self {
            Copy::Valid { record, .. } => Some(record),
            _ => None,
        }
    }

    fn from_read(read: Result<Vec<u8>, IoError>) -> Copy {
        match read {
            Err(e) => Copy::Unreadable(e),
            Ok(raw) if raw.len() != LEB_SIZE => Copy::Unreadable(IoError::Read),
            Ok(raw) => match parse(&raw) {
                Ok(record) => Copy::Valid { record, raw },
                Err(e) => Copy::Invalid(e),
            },
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Seen(Rc<RefCell<[Option<Copy>; COPIES]>>);

impl Seen {
    pub fn note(&self, lnum: usize, read: &Result<Vec<u8>, IoError>) {
        let copy = Copy::from_read(read.clone());
        if let (Some(_), Some(seen)) = (copy.record(), self.0.borrow_mut().get_mut(lnum)) {
            *seen = Some(copy);
        }
    }

    pub fn copy(&self, lnum: usize) -> Option<Copy> {
        self.0.borrow().get(lnum).cloned().flatten()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub copies: [Copy; COPIES],
}

impl Snapshot {
    pub fn load<S: RecordStore + ?Sized>(store: &mut S) -> Snapshot {
        let copy0 = Copy::from_read(store.read(0));
        let copy1 = Copy::from_read(store.read(1));
        Snapshot {
            copies: [copy0, copy1],
        }
    }

    pub fn power_lost(&self) -> bool {
        self.copies
            .iter()
            .any(|c| matches!(c, Copy::Unreadable(IoError::PowerLost)))
    }

    pub fn fully_readable(&self) -> bool {
        self.copies
            .iter()
            .all(|c| !matches!(c, Copy::Unreadable(_)))
    }

    pub fn chosen(&self) -> Option<usize> {
        seq::select(
            self.copies[0].record().map(|r| r.seq),
            self.copies[1].record().map(|r| r.seq),
        )
    }

    pub fn newest(&self) -> Option<&Record> {
        self.chosen().and_then(|i| self.copies[i].record())
    }

    pub fn newest_raw(&self) -> Option<&[u8]> {
        match self.chosen().map(|i| &self.copies[i]) {
            Some(Copy::Valid { raw, .. }) => Some(raw),
            _ => None,
        }
    }

    pub fn consistent(&self) -> bool {
        match (&self.copies[0], &self.copies[1]) {
            (Copy::Valid { raw: a, .. }, Copy::Valid { raw: b, .. }) => a == b,
            _ => false,
        }
    }

    pub fn stale(&self) -> Option<usize> {
        if self.consistent() {
            return None;
        }
        self.chosen().map(|i| 1 - i)
    }

    pub fn write_order(&self) -> [usize; COPIES] {
        match self.chosen() {
            Some(0) => [1, 0],
            Some(_) => [0, 1],
            None => [1, 0],
        }
    }
}
