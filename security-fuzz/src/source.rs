pub struct Source<'a>(&'a [u8]);

impl<'a> Source<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self(data)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn rest(&self) -> &'a [u8] {
        self.0
    }

    pub fn take(&mut self, count: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at(count.min(self.0.len()));
        self.0 = rest;
        taken
    }

    pub fn array<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0; N];
        let taken = self.take(N);
        out[..taken.len()].copy_from_slice(taken);
        out
    }

    pub fn byte(&mut self) -> u8 {
        self.array::<1>()[0]
    }

    pub fn bool(&mut self) -> bool {
        self.byte() & 1 == 1
    }

    pub fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.array())
    }

    pub fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.array())
    }

    pub fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.array())
    }

    pub fn number(&mut self) -> u64 {
        const EDGES: [u64; 12] = [
            0,
            1,
            2,
            127,
            128,
            255,
            65_535,
            0x7fff_ffff,
            0xffff_fffe,
            0xffff_ffff,
            i64::MAX as u64,
            u64::MAX,
        ];
        match self.byte() {
            index @ 0..=11 => EDGES[usize::from(index)],
            12..=127 => u64::from(self.byte()),
            128..=191 => u64::from(self.u16()),
            192..=223 => u64::from(self.u32()),
            _ => self.u64(),
        }
    }

    pub fn below(&mut self, limit: usize) -> usize {
        if limit <= 256 {
            usize::from(self.byte()) % limit
        } else {
            usize::from(self.u16()) % limit
        }
    }

    pub fn pick<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[self.below(choices.len())]
    }

    pub fn block(&mut self) -> &'a [u8] {
        let length = usize::from(self.byte());
        self.take(length)
    }

    pub fn text(&mut self, words: &[&str]) -> String {
        let mut out = String::new();
        let pieces = self.below(48);
        for _ in 0..pieces {
            if self.is_empty() {
                break;
            }
            match self.byte() {
                raw @ 224..=255 => {
                    let raw = self.take(usize::from(raw - 223));
                    out.push_str(&String::from_utf8_lossy(raw));
                }
                192..=223 => out.push_str(&self.number().to_string()),
                index => out.push_str(words[usize::from(index) % words.len()]),
            }
        }
        out
    }
}

pub fn cuts(length: usize, seed: u8) -> [usize; 4] {
    let span = length.max(1);
    [
        0,
        length / 2,
        length.saturating_sub(1),
        usize::from(seed) * 257 % span,
    ]
}
