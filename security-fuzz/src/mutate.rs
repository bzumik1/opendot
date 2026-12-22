pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn number(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut out = self.0;
        out = (out ^ (out >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        out = (out ^ (out >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        out ^ (out >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.number() % limit.max(1) as u64) as usize
    }

    fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| self.number() as u8).collect()
    }
}

const EDGES: [u64; 10] = [
    0,
    1,
    0x7f,
    0x80,
    0xff,
    0x7fff,
    0xffff,
    0x7fff_ffff,
    0xffff_ffff,
    u64::MAX,
];

fn step(random: &mut Random, data: &mut Vec<u8>, seeds: &[Vec<u8>], longest: usize) {
    let at = random.below(data.len() + 1);
    let end = at + random.below((data.len() - at).min(32) + 1);
    match random.below(9) {
        0 | 1 if at < data.len() => data[at] ^= 1 << random.below(8),
        2 if at < data.len() => data[at] = random.number() as u8,
        3 => {
            let count = 1 + random.below(16);
            data.splice(at..at, random.bytes(count));
        }
        4 => {
            data.drain(at..end);
        }
        5 => {
            let piece = data[at..end].repeat(1 + random.below(8));
            data.splice(at..at, piece);
        }
        6 => {
            let value = EDGES[random.below(EDGES.len())];
            let width = [1, 2, 4, 8][random.below(4)];
            let bytes = match random.below(2) {
                0 => value.to_le_bytes()[..width].to_vec(),
                _ => value.to_be_bytes()[8 - width..].to_vec(),
            };
            let end = (at + width).min(data.len());
            data.splice(at..end, bytes);
        }
        7 if !seeds.is_empty() => {
            let other = &seeds[random.below(seeds.len())];
            let from = random.below(other.len() + 1);
            data.truncate(at);
            data.extend(&other[from..]);
        }
        8 => data.truncate(at),
        _ => {
            let count = random.below(24);
            data.extend(random.bytes(count));
        }
    }
    data.truncate(longest);
}

pub fn input(random: &mut Random, seeds: &[Vec<u8>], longest: usize) -> Vec<u8> {
    if seeds.is_empty() || random.below(8) == 0 {
        let most = [16, 128, longest][random.below(3)].min(longest);
        let count = random.below(most + 1);
        return random.bytes(count);
    }
    let mut data = seeds[random.below(seeds.len())].clone();
    data.truncate(longest);
    for _ in 0..=random.below(6) {
        step(random, &mut data, seeds, longest);
    }
    data
}
