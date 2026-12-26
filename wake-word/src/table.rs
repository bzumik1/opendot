#[derive(Clone, Copy)]
pub struct Table<'a> {
    data: &'a [u8],
    at: usize,
}

pub fn bytes<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn word(data: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(bytes(data, at)?)).ok()
}

impl<'a> Table<'a> {
    pub fn root(data: &'a [u8], identifier: &[u8; 4]) -> Option<Table<'a>> {
        if bytes::<4>(data, 4)? != *identifier {
            return None;
        }
        Some(Table {
            data,
            at: word(data, 0)?,
        })
    }

    fn field(&self, index: usize) -> Option<usize> {
        let back = i32::from_le_bytes(bytes(self.data, self.at)?);
        let directory = usize::try_from(i64::try_from(self.at).ok()? - i64::from(back)).ok()?;
        let size = usize::from(u16::from_le_bytes(bytes(self.data, directory)?));
        let entry = 4 + 2 * index;
        if entry + 2 > size {
            return None;
        }
        let entry = directory.checked_add(entry)?;
        match u16::from_le_bytes(bytes(self.data, entry)?) {
            0 => None,
            offset => self.at.checked_add(usize::from(offset)),
        }
    }

    fn follow(&self, index: usize) -> Option<usize> {
        let at = self.field(index)?;
        at.checked_add(word(self.data, at)?)
    }

    pub fn byte(&self, index: usize) -> i8 {
        self.field(index)
            .and_then(|at| bytes::<1>(self.data, at))
            .map_or(0, i8::from_le_bytes)
    }

    pub fn has(&self, index: usize) -> bool {
        self.field(index).is_some()
    }

    pub fn int(&self, index: usize) -> i32 {
        self.field(index)
            .and_then(|at| bytes(self.data, at))
            .map_or(0, i32::from_le_bytes)
    }

    pub fn table(&self, index: usize) -> Option<Table<'a>> {
        Some(Table {
            data: self.data,
            at: self.follow(index)?,
        })
    }

    pub fn vector(&self, index: usize, width: usize) -> Option<&'a [u8]> {
        let at = self.follow(index)?;
        let size = word(self.data, at)?.checked_mul(width)?;
        let start = at.checked_add(4)?;
        self.data.get(start..start.checked_add(size)?)
    }

    pub fn ints(&self, index: usize) -> Vec<i32> {
        self.vector(index, 4).map_or_else(Vec::new, ints)
    }

    pub fn tables(&self, index: usize) -> Vec<Table<'a>> {
        let Some(offsets) = self.vector(index, 4) else {
            return Vec::new();
        };
        let start = offsets.as_ptr() as usize - self.data.as_ptr() as usize;
        ints(offsets)
            .into_iter()
            .enumerate()
            .map(|(i, offset)| Table {
                data: self.data,
                at: (start + 4 * i).saturating_add(offset as u32 as usize),
            })
            .collect()
    }
}

pub fn ints(data: &[u8]) -> Vec<i32> {
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| i32::from_le_bytes(*chunk))
        .collect()
}
