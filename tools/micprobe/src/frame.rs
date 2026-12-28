pub const FULL_SCALE: f64 = 2_147_483_648.0;
pub const UL9_DEVICE: u32 = 9;
pub const UL9_RATE: u32 = 96_000;
pub const UL9_CHANNELS: usize = 6;
pub const VOICE_RATE: u32 = 16_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sku {
    Tlv320adc5140,
    Ak5704,
}

impl Sku {
    pub fn parse(s: &str) -> Option<Sku> {
        match s {
            "tlv320adc5140" | "tlv" => Some(Sku::Tlv320adc5140),
            "ak5704" | "akm" => Some(Sku::Ak5704),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Sku::Tlv320adc5140 => "tlv320adc5140",
            Sku::Ak5704 => "ak5704",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Mic(u8),
    Unwired,
    Unrouted,
    Reference(u8),
}

impl Role {
    pub fn name(self) -> String {
        match self {
            Role::Mic(n) => format!("mic{n}"),
            Role::Unwired => "unwired".to_string(),
            Role::Unrouted => "unrouted".to_string(),
            Role::Reference(n) => format!("ref{n}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub sku: Sku,
    pub rate: u32,
    pub roles: Vec<Role>,
    pub routes: Vec<(&'static str, u32)>,
}

impl Layout {
    pub fn ul9(sku: Sku) -> Layout {
        let mic_routes: [&'static str; 4] = match sku {
            Sku::Tlv320adc5140 => [
                "O26 I42 Switch",
                "O27 I43 Switch",
                "O28 I44 Switch",
                "O29 I45 Switch",
            ],
            Sku::Ak5704 => [
                "O26 I45 Switch",
                "O27 I44 Switch",
                "O28 I43 Switch",
                "O29 I42 Switch",
            ],
        };
        let mut routes: Vec<(&'static str, u32)> = mic_routes.iter().map(|r| (*r, 1)).collect();
        routes.push(("O30 I40 Switch", 1));
        routes.push(("O31 I41 Switch", 1));
        Layout {
            sku,
            rate: UL9_RATE,
            roles: vec![
                Role::Mic(0),
                Role::Mic(1),
                Role::Mic(2),
                Role::Unwired,
                Role::Reference(0),
                Role::Reference(1),
            ],
            routes,
        }
    }

    pub fn channels(&self) -> usize {
        self.roles.len()
    }

    pub fn mics(&self) -> Vec<usize> {
        self.indices(|r| matches!(r, Role::Mic(_)))
    }

    pub fn refs(&self) -> Vec<usize> {
        self.indices(|r| matches!(r, Role::Reference(_)))
    }

    pub fn unwired(&self) -> Vec<usize> {
        self.indices(|r| matches!(r, Role::Unwired))
    }

    pub fn converter_slots(&self) -> Vec<usize> {
        self.indices(|r| matches!(r, Role::Mic(_) | Role::Unwired))
    }

    fn indices(&self, f: impl Fn(Role) -> bool) -> Vec<usize> {
        self.roles
            .iter()
            .enumerate()
            .filter(|(_, r)| f(**r))
            .map(|(i, _)| i)
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Capture {
    pub rate: u32,
    pub channels: Vec<Vec<i32>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub capture: Capture,
    pub trailing_bytes: usize,
}

impl Capture {
    pub fn silent(rate: u32, channels: usize, frames: usize) -> Capture {
        Capture {
            rate,
            channels: vec![vec![0; frames]; channels],
        }
    }

    pub fn from_s32le(bytes: &[u8], channels: usize, rate: u32) -> Parsed {
        let frame_bytes = channels * 4;
        let mut out = Vec::new();
        Capture::decode_s32le(bytes, channels, &mut out);
        Parsed {
            capture: Capture {
                rate,
                channels: out,
            },
            trailing_bytes: bytes.len() % frame_bytes,
        }
    }

    pub fn decode_s32le(bytes: &[u8], channels: usize, out: &mut Vec<Vec<i32>>) {
        let frame_bytes = channels * 4;
        let frames = bytes.len() / frame_bytes;
        out.resize_with(channels, Vec::new);
        for channel in out.iter_mut() {
            channel.clear();
            channel.reserve_exact(frames);
        }
        let samples = bytes.as_chunks::<4>().0;
        if channels == UL9_CHANNELS {
            let lanes = samples.as_chunks::<UL9_CHANNELS>().0;
            for (c, channel) in out.iter_mut().enumerate() {
                channel.extend(lanes.iter().map(|lane| i32::from_le_bytes(lane[c])));
            }
        } else {
            for (c, channel) in out.iter_mut().enumerate() {
                let lanes = samples.chunks_exact(channels);
                channel.extend(lanes.map(|lane| i32::from_le_bytes(lane[c])));
            }
        }
    }

    pub fn to_s32le(&self) -> Vec<u8> {
        let frames = self.frames();
        let mut out = Vec::with_capacity(frames * self.channels.len() * 4);
        for f in 0..frames {
            for ch in &self.channels {
                out.extend_from_slice(&ch[f].to_le_bytes());
            }
        }
        out
    }

    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    pub fn even(&self) -> bool {
        self.channels.iter().all(|c| c.len() == self.frames())
    }

    pub fn common_frames(&self) -> usize {
        self.channels.iter().map(Vec::len).min().unwrap_or(0)
    }

    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / f64::from(self.rate)
    }

    pub fn normalised(&self, channel: usize) -> Vec<f64> {
        self.channels[channel]
            .iter()
            .map(|&s| f64::from(s) / FULL_SCALE)
            .collect()
    }

    pub fn slice(&self, start: usize, end: usize) -> Capture {
        Capture {
            rate: self.rate,
            channels: self
                .channels
                .iter()
                .map(|c| c[start..end].to_vec())
                .collect(),
        }
    }
}
