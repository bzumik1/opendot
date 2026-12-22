use std::{
    fmt,
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

pub const MIN_RATE: u32 = 8_000;
pub const MAX_RATE: u32 = 192_000;
pub const MAX_CHANNELS: u16 = 16;
pub const MIN_SECONDS: u64 = 2;
pub const MAX_SECONDS: u64 = 120;
const MAX_CHUNKS: usize = 64;
const MAX_FORMAT_CHUNK: u32 = 1024;
const BUFFER_FRAMES: usize = 4096;
const PCM: u16 = 1;
const FLOAT: u16 = 3;
const EXTENSIBLE: u16 = 0xfffe;
const GUID_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    S16,
    S24Packed,
    S24,
    S32,
    Float,
}

impl Format {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "S16_LE" => Self::S16,
            "S24_3LE" => Self::S24Packed,
            "S24_LE" => Self::S24,
            "S32_LE" => Self::S32,
            "FLOAT_LE" => Self::Float,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::S16 => "S16_LE",
            Self::S24Packed => "S24_3LE",
            Self::S24 => "S24_LE",
            Self::S32 => "S32_LE",
            Self::Float => "FLOAT_LE",
        }
    }

    pub fn bytes(self) -> usize {
        match self {
            Self::S16 => 2,
            Self::S24Packed => 3,
            Self::S24 | Self::S32 | Self::Float => 4,
        }
    }

    pub fn clips_at(self) -> f64 {
        match self {
            Self::S16 => 32_767.0 / 32_768.0,
            Self::S24Packed | Self::S24 | Self::S32 => 8_388_607.0 / 8_388_608.0,
            Self::Float => 1.0,
        }
    }

    fn sample(self, bytes: &[u8]) -> Result<f64, Error> {
        let word = |bytes: &[u8]| i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let packed = |low: u8, middle: u8, high: u8| {
            f64::from(i32::from_le_bytes([0, low, middle, high]) >> 8) / 8_388_608.0
        };
        match self {
            Self::S16 => Ok(f64::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0),
            Self::S24Packed => Ok(packed(bytes[0], bytes[1], bytes[2])),
            Self::S24 => Ok(packed(bytes[0], bytes[1], bytes[2])),
            Self::S32 => Ok(f64::from(word(bytes)) / 2_147_483_648.0),
            Self::Float => {
                let value = f32::from_bits(word(bytes) as u32);
                if value.is_finite() && value.abs() <= 16.0 {
                    Ok(value.into())
                } else {
                    Err(Error::Invalid(
                        "a floating point sample is not a sane number",
                    ))
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub format: Format,
    pub rate: u32,
    pub channels: u16,
}

impl Layout {
    fn check(self) -> Result<Self, Error> {
        if !(MIN_RATE..=MAX_RATE).contains(&self.rate) {
            return Err(Error::Invalid("the rate is not 8000 to 192000 Hz"));
        }
        if !(1..=MAX_CHANNELS).contains(&self.channels) {
            return Err(Error::Invalid("the number of channels is not 1 to 16"));
        }
        Ok(self)
    }

    fn frame(self) -> usize {
        self.format.bytes() * usize::from(self.channels)
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::ErrorKind),
    Invalid(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(kind) => write!(f, "cannot read the capture: {kind}"),
            Self::Invalid(what) => f.write_str(what),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::UnexpectedEof => Self::Invalid("the file ends too early"),
            kind => Self::Io(kind),
        }
    }
}

#[derive(Debug)]
pub struct Capture {
    path: PathBuf,
    pub layout: Layout,
    offset: u64,
    pub frames: u64,
}

impl Capture {
    pub fn open(path: &Path, raw: Option<Layout>) -> Result<Self, Error> {
        let metadata = fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(Error::Invalid("the capture is not a regular file"));
        }
        let (layout, offset, bytes) = match raw {
            Some(layout) => (layout, 0, metadata.len()),
            None => header(&mut BufReader::new(File::open(path)?), metadata.len())?,
        };
        let layout = layout.check()?;
        let frame = layout.frame() as u64;
        if bytes % frame != 0 {
            return Err(Error::Invalid("the capture ends inside a frame"));
        }
        let frames = bytes / frame;
        let rate = u64::from(layout.rate);
        if frames < MIN_SECONDS * rate {
            return Err(Error::Invalid("the capture is shorter than 2 s"));
        }
        if frames > MAX_SECONDS * rate {
            return Err(Error::Invalid("the capture is longer than 120 s"));
        }
        Ok(Self {
            path: path.into(),
            layout,
            offset,
            frames,
        })
    }

    pub fn channel(&self, channel: u16) -> Result<Vec<f64>, Error> {
        if channel >= self.layout.channels {
            return Err(Error::Invalid("the capture has no such channel"));
        }
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let (frame, width) = (self.layout.frame(), self.layout.format.bytes());
        let start = usize::from(channel) * width;
        let mut left = self.frames as usize;
        let mut samples = Vec::with_capacity(left);
        let mut buffer = vec![0; frame * BUFFER_FRAMES];
        while left > 0 {
            let count = left.min(BUFFER_FRAMES);
            let bytes = &mut buffer[..count * frame];
            file.read_exact(bytes)?;
            for frame in bytes.chunks_exact(frame) {
                samples.push(self.layout.format.sample(&frame[start..start + width])?);
            }
            left -= count;
        }
        Ok(samples)
    }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn header(file: &mut (impl Read + Seek), length: u64) -> Result<(Layout, u64, u64), Error> {
    let mut riff = [0; 12];
    file.read_exact(&mut riff)?;
    if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        return Err(Error::Invalid(
            "the capture is not a WAV file; describe raw samples with --raw",
        ));
    }
    let mut at = 12;
    let mut layout = None;
    for _ in 0..MAX_CHUNKS {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        at += 8;
        let size = u32_at(&chunk, 4);
        if u64::from(size) > length.saturating_sub(at) {
            return Err(Error::Invalid(
                "a chunk of the WAV file is longer than the file",
            ));
        }
        match &chunk[..4] {
            b"fmt " if layout.is_none() => {
                if !(16..=MAX_FORMAT_CHUNK).contains(&size) {
                    return Err(Error::Invalid("the WAV format chunk has a wrong size"));
                }
                let mut bytes = vec![0; size as usize];
                file.read_exact(&mut bytes)?;
                layout = Some(format(&bytes)?);
            }
            b"fmt " => return Err(Error::Invalid("the WAV file has two format chunks")),
            b"data" => {
                let layout =
                    layout.ok_or(Error::Invalid("the WAV file has data before its format"))?;
                return Ok((layout, at, size.into()));
            }
            _ => {}
        }
        at += u64::from(size) + u64::from(size % 2);
        file.seek(SeekFrom::Start(at))?;
    }
    Err(Error::Invalid("the WAV file has too many chunks"))
}

fn format(bytes: &[u8]) -> Result<Layout, Error> {
    let bits = u16_at(bytes, 14);
    let tag = match u16_at(bytes, 0) {
        EXTENSIBLE if bytes.len() >= 40 && bytes[26..40] == GUID_TAIL => u16_at(bytes, 24),
        tag => tag,
    };
    let format = match (tag, bits) {
        (PCM, 16) => Format::S16,
        (PCM, 24) => Format::S24Packed,
        (PCM, 32) => Format::S32,
        (FLOAT, 32) => Format::Float,
        _ => {
            return Err(Error::Invalid(
                "the WAV file is not 16, 24 or 32 bit PCM or 32 bit float",
            ));
        }
    };
    let layout = Layout {
        format,
        rate: u32_at(bytes, 4),
        channels: u16_at(bytes, 2),
    }
    .check()?;
    if usize::from(u16_at(bytes, 12)) != layout.frame() {
        return Err(Error::Invalid("the WAV frame size does not match"));
    }
    Ok(layout)
}
