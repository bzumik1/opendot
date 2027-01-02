use crate::pcm::Format;
use std::io::{self, ErrorKind, Read};

pub const BLOCK_BYTES: usize = 4096;
const MAX_HEADER_BYTES: u64 = 64 * 1024;
const UNKNOWN_SIZES: [u32; 2] = [0, u32::MAX];
const FORMAT_PCM: u16 = 1;
const FORMAT_EXTENSIBLE: u16 = 0xfffe;
const PCM_SUBFORMAT_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

#[derive(Debug, PartialEq, Eq)]
pub enum WavError {
    NotWav,
    Unsupported,
    HeaderTooLong,
    Truncated,
}

impl WavError {
    pub fn describe(&self) -> &'static str {
        match self {
            Self::NotWav => "not a WAV stream",
            Self::Unsupported => "unsupported WAV format",
            Self::HeaderTooLong => "WAV header too long",
            Self::Truncated => "WAV header truncated",
        }
    }
}

pub enum DecodeError {
    Wav(WavError),
    Io(io::Error),
}

impl From<io::Error> for DecodeError {
    fn from(error: io::Error) -> Self {
        if error.kind() == ErrorKind::UnexpectedEof {
            Self::Wav(WavError::Truncated)
        } else {
            Self::Io(error)
        }
    }
}

pub struct Decoder<R> {
    source: R,
    format: Format,
    remaining: Option<u64>,
    block: Box<[u8; BLOCK_BYTES]>,
    filled: usize,
    carry: usize,
}

impl<R: Read> Decoder<R> {
    pub fn open(mut source: R) -> Result<Self, DecodeError> {
        let mut riff = [0u8; 12];
        source.read_exact(&mut riff)?;
        if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
            return Err(DecodeError::Wav(WavError::NotWav));
        }
        let mut consumed = 12u64;
        let mut format = None;
        loop {
            let mut header = [0u8; 8];
            source.read_exact(&mut header)?;
            consumed += 8;
            let size = u32::from_le_bytes(header[4..].try_into().unwrap());
            match &header[..4] {
                b"fmt " => {
                    if !(16..=40).contains(&size) {
                        return Err(DecodeError::Wav(WavError::Unsupported));
                    }
                    let mut body = [0u8; 40];
                    let body = &mut body[..size as usize + (size as usize & 1)];
                    source.read_exact(body)?;
                    consumed += body.len() as u64;
                    let format_body = &body[..size as usize];
                    format = Some(parse_format(format_body).map_err(DecodeError::Wav)?);
                }
                b"data" => {
                    let format = format.ok_or(DecodeError::Wav(WavError::Unsupported))?;
                    let remaining = (!UNKNOWN_SIZES.contains(&size)).then_some(u64::from(size));
                    return Ok(Self {
                        source,
                        format,
                        remaining,
                        block: Box::new([0; BLOCK_BYTES]),
                        filled: 0,
                        carry: 0,
                    });
                }
                _ => {
                    let skip = u64::from(size) + u64::from(size & 1);
                    if consumed + skip > MAX_HEADER_BYTES {
                        return Err(DecodeError::Wav(WavError::HeaderTooLong));
                    }
                    let skipped = io::copy(&mut (&mut source).take(skip), &mut io::sink())?;
                    if skipped != skip {
                        return Err(DecodeError::Wav(WavError::Truncated));
                    }
                    consumed += skip;
                }
            }
            if consumed > MAX_HEADER_BYTES {
                return Err(DecodeError::Wav(WavError::HeaderTooLong));
            }
        }
    }

    pub fn format(&self) -> Format {
        self.format
    }

    pub fn source(&mut self) -> &mut R {
        &mut self.source
    }

    pub fn next_block(&mut self) -> io::Result<Option<&[u8]>> {
        self.next_part(BLOCK_BYTES)
    }

    pub fn next_part(&mut self, longest: usize) -> io::Result<Option<&[u8]>> {
        let frame = self.format.frame_bytes();
        let capacity = longest - longest % frame;
        if self.carry > 0 {
            self.block
                .copy_within(self.filled..self.filled + self.carry, 0);
        }
        self.filled = std::mem::take(&mut self.carry);
        loop {
            let room = capacity - self.filled;
            let want = match self.remaining {
                Some(left) => room.min(usize::try_from(left).unwrap_or(usize::MAX)),
                None => room,
            };
            let read = if want == 0 {
                0
            } else {
                match self
                    .source
                    .read(&mut self.block[self.filled..self.filled + want])
                {
                    Ok(read) => read,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => {
                        self.carry = std::mem::take(&mut self.filled);
                        return Err(e);
                    }
                }
            };
            if read == 0 {
                self.remaining = Some(0);
                let whole = self.filled - self.filled % frame;
                self.filled = 0;
                return Ok((whole > 0).then(|| &self.block[..whole]));
            }
            self.filled += read;
            if let Some(left) = &mut self.remaining {
                *left -= read as u64;
            }
            if self.filled >= frame {
                let whole = self.filled - self.filled % frame;
                self.carry = self.filled - whole;
                self.filled = whole;
                return Ok(Some(&self.block[..whole]));
            }
        }
    }
}

