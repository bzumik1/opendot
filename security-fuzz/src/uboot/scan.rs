pub struct Scan<'a>(pub &'a str);

impl<'a> Scan<'a> {
    pub fn word(&mut self, word: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(word)?;
        Some(())
    }

    pub fn hex<const N: usize>(&mut self) -> Option<[u8; N]> {
        let text = self.0.get(..2 * N)?.as_bytes();
        let digit = |byte: u8| b"0123456789abcdef".iter().position(|found| *found == byte);
        let mut out = [0; N];
        for (byte, pair) in out.iter_mut().zip(text.chunks(2)) {
            *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
        }
        self.0 = &self.0[2 * N..];
        Some(out)
    }

    pub fn number(&mut self) -> Option<u32> {
        let digits = self.0.bytes().take_while(u8::is_ascii_digit).count();
        let text = &self.0[..digits];
        if text.is_empty() || digits > 10 || (digits > 1 && text.starts_with('0')) {
            return None;
        }
        let value = text
            .bytes()
            .fold(0u64, |sum, digit| sum * 10 + u64::from(digit - b'0'));
        self.0 = &self.0[digits..];
        u32::try_from(value).ok()
    }

    pub fn until(&mut self, stops: &[char]) -> &'a str {
        let end = self.0.find(stops).unwrap_or(self.0.len());
        let (found, rest) = self.0.split_at(end);
        self.0 = rest;
        found
    }

    pub fn either(&mut self, words: &[&str]) -> Option<usize> {
        let found = words.iter().position(|word| self.0.starts_with(word))?;
        self.0 = &self.0[words[found].len()..];
        Some(found)
    }

    pub fn done(&self) -> bool {
        self.0.is_empty()
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn wide<const N: usize>(seed: &[u8]) -> [u8; N] {
    let mut out = [0; N];
    if let Some(last) = seed.last() {
        out.fill(*last);
    }
    let length = seed.len().min(N);
    out[..length].copy_from_slice(&seed[..length]);
    out
}
