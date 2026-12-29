use super::Call;
use crate::{
    proto::{Fields, FrameError, Message, Value},
    timers::{Answer, Stale, Timers, clean_name},
};
use std::{
    collections::VecDeque,
    io::{self, ErrorKind, Write},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, PoisonError},
};

pub const LIST_RESPONSE: u32 = 41;
pub const REQUEST: u32 = 42;
pub const RESPONSE: u32 = 131;
const STRING: u64 = 3;
const INT: u64 = 1;
const STATUS: u64 = 100;
const MAX_ARGUMENTS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Set,
    Clear,
    Time,
}

const ACTIONS: [Action; 3] = [Action::Set, Action::Clear, Action::Time];

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Set => "alarm_set",
            Self::Clear => "alarm_clear",
            Self::Time => "alarm_time",
        }
    }

    fn arguments(self) -> &'static [(&'static str, u64)] {
        match self {
            Self::Set => &[
                ("alarm_id", STRING),
                ("due", INT),
                ("now", INT),
                ("name", STRING),
            ],
            Self::Clear => &[("alarm_id", STRING), ("now", INT)],
            Self::Time => &[("now", INT)],
        }
    }
}

pub fn entities(key: fn(&str) -> u32) -> impl Iterator<Item = Vec<u8>> {
    ACTIONS.into_iter().map(move |action| {
        let mut entity = Message::default()
            .string(1, action.name())
            .fixed32(2, key(action.name()));
        for (name, kind) in action.arguments() {
            let argument = Message::default().string(1, name).uint(2, *kind);
            entity = entity.bytes(3, &argument.into_bytes());
        }
        entity.uint(4, STATUS).into_bytes()
    })
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Argument {
    number: Option<i64>,
    text: Option<Vec<u8>>,
    other: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Request {
    key: u32,
    id: u32,
    arguments: Vec<Argument>,
    surplus: bool,
}

impl Argument {
    fn integer(&mut self, value: i64) {
        if i32::try_from(value).is_ok() && self.number.is_none_or(|number| number == value) {
            self.number = Some(value);
        } else {
            self.other = true;
        }
    }
}

fn argument(payload: &[u8]) -> Result<Argument, FrameError> {
    let mut argument = Argument::default();
    for field in Fields::new(payload) {
        match field? {
            (2, Value::Varint(value)) => argument.integer(value as i64),
            (4, Value::Bytes(bytes)) => argument.text = Some(bytes.to_vec()),
            (5, Value::Varint(value)) => {
                argument.integer((value >> 1) as i64 ^ -((value & 1) as i64));
            }
            (2 | 4 | 5, _) => return Err(FrameError::WireType),
            _ => argument.other = true,
        }
    }
    Ok(argument)
}

fn request(payload: &[u8]) -> Result<Request, FrameError> {
    let mut request = Request::default();
    for field in Fields::new(payload) {
        match field? {
            (1, Value::Fixed32(key)) => request.key = key,
            (2, Value::Bytes(bytes)) => {
                if request.arguments.len() < MAX_ARGUMENTS {
                    request.arguments.push(argument(bytes)?);
                } else {
                    request.surplus = true;
                }
            }
            (3, Value::Varint(id)) => {
                request.id = u32::try_from(id).map_err(|_| FrameError::Varint)?;
            }
            (1..=3, _) => return Err(FrameError::WireType),
            _ => {}
        }
    }
    Ok(request)
}

fn number(argument: &Argument) -> Option<i64> {
    let plain = argument.text.is_none() && !argument.other;
    plain.then(|| argument.number.unwrap_or(0))
}

fn text(argument: &Argument) -> Option<String> {
    let plain = argument.number.is_none() && !argument.other;
    let bytes = argument.text.clone().unwrap_or_default();
    plain.then(|| String::from_utf8(bytes).ok()).flatten()
}

fn call(action: Action, arguments: &[Argument]) -> Option<Call> {
    match (action, arguments) {
        (Action::Set, [id, due, now, name]) => Some(Call::Set {
            id: text(id)?,
            due: number(due)?,
            now: number(now)?,
            name: clean_name(&text(name)?),
        }),
        (Action::Clear, [id, now]) => Some(Call::Clear {
            id: text(id)?,
            now: number(now)?,
        }),
        (Action::Time, [now]) => Some(Call::Time { now: number(now)? }),
        _ => None,
    }
}

fn response(id: u32, result: Result<(), &str>) -> Vec<u8> {
    Message::default()
        .uint(1, id.into())
        .bool(2, result.is_ok())
        .string(3, result.err().unwrap_or_default())
        .into_bytes()
}

#[derive(Default)]
struct Replies(Mutex<VecDeque<Vec<u8>>>);

pub struct Link {
    timers: Arc<Timers>,
    client: u64,
    pub wake: UnixStream,
    waker: Arc<UnixStream>,
    replies: Arc<Replies>,
}

impl Link {
    pub fn attach(timers: Arc<Timers>, client: u64) -> io::Result<Self> {
        let (wake, waker) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        Ok(Self {
            timers,
            client,
            wake,
            waker: Arc::new(waker),
            replies: Arc::default(),
        })
    }

    pub fn receive(&self, key: fn(&str) -> u32, payload: &[u8]) -> io::Result<Result<(), Stale>> {
        let request = request(payload).map_err(|e| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("malformed action call, {e:?}"),
            )
        })?;
        let replies = Arc::clone(&self.replies);
        let waker = Arc::clone(&self.waker);
        let id = request.id;
        let answer = (id != 0).then(|| -> Answer {
            Box::new(move |result| {
                let mut queue = replies.0.lock().unwrap_or_else(PoisonError::into_inner);
                queue.push_back(response(id, result));
                drop(queue);
                let _ = (&*waker).write(&[0]);
            })
        });
        let refuse = |answer: Option<Answer>, reason| {
            if let Some(answer) = answer {
                answer(Err(reason));
            }
            Ok(Ok(()))
        };
        let action = ACTIONS
            .into_iter()
            .find(|action| key(action.name()) == request.key);
        let Some(action) = action else {
            return refuse(answer, "unknown action");
        };
        let Some(call) = call(action, &request.arguments).filter(|_| !request.surplus) else {
            return refuse(answer, "wrong arguments");
        };
        Ok(self.timers.alarm(self.client, call, answer))
    }

    pub fn next(&self) -> Option<Vec<u8>> {
        self.replies
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }
}