fn parse_format(body: &[u8]) -> Result<Format, WavError> {
    let tag = u16::from_le_bytes([body[0], body[1]]);
    let channels = u16::from_le_bytes([body[2], body[3]]);
    let rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
    let block_align = u16::from_le_bytes([body[12], body[13]]);
    let bits = u16::from_le_bytes([body[14], body[15]]);
    let pcm = match tag {
        FORMAT_PCM => true,
        FORMAT_EXTENSIBLE => {
            body.len() >= 40 && body[26..40] == PCM_SUBFORMAT_TAIL && body[24..26] == [1, 0]
        }
        _ => false,
    };
    let format = Format { rate, channels };
    if !pcm
        || bits != 16
        || !(1..=2).contains(&channels)
        || !(8_000..=96_000).contains(&rate)
        || usize::from(block_align) != format.frame_bytes()
    {
        return Err(WavError::Unsupported);
    }
    Ok(format)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn header(rate: u32, channels: u16, data_size: Option<u32>) -> Vec<u8> {
        let size = data_size.unwrap_or(u32::MAX);
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&size.saturating_add(36).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&FORMAT_PCM.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&size.to_le_bytes());
        out
    }

    pub fn pcm(bytes: usize) -> Vec<u8> {
        (0..bytes).map(|i| (i * 7 % 251) as u8).collect()
    }

    struct Halting<'a>(Trickle<'a>, bool);

    impl Read for Halting<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            self.1 = !self.1;
            if self.1 {
                return Err(ErrorKind::WouldBlock.into());
            }
            self.0.read(out)
        }
    }

    #[test]
    fn a_silent_source_loses_no_part_of_a_frame() {
        let audio = pcm(400);
        let mut bytes = header(16_000, 2, None);
        let start = bytes.len();
        bytes.extend_from_slice(&audio);
        let mut decoder = Decoder::open(Halting(Trickle(&bytes), false)).err();
        assert!(matches!(decoder.take(), Some(DecodeError::Io(_))));
        let mut decoder = Decoder {
            source: Halting(Trickle(&bytes[start..]), false),
            format: Format {
                rate: 16_000,
                channels: 2,
            },
            remaining: None,
            block: Box::new([0; BLOCK_BYTES]),
            filled: 0,
            carry: 0,
        };
        let mut out = Vec::new();
        loop {
            match decoder.next_block() {
                Ok(Some(block)) => out.extend_from_slice(block),
                Ok(None) => break,
                Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
            }
        }
        assert_eq!(out, audio);
    }

    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let Some((&first, rest)) = self.0.split_first() else {
                return Ok(0);
            };
            out[0] = first;
            self.0 = rest;
            Ok(1)
        }
    }

    fn decode<R: Read>(source: R) -> Result<(Format, Vec<u8>), WavError> {
        let mut decoder = match Decoder::open(source) {
            Ok(decoder) => decoder,
            Err(DecodeError::Wav(e)) => return Err(e),
            Err(DecodeError::Io(e)) => panic!("{e}"),
        };
        let format = decoder.format();
        let mut out = Vec::new();
        while let Some(block) = decoder.next_block().unwrap() {
            assert!(block.len() <= BLOCK_BYTES);
            assert_eq!(block.len() % format.frame_bytes(), 0);
            out.extend_from_slice(block);
        }
        Ok((format, out))
    }

    fn open_error(bytes: &[u8]) -> WavError {
        match Decoder::open(bytes) {
            Err(DecodeError::Wav(e)) => e,
            Err(DecodeError::Io(e)) => panic!("{e}"),
            Ok(_) => panic!("accepted"),
        }
    }

    #[test]
    fn streamed_sizes_and_byte_by_byte_reads() {
        let audio = pcm(10_002);
        let mut bytes = header(16_000, 2, None);
        bytes.extend_from_slice(&audio);
        bytes.push(0x55);
        let (format, out) = decode(Trickle(&bytes)).unwrap();
        assert_eq!(
            format,
            Format {
                rate: 16_000,
                channels: 2
            }
        );
        assert_eq!(out, audio[..10_000]);
        let (_, out) = decode(&bytes[..]).unwrap();
        assert_eq!(out, audio[..10_000]);
    }

    #[test]
    fn a_part_is_never_longer_than_asked() {
        let audio = pcm(10_000);
        let mut bytes = header(16_000, 2, None);
        bytes.extend_from_slice(&audio);
        for (longest, whole) in [(4, 4), (7, 4), (1_001, 1_000), (BLOCK_BYTES, BLOCK_BYTES)] {
            let mut decoder = Decoder::open(&bytes[..]).ok().unwrap();
            let mut out = Vec::new();
            while let Some(part) = decoder.next_part(longest).unwrap() {
                assert!(part.len() == whole || out.len() + part.len() == audio.len());
                out.extend_from_slice(part);
            }
            assert_eq!(out, audio);
        }
    }

    #[test]
    fn known_size_stops_at_the_data_chunk() {
        let audio = pcm(9000);
        let mut bytes = header(48_000, 1, Some(8000));
        bytes.extend_from_slice(&audio);
        let (_, out) = decode(Trickle(&bytes)).unwrap();
        assert_eq!(out, audio[..8000]);
        let mut zero = header(48_000, 1, Some(0));
        zero.extend_from_slice(&audio[..4]);
        assert_eq!(decode(&zero[..]).unwrap().1, audio[..4]);
    }

    #[test]
    fn skips_other_chunks_and_accepts_extensible_pcm() {
        let plain = header(22_050, 1, None);
        let mut bytes = plain[..12].to_vec();
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(b"abc\0");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&FORMAT_EXTENSIBLE.to_le_bytes());
        bytes.extend_from_slice(&plain[22..36]);
        bytes.extend_from_slice(&22u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 0]);
        bytes.extend_from_slice(&PCM_SUBFORMAT_TAIL);
        bytes.extend_from_slice(&plain[36..]);
        bytes.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(decode(&bytes[..]).unwrap().1, [1, 2, 3, 4]);
        bytes[60] = 3;
        assert_eq!(decode(&bytes[..]).unwrap_err(), WavError::Unsupported);
    }

    #[test]
    fn the_padding_of_a_short_format_is_not_part_of_it() {
        let plain = header(22_050, 1, None);
        let mut bytes = plain[..12].to_vec();
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&39u32.to_le_bytes());
        bytes.extend_from_slice(&FORMAT_EXTENSIBLE.to_le_bytes());
        bytes.extend_from_slice(&plain[22..36]);
        bytes.extend_from_slice(&[22, 0, 16, 0, 4, 0, 0, 0, 1, 0]);
        bytes.extend_from_slice(&PCM_SUBFORMAT_TAIL);
        bytes.extend_from_slice(&plain[36..]);
        assert_eq!(open_error(&bytes), WavError::Unsupported);
    }

    #[test]
    fn refuses_other_formats() {
        assert_eq!(open_error(b"ID3\x04\0\0\0\0\0\0\0\0\0\0"), WavError::NotWav);
        assert_eq!(open_error(b"RIFF\0\0\0\0AVI LIST"), WavError::NotWav);
        let good = header(48_000, 1, None);
        for (offset, value) in [(20, 3u16), (22, 3), (34, 24), (34, 8), (32, 4)] {
            let mut bad = good.clone();
            bad[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
            assert_eq!(open_error(&bad), WavError::Unsupported, "{offset}");
        }
        for rate in [4_000u32, 192_000] {
            let mut bad = good.clone();
            bad[24..28].copy_from_slice(&rate.to_le_bytes());
            assert_eq!(open_error(&bad), WavError::Unsupported, "{rate}");
        }
        let mut data_first = good[..12].to_vec();
        data_first.extend_from_slice(&good[36..]);
        assert_eq!(open_error(&data_first), WavError::Unsupported);
        for end in 0..good.len() {
            assert_eq!(open_error(&good[..end]), WavError::Truncated, "{end}");
        }
    }

    #[test]
    fn header_is_bounded() {
        let good = header(48_000, 1, None);
        let mut bytes = good[..12].to_vec();
        bytes.extend_from_slice(b"junk");
        bytes.extend_from_slice(&(MAX_HEADER_BYTES as u32).to_le_bytes());
        assert_eq!(open_error(&bytes), WavError::HeaderTooLong);
        let mut many = good[..12].to_vec();
        for _ in 0..(MAX_HEADER_BYTES / 8) {
            many.extend_from_slice(b"pad \0\0\0\0");
        }
        many.extend_from_slice(&good[12..]);
        assert_eq!(open_error(&many), WavError::HeaderTooLong);
    }

    #[test]
    fn long_stream_through_one_block() {
        let total = 64u64 << 20;
        let bytes = header(48_000, 1, None);
        let source = (&bytes[..]).chain(io::repeat(0x11).take(total));
        let mut decoder = match Decoder::open(source) {
            Ok(decoder) => decoder,
            Err(_) => panic!("refused"),
        };
        let mut seen = 0u64;
        while let Some(block) = decoder.next_block().unwrap() {
            assert!(block.len() <= BLOCK_BYTES);
            seen += block.len() as u64;
        }
        assert_eq!(seen, total);
    }
}
