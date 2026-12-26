pub const PREAMBLE: u8 = 0x00;
pub const MAX_PAYLOAD: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: u32,
    pub payload: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    Preamble(u8),
    Varint,
    TooLarge(usize),
}

pub fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn get_varint(input: &[u8]) -> Result<Option<(u64, usize)>, FrameError> {
    let mut value = 0u64;
    for (index, byte) in input.iter().enumerate() {
        if index == 9 && *byte > 1 {
            return Err(FrameError::Varint);
        }
        value |= u64::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Ok(Some((value, index + 1)));
        }
    }
    if input.len() >= 10 {
        return Err(FrameError::Varint);
    }
    Ok(None)
}

pub fn parse_frame(input: &[u8]) -> Result<Option<(Frame, usize)>, FrameError> {
    let Some(&first) = input.first() else {
        return Ok(None);
    };
    if first != PREAMBLE {
        return Err(FrameError::Preamble(first));
    }
    let mut offset = 1;
    let Some((length, used)) = get_varint(&input[offset..])? else {
        return Ok(None);
    };
    offset += used;
    let length = usize::try_from(length).map_err(|_| FrameError::Varint)?;
    if length > MAX_PAYLOAD {
        return Err(FrameError::TooLarge(length));
    }
    let Some((kind, used)) = get_varint(&input[offset..])? else {
        return Ok(None);
    };
    offset += used;
    let kind = u32::try_from(kind).map_err(|_| FrameError::Varint)?;
    if input.len() < offset + length {
        return Ok(None);
    }
    let payload = input[offset..offset + length].to_vec();
    Ok(Some((Frame { kind, payload }, offset + length)))
}

pub fn encode_frame(kind: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![PREAMBLE];
    put_varint(&mut out, payload.len() as u64);
    put_varint(&mut out, u64::from(kind));
    out.extend_from_slice(payload);
    out
}

#[derive(Default)]
pub struct Message(Vec<u8>);

impl Message {
    fn tag(&mut self, field: u32, wire_type: u8) {
        put_varint(&mut self.0, (u64::from(field) << 3) | u64::from(wire_type));
    }

    pub fn uint(mut self, field: u32, value: u64) -> Self {
        if value != 0 {
            self.tag(field, 0);
            put_varint(&mut self.0, value);
        }
        self
    }

    pub fn bool(self, field: u32, value: bool) -> Self {
        self.uint(field, u64::from(value))
    }

    pub fn string(mut self, field: u32, value: &str) -> Self {
        if !value.is_empty() {
            self.tag(field, 2);
            put_varint(&mut self.0, value.len() as u64);
            self.0.extend_from_slice(value.as_bytes());
        }
        self
    }

    pub fn fixed32(mut self, field: u32, value: u32) -> Self {
        if value != 0 {
            self.tag(field, 5);
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        self
    }

    pub fn float(mut self, field: u32, value: f32) -> Self {
        if value.to_bits() != 0 {
            self.tag(field, 5);
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        self
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_round_trip() {
        for value in [0u64, 1, 127, 128, 300, 16_384, u32::MAX.into(), u64::MAX] {
            let mut out = Vec::new();
            put_varint(&mut out, value);
            assert_eq!(get_varint(&out), Ok(Some((value, out.len()))));
        }
        let mut overflow = [0x80; 10];
        overflow[9] = 2;
        assert_eq!(get_varint(&overflow), Err(FrameError::Varint));
        assert_eq!(get_varint(&[0x80]), Ok(None));
        assert_eq!(get_varint(&[0xff; 11]), Err(FrameError::Varint));
    }

    #[test]
    fn frame_round_trip() {
        let bytes = encode_frame(7, &[]);
        assert_eq!(bytes, [0x00, 0x00, 0x07]);
        let bytes = encode_frame(25, &[1, 2, 3]);
        let (frame, used) = parse_frame(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(
            frame,
            Frame {
                kind: 25,
                payload: vec![1, 2, 3]
            }
        );
    }

    #[test]
    fn partial_and_invalid_frames() {
        let bytes = encode_frame(10, &[9; 200]);
        for end in 0..bytes.len() {
            assert_eq!(parse_frame(&bytes[..end]), Ok(None));
        }
        assert_eq!(parse_frame(&[0x01, 0x00]), Err(FrameError::Preamble(1)));
        let mut huge = vec![PREAMBLE];
        put_varint(&mut huge, (MAX_PAYLOAD + 1) as u64);
        assert_eq!(
            parse_frame(&huge),
            Err(FrameError::TooLarge(MAX_PAYLOAD + 1))
        );
    }

    #[test]
    fn message_fields() {
        let bytes = Message::default()
            .string(1, "ab")
            .fixed32(2, 0x0403_0201)
            .bool(3, true)
            .bool(4, false)
            .float(5, 1.0)
            .into_bytes();
        assert_eq!(
            bytes,
            [
                0x0a, 2, b'a', b'b', 0x15, 1, 2, 3, 4, 0x18, 1, 0x2d, 0x00, 0x00, 0x80, 0x3f
            ]
        );
    }
}
