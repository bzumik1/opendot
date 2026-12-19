use crate::{
    announce::Player,
    proto::{Message, get_varint},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub const LIST_ENTITIES_MEDIA_PLAYER_RESPONSE: u32 = 63;
pub const MEDIA_PLAYER_STATE_RESPONSE: u32 = 64;
pub const MEDIA_PLAYER_COMMAND_REQUEST: u32 = 65;
pub const POLL: Duration = Duration::from_millis(20);

const OBJECT_ID: &str = "announcer";
const STATE_IDLE: u64 = 1;
const STATE_PLAYING: u64 = 2;
const COMMAND_STOP: u64 = 2;
const PURPOSE_ANNOUNCEMENT: u64 = 1;
const FEATURE_PLAY_MEDIA: u64 = 1 << 9;
const FEATURE_STOP: u64 = 1 << 12;
const FEATURE_MEDIA_ANNOUNCE: u64 = 1 << 20;
const FORMAT_RATE: u64 = 48_000;
const FORMAT_CHANNELS: u64 = 1;
const FORMAT_SAMPLE_BYTES: u64 = 2;

pub fn key(hash: fn(&str) -> u32) -> u32 {
    hash(OBJECT_ID)
}

pub fn entity(key: u32) -> Vec<u8> {
    let mut message = Message::default()
        .string(1, OBJECT_ID)
        .fixed32(2, key)
        .string(3, "Announcer")
        .string(5, "mdi:bullhorn-outline");
    for purpose in [0, PURPOSE_ANNOUNCEMENT] {
        let format = Message::default()
            .string(1, "wav")
            .uint(2, FORMAT_RATE)
            .uint(3, FORMAT_CHANNELS)
            .uint(4, purpose)
            .uint(5, FORMAT_SAMPLE_BYTES)
            .into_bytes();
        message = message.bytes(9, &format);
    }
    message
        .uint(
            11,
            FEATURE_PLAY_MEDIA | FEATURE_STOP | FEATURE_MEDIA_ANNOUNCE,
        )
        .into_bytes()
}

pub fn state(key: u32, playing: bool) -> Vec<u8> {
    Message::default()
        .fixed32(1, key)
        .uint(2, if playing { STATE_PLAYING } else { STATE_IDLE })
        .float(3, 1.0)
        .into_bytes()
}

#[derive(Debug, Default, PartialEq)]
pub struct Command {
    pub key: u32,
    pub command: Option<u64>,
    pub media_url: Option<String>,
    pub announcement: bool,
}

pub fn parse_command(mut input: &[u8]) -> Option<Command> {
    let mut command = Command::default();
    let (mut has_command, mut has_url, mut has_announcement) = (false, false, false);
    let (mut value_command, mut url, mut announcement) = (0, None, false);
    while !input.is_empty() {
        let (tag, used) = get_varint(input).ok()??;
        input = &input[used..];
        let field = tag >> 3;
        match tag & 7 {
            0 => {
                let (value, used) = get_varint(input).ok()??;
                input = &input[used..];
                match field {
                    2 => has_command = value != 0,
                    3 => value_command = value,
                    6 => has_url = value != 0,
                    8 => has_announcement = value != 0,
                    9 => announcement = value != 0,
                    _ => {}
                }
            }
            2 => {
                let (length, used) = get_varint(input).ok()??;
                input = &input[used..];
                let length = usize::try_from(length).ok()?;
                let bytes = input.get(..length)?;
                input = &input[length..];
                if field == 7 {
                    url = Some(String::from_utf8(bytes.to_vec()).ok()?);
                }
            }
            5 => {
                let bytes: [u8; 4] = input.get(..4)?.try_into().ok()?;
                input = &input[4..];
                if field == 1 {
                    command.key = u32::from_le_bytes(bytes);
                }
            }
            1 => input = input.get(8..)?,
            _ => return None,
        }
    }
    command.command = has_command.then_some(value_command);
    command.media_url = if has_url { url } else { None };
    command.announcement = has_announcement && announcement;
    Some(command)
}

pub struct MediaLink {
    player: Arc<Player>,
    key: u32,
    subscribed: bool,
    seen: Option<u64>,
}

impl MediaLink {
    pub fn new(player: Arc<Player>, key: u32) -> Self {
        Self {
            player,
            key,
            subscribed: false,
            seen: None,
        }
    }

    pub fn entity(&self) -> Vec<u8> {
        entity(self.key)
    }

    pub fn subscribe(&mut self) {
        self.subscribed = true;
        self.seen = None;
    }

    pub fn pending_state(&mut self) -> Option<Vec<u8>> {
        if !self.subscribed {
            return None;
        }
        let version = self.player.version();
        if self.seen == Some(version) {
            return None;
        }
        self.seen = Some(version);
        Some(state(self.key, self.player.status().playing))
    }

    pub fn poll(&self) -> Option<Duration> {
        self.subscribed.then_some(POLL)
    }

    pub fn handle(&self, payload: &[u8], received: Instant) {
        let Some(command) = parse_command(payload) else {
            eprintln!("announce: malformed media player command");
            return;
        };
        if command.key != self.key {
            return;
        }
        if command.command == Some(COMMAND_STOP) {
            self.player.stop();
            return;
        }
        let Some(url) = command.media_url else {
            return;
        };
        if !command.announcement {
            eprintln!("announce: refused, only announcements are handled");
            return;
        }
        if let Err(refusal) = self.player.announce(&url, received) {
            eprintln!("announce: refused ({})", refusal.describe());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: u32 = 0x1ddc_4c7a;

    #[test]
    fn decodes_commands_as_aioesphomeapi_encodes_them() {
        let announce = [
            13, 122, 76, 220, 29, 48, 1, 58, 36, 104, 116, 116, 112, 58, 47, 47, 49, 50, 55, 46,
            48, 46, 48, 46, 49, 58, 56, 49, 50, 51, 47, 97, 110, 110, 111, 117, 110, 99, 101, 47,
            120, 46, 119, 97, 118, 64, 1, 72, 1,
        ];
        assert_eq!(
            parse_command(&announce),
            Some(Command {
                key: KEY,
                command: None,
                media_url: Some("http://127.0.0.1:8123/announce/x.wav".into()),
                announcement: true,
            })
        );
        assert_eq!(
            parse_command(&[13, 122, 76, 220, 29, 16, 1, 24, 2]),
            Some(Command {
                key: KEY,
                command: Some(COMMAND_STOP),
                ..Command::default()
            })
        );
        assert_eq!(
            parse_command(&[13, 122, 76, 220, 29, 16, 1])
                .unwrap()
                .command,
            Some(0)
        );
        assert_eq!(parse_command(&announce[..20]), None);
        assert_eq!(parse_command(&[0x0b]), None);
        assert_eq!(parse_command(&[]), Some(Command::default()));
    }

    #[test]
    fn entity_and_state() {
        let entity = entity(KEY);
        assert_eq!(&entity[..11], b"\x0a\x09announcer");
        let flags = FEATURE_PLAY_MEDIA | FEATURE_STOP | FEATURE_MEDIA_ANNOUNCE;
        assert!(entity.ends_with(&[0x58, 0x80, 0xa4, 0x40]));
        assert_eq!(flags, 0x10_1200);
        assert_eq!(
            state(KEY, false),
            [13, 122, 76, 220, 29, 16, 1, 29, 0, 0, 128, 63]
        );
        assert_eq!(state(KEY, true)[6], 2);
    }
}
