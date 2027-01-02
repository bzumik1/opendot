use opendot_peripherals::improv::State;
use std::collections::VecDeque;

pub type Ask<'a> = dyn FnMut(&[u8]) -> Vec<Vec<u8>> + 'a;

pub fn uuid(last: u8) -> [u8; 16] {
    let text = format!("0046776862282272466327747826800{last:x}");
    let mut bytes = [0; 16];
    for (i, byte) in bytes.iter_mut().rev().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..][..2], 16).unwrap();
    }
    bytes
}

fn handle(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn only(replies: Vec<Vec<u8>>) -> Vec<u8> {
    let [reply] = replies.try_into().unwrap();
    reply
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handles {
    pub state: u16,
    pub error: u16,
    pub command: u16,
    pub result: u16,
    pub capabilities: u16,
}

pub fn discover(ask: &mut Ask<'_>) -> Handles {
    assert_eq!(only(ask(&[2, 247, 0])), [3, 247, 0]);
    let mut find = vec![6, 1, 0, 0xff, 0xff, 0, 0x28];
    find.extend(uuid(0));
    let service = only(ask(&find));
    assert_eq!((service[0], service.len()), (7, 5));
    let (mut from, end) = (handle(&service[1..]), handle(&service[3..]));
    let mut found = [0; 5];
    while from <= end {
        let mut read = vec![8];
        read.extend(from.to_le_bytes());
        read.extend(end.to_le_bytes());
        read.extend([3, 0x28]);
        let reply = only(ask(&read));
        if reply[0] == 1 {
            assert_eq!(reply[4], 10);
            break;
        }
        assert_eq!(reply[..2], [9, 21]);
        for entry in reply[2..].chunks(21) {
            let slot = (1..=5).find(|&n| uuid(n) == entry[5..]).unwrap();
            assert_eq!(found[usize::from(slot) - 1], 0);
            found[usize::from(slot) - 1] = handle(&entry[3..]);
            from = handle(entry) + 1;
        }
    }
    assert!(found.iter().all(|&h| h != 0));
    let [state, error, command, result, capabilities] = found;
    Handles {
        state,
        error,
        command,
        result,
        capabilities,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    Whole,
    Prepared,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Seen {
    State(u8),
    Error(u8),
    Result(Vec<u8>),
}

#[derive(Default)]
pub struct Phone {
    plan: VecDeque<(State, Write, Vec<u8>)>,
    handles: Option<Handles>,
    state: u8,
    waiting: bool,
    pub repeats: usize,
    pub seen: Vec<Seen>,
}

impl Phone {
    pub fn sends(mut self, when: State, frame: Vec<u8>) -> Self {
        self.plan.push_back((when, Write::Whole, frame));
        self
    }

    pub fn prepares(mut self, when: State, frame: Vec<u8>) -> Self {
        self.plan.push_back((when, Write::Prepared, frame));
        self
    }

    pub fn finished(&self) -> bool {
        self.plan.is_empty() && !self.waiting
    }

    pub fn connect(&mut self, ask: &mut Ask<'_>) {
        let handles = discover(ask);
        assert_eq!(only(ask(&read(handles.capabilities))), [11, 0]);
        for value in [handles.state, handles.error, handles.result] {
            let [lo, hi] = (value + 1).to_le_bytes();
            assert_eq!(only(ask(&[0x12, lo, hi, 1, 0])), [0x13]);
        }
        self.state = only(ask(&read(handles.state)))[1];
        self.handles = Some(handles);
    }

    pub fn receive(&mut self, pdu: &[u8]) {
        assert_eq!(pdu[0], 0x1b);
        let handles = self.handles.unwrap();
        let value = &pdu[3..];
        let seen = match handle(&pdu[1..]) {
            h if h == handles.state && value == [self.state] && matches!(self.state, 1 | 2) => {
                self.repeats += 1;
                return;
            }
            h if h == handles.state => {
                self.state = value[0];
                self.waiting &= value[0] != State::Provisioned as u8;
                Seen::State(value[0])
            }
            h if h == handles.error => {
                self.waiting &= value[0] == 0;
                Seen::Error(value[0])
            }
            h if h == handles.result => Seen::Result(value.to_vec()),
            h => panic!("notification from handle {h}"),
        };
        self.seen.push(seen);
    }

    pub fn act(&mut self, ask: &mut Ask<'_>) {
        let due = self.plan.front().map(|(when, ..)| *when as u8);
        if self.waiting || due != Some(self.state) {
            return;
        }
        let (_, write, frame) = self.plan.pop_front().unwrap();
        let [lo, hi] = self.handles.unwrap().command.to_le_bytes();
        self.waiting = true;
        let mut replies = match write {
            Write::Whole => ask(&[&[0x12, lo, hi], &frame[..]].concat()),
            Write::Prepared => {
                for (i, part) in frame.chunks(18).enumerate() {
                    let [low, high] = (18 * i as u16).to_le_bytes();
                    let mut pdu = [&[0x16, lo, hi, low, high], part].concat();
                    let reply = only(ask(&pdu));
                    pdu[0] = 0x17;
                    assert_eq!(reply, pdu);
                }
                ask(&[0x18, 1])
            }
        };
        let reply = replies.remove(0);
        assert_eq!(reply, [if write == Write::Whole { 0x13 } else { 0x19 }]);
        for pdu in replies {
            self.receive(&pdu);
        }
    }
}

pub fn read(handle: u16) -> [u8; 3] {
    let [lo, hi] = handle.to_le_bytes();
    [10, lo, hi]
}
