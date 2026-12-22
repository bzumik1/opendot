use super::*;
use crate::source::Source;

struct Pieces<'a> {
    data: &'a [u8],
    seed: u32,
}

impl Read for Pieces<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.seed = self.seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let most = 1 + (self.seed >> 16) as usize % 977;
        let count = most.min(out.len()).min(self.data.len());
        let (now, later) = self.data.split_at(count);
        out[..count].copy_from_slice(now);
        self.data = later;
        Ok(count)
    }
}

type Decoded = Result<(Format, Vec<u8>), WavError>;

fn decode(source: impl Read) -> Decoded {
    let mut decoder = match Decoder::open(source) {
        Ok(decoder) => decoder,
        Err(DecodeError::Wav(error)) => return Err(error),
        Err(DecodeError::Io(error)) => panic!("memory does not fail: {error}"),
    };
    let format = decoder.format();
    let mut out = Vec::new();
    while let Some(block) = decoder.next_block().expect("memory does not fail") {
        assert!(!block.is_empty() && block.len() <= BLOCK_BYTES);
        assert_eq!(block.len() % format.frame_bytes(), 0);
        out.extend_from_slice(block);
    }
    assert!(decoder.next_block().expect("memory does not fail").is_none());
    Ok((format, out))
}

fn strict(data: &[u8]) -> Option<(Format, Vec<u8>)> {
    let mut rest = data
        .strip_prefix(b"RIFF")
        .and_then(|rest| rest.get(4..))
        .and_then(|rest| rest.strip_prefix(b"WAVE"))?;
    let mut format = None;
    loop {
        let (name, body) = rest.split_at_checked(4)?;
        let (size, body) = body.split_first_chunk::<4>()?;
        let size = u32::from_le_bytes(*size) as usize;
        if name == b"data" {
            let (rate, channels) = format?;
            let format = Format { rate, channels };
            let whole = if size == 0 || size == u32::MAX as usize {
                body
            } else {
                &body[..size.min(body.len())]
            };
            let whole = &whole[..whole.len() - whole.len() % format.frame_bytes()];
            return Some((format, whole.to_vec()));
        }
        let content = body.get(..size)?;
        if name == b"fmt " {
            let half = |at: usize| Some(u16::from_le_bytes([*content.get(at)?, *content.get(at + 1)?]));
            let word = |at: usize| Some(u32::from(half(at)?) | u32::from(half(at + 2)?) << 16);
            let extensible = half(0)? == FORMAT_EXTENSIBLE
                && half(24)? == FORMAT_PCM
                && content.get(26..40)? == PCM_SUBFORMAT_TAIL;
            if half(0)? != FORMAT_PCM && !extensible {
                return None;
            }
            if half(14)? != 16 || half(12)? != half(2)? * 2 {
                return None;
            }
            format = Some((word(4)?, half(2)?));
        }
        rest = body.get(size + size % 2..)?;
    }
}

pub fn stream(data: &[u8]) {
    let whole = decode(data);
    let seed = data.iter().fold(7, |sum: u32, b| sum.rotate_left(5) ^ u32::from(*b));
    let pieces = decode(Pieces { data, seed });
    assert_eq!(whole, pieces, "the size of the reads changed the audio");
    if let Ok(found) = whole {
        assert_eq!(Some(found), strict(data));
    }
}

pub fn chunks(data: &[u8]) {
    let mut source = Source::new(data);
    let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
    for _ in 0..source.below(6) {
        let extensible = source.byte() & 7 == 0;
        let channels = source.pick(&[1u16, 2, 1, 2, 0, 3, u16::MAX]);
        let rate = source.pick(&[48_000u32, 44_100, 8_000, 96_000, 7_999, 96_001, 0, u32::MAX]);
        let bits = source.pick(&[16u16, 16, 16, 16, 8, 24, 0]);
        let mut body = Vec::new();
        body.extend((if extensible { FORMAT_EXTENSIBLE } else { FORMAT_PCM }).to_le_bytes());
        body.extend(channels.to_le_bytes());
        body.extend(rate.to_le_bytes());
        body.extend(rate.wrapping_mul(2).to_le_bytes());
        body.extend(channels.wrapping_mul(2).to_le_bytes());
        body.extend(bits.to_le_bytes());
        if extensible {
            body.extend([22, 0, 16, 0, 0, 0, 0, 0, 1, 0]);
            body.extend(PCM_SUBFORMAT_TAIL);
        }
        if source.byte() & 7 == 0 {
            body.resize(source.below(48), 0);
        }
        let (name, mut size) = match source.byte() % 4 {
            0 => {
                body = source.block().to_vec();
                (*b"LIST", body.len() as u32)
            }
            1 => (*b"junk", source.number() as u32),
            _ => (*b"fmt ", body.len() as u32),
        };
        if source.byte() == 0 {
            size = source.number() as u32;
        }
        wav.extend(name);
        wav.extend(size.to_le_bytes());
        wav.extend(&body);
        if body.len() % 2 == 1 {
            wav.push(source.byte());
        }
    }
    wav.extend(b"data");
    let size = match source.byte() % 4 {
        0 => 0,
        1 => u32::MAX,
        2 => source.rest().len() as u32,
        _ => source.number() as u32,
    };
    wav.extend(size.to_le_bytes());
    wav.extend(source.rest());
    stream(&wav);
}
