use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;

use bootctl::file::VOLUME_LEB_BYTES;
use sha2::{Digest, Sha256};

use crate::sys;
use crate::verify::invalid;

pub(super) trait Lebs {
    fn count(&self) -> usize;
    fn erase(&mut self, lnum: usize) -> io::Result<()>;
    fn mapped(&mut self, lnum: usize) -> io::Result<bool>;
    fn change(&mut self, lnum: usize, data: &[u8]) -> io::Result<()>;
    fn read(&mut self, lnum: usize, data: &mut [u8]) -> io::Result<()>;
}

pub(super) struct Volume<'a> {
    pub file: &'a File,
    pub lebs: usize,
}

impl Lebs for Volume<'_> {
    fn count(&self) -> usize {
        self.lebs
    }

    fn erase(&mut self, lnum: usize) -> io::Result<()> {
        sys::erase_leb(self.file, lnum as i32)
    }

    fn mapped(&mut self, lnum: usize) -> io::Result<bool> {
        sys::leb_mapped(self.file, lnum as i32)
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> io::Result<()> {
        sys::start_leb_change(self.file, lnum as i32, data.len() as i32)?;
        let mut file = self.file;
        match file.write(data) {
            Ok(count) if count == data.len() => Ok(()),
            Ok(_) => Err(io::Error::other("short slot LEB change")),
            Err(error) => Err(error),
        }
    }

    fn read(&mut self, lnum: usize, data: &mut [u8]) -> io::Result<()> {
        self.file
            .read_exact_at(data, (lnum * VOLUME_LEB_BYTES) as u64)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Withheld {
    First,
    Last,
}

pub(super) fn wipe(lebs: &mut impl Lebs) -> io::Result<()> {
    for lnum in 0..lebs.count() {
        lebs.erase(lnum)?;
        if lebs.mapped(lnum)? {
            return Err(invalid("slot LEB stayed mapped after its erase"));
        }
    }
    Ok(())
}

fn put(lebs: &mut impl Lebs, lnum: usize, data: &[u8]) -> io::Result<()> {
    if lebs.mapped(lnum)? {
        return Err(invalid("slot LEB is mapped before its write"));
    }
    if data.iter().all(|byte| *byte == 0xff) {
        return Ok(());
    }
    lebs.change(lnum, data)
}

fn span(total: usize, lnum: usize) -> usize {
    VOLUME_LEB_BYTES.min(total - lnum * VOLUME_LEB_BYTES)
}

fn stored(
    lebs: &mut impl Lebs,
    total: usize,
    chosen: impl Iterator<Item = usize>,
) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut chunk = vec![0; VOLUME_LEB_BYTES];
    for lnum in chosen {
        let part = &mut chunk[..span(total, lnum)];
        lebs.read(lnum, part)?;
        hash.update(part);
    }
    Ok(hash.finalize().into())
}

pub(super) fn fill(
    source: &mut impl Read,
    lebs: &mut impl Lebs,
    bytes: u32,
    expected: &[u8; 32],
    withheld: Withheld,
    last: bool,
    before_finish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let total = bytes as usize;
    if total == 0 {
        return Err(invalid("empty install payload"));
    }
    let count = total.div_ceil(VOLUME_LEB_BYTES);
    if count > lebs.count() {
        return Err(invalid("install payload exceeds its volume"));
    }
    let keep = match withheld {
        Withheld::First => 0,
        Withheld::Last => count - 1,
    };
    let mut stream = Sha256::new();
    let mut written = Sha256::new();
    let mut kept = Vec::new();
    for lnum in 0..count {
        let mut chunk = vec![0; span(total, lnum)];
        source.read_exact(&mut chunk)?;
        stream.update(&chunk);
        if lnum == keep {
            kept = chunk;
        } else {
            put(lebs, lnum, &chunk)?;
            written.update(&chunk);
        }
    }
    if <[u8; 32]>::from(stream.finalize()) != *expected {
        return Err(invalid("install stream digest mismatch"));
    }
    if last && source.read(&mut [0])? != 0 {
        return Err(invalid("trailing install data"));
    }
    let others = (0..count).filter(|lnum| *lnum != keep);
    if stored(lebs, total, others)? != <[u8; 32]>::from(written.finalize()) {
        return Err(invalid("slot readback mismatch before the withheld LEB"));
    }
    before_finish()?;
    put(lebs, keep, &kept)?;
    if stored(lebs, total, 0..count)? != *expected {
        let _ = lebs.erase(keep);
        return Err(invalid("slot readback mismatch"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Model {
        lebs: Vec<Option<Vec<u8>>>,
        log: Vec<String>,
        stuck: Option<usize>,
        flip: Option<usize>,
        flip_after: Option<usize>,
    }

    impl Model {
        fn new(count: usize) -> Self {
            Self {
                lebs: vec![Some(vec![7; VOLUME_LEB_BYTES]); count],
                ..Self::default()
            }
        }

        fn content(&self, total: usize) -> Vec<u8> {
            let mut all = Vec::new();
            for leb in &self.lebs {
                let mut data = leb.clone().unwrap_or_default();
                data.resize(VOLUME_LEB_BYTES, 0xff);
                all.extend(data);
            }
            all.truncate(total);
            all
        }

        fn changes(&self) -> Vec<&str> {
            self.log
                .iter()
                .filter(|op| op.starts_with("change"))
                .map(String::as_str)
                .collect()
        }
    }

    impl Lebs for Model {
        fn count(&self) -> usize {
            self.lebs.len()
        }

        fn erase(&mut self, lnum: usize) -> io::Result<()> {
            self.log.push(format!("erase {lnum}"));
            if self.stuck != Some(lnum) {
                self.lebs[lnum] = None;
            }
            Ok(())
        }

        fn mapped(&mut self, lnum: usize) -> io::Result<bool> {
            Ok(self.lebs[lnum].is_some())
        }

        fn change(&mut self, lnum: usize, data: &[u8]) -> io::Result<()> {
            assert!(self.lebs[lnum].is_none());
            assert!(!data.is_empty() && data.len() <= VOLUME_LEB_BYTES);
            self.log.push(format!("change {lnum}"));
            let mut data = data.to_vec();
            if self.flip == Some(lnum) || self.flip_after == Some(self.changes().len()) {
                data[0] ^= 1;
            }
            self.lebs[lnum] = Some(data);
            Ok(())
        }

        fn read(&mut self, lnum: usize, data: &mut [u8]) -> io::Result<()> {
            let mut leb = self.lebs[lnum].clone().unwrap_or_default();
            leb.resize(VOLUME_LEB_BYTES, 0xff);
            data.copy_from_slice(&leb[..data.len()]);
            Ok(())
        }
    }

    fn payload(size: usize) -> Vec<u8> {
        (0..size).map(|at| (at % 251) as u8).collect()
    }

    fn run(
        model: &mut Model,
        data: &[u8],
        size: usize,
        hash: &[u8; 32],
        withheld: Withheld,
        last: bool,
    ) -> io::Result<()> {
        fill(
            &mut &data[..],
            model,
            size as u32,
            hash,
            withheld,
            last,
            || Ok(()),
        )
    }

    #[test]
    fn wipe_erases_every_leb_from_the_first() {
        let mut model = Model::new(4);
        wipe(&mut model).unwrap();
        assert_eq!(model.log, ["erase 0", "erase 1", "erase 2", "erase 3"]);
        assert!(model.lebs.iter().all(Option::is_none));
        let mut model = Model::new(4);
        model.stuck = Some(2);
        assert!(wipe(&mut model).is_err());
        assert_eq!(model.log, ["erase 0", "erase 1", "erase 2"]);
    }

    #[test]
    fn exact_boundaries_in_both_orders() {
        for size in [
            1,
            VOLUME_LEB_BYTES - 1,
            VOLUME_LEB_BYTES,
            VOLUME_LEB_BYTES + 1,
            3 * VOLUME_LEB_BYTES,
        ] {
            let data = payload(size);
            let hash = Sha256::digest(&data).into();
            let count = size.div_ceil(VOLUME_LEB_BYTES);
            for withheld in [Withheld::First, Withheld::Last] {
                let mut model = Model::new(4);
                wipe(&mut model).unwrap();
                run(&mut model, &data, size, &hash, withheld, true).unwrap();
                assert_eq!(model.content(size), data);
                assert!(model.lebs[count..].iter().all(Option::is_none));
                let mut order: Vec<String> = (0..count).map(|l| format!("change {l}")).collect();
                if withheld == Withheld::First {
                    order.rotate_left(1);
                }
                assert_eq!(model.changes(), order);
            }
        }
    }

    #[test]
    fn bad_stream_never_writes_the_withheld_leb() {
        let size = 2 * VOLUME_LEB_BYTES + 3;
        let data = payload(size);
        let hash = Sha256::digest(&data).into();
        for withheld in [Withheld::First, Withheld::Last] {
            let keep = if withheld == Withheld::First { 0 } else { 2 };
            for fault in 0..4 {
                let mut bad = data.clone();
                match fault {
                    0 => bad.truncate(size - 1),
                    1 => bad[size - 1] ^= 1,
                    2 => bad.push(0),
                    _ => (),
                }
                let mut model = Model::new(4);
                wipe(&mut model).unwrap();
                let mut reached = false;
                let result = fill(
                    &mut bad.as_slice(),
                    &mut model,
                    size as u32,
                    &hash,
                    withheld,
                    true,
                    || {
                        reached = true;
                        Err(io::Error::other("approval changed"))
                    },
                );
                assert!(result.is_err());
                assert_eq!(reached, fault == 3);
                assert!(model.lebs[keep].is_none());
            }
        }
    }

    #[test]
    fn readback_gates_the_first_leb() {
        let size = 3 * VOLUME_LEB_BYTES;
        let data = payload(size);
        let hash = Sha256::digest(&data).into();
        let mut model = Model::new(4);
        wipe(&mut model).unwrap();
        model.flip = Some(2);
        assert!(run(&mut model, &data, size, &hash, Withheld::First, true).is_err());
        assert_eq!(model.changes(), ["change 1", "change 2"]);
        assert!(model.lebs[0].is_none());
        let mut model = Model::new(4);
        wipe(&mut model).unwrap();
        model.flip_after = Some(3);
        assert!(run(&mut model, &data, size, &hash, Withheld::First, true).is_err());
        assert_eq!(model.changes(), ["change 1", "change 2", "change 0"]);
        assert_eq!(model.log.last().unwrap(), "erase 0");
        assert!(model.lebs[0].is_none());
    }

    #[test]
    fn mapped_or_oversized_targets_are_refused() {
        let size = VOLUME_LEB_BYTES + 1;
        let data = payload(size);
        let hash = Sha256::digest(&data).into();
        let mut model = Model::new(4);
        assert!(run(&mut model, &data, size, &hash, Withheld::Last, false).is_err());
        assert!(model.changes().is_empty());
        let mut model = Model::new(1);
        wipe(&mut model).unwrap();
        assert!(run(&mut model, &data, size, &hash, Withheld::Last, false).is_err());
        assert!(model.changes().is_empty());
        assert!(run(&mut model, &[], 0, &hash, Withheld::Last, false).is_err());
    }

    #[test]
    fn erased_content_stays_unmapped() {
        let size = 3 * VOLUME_LEB_BYTES;
        let mut data = payload(size);
        data[VOLUME_LEB_BYTES..2 * VOLUME_LEB_BYTES].fill(0xff);
        let hash = Sha256::digest(&data).into();
        let mut model = Model::new(4);
        wipe(&mut model).unwrap();
        run(&mut model, &data, size, &hash, Withheld::Last, false).unwrap();
        assert_eq!(model.changes(), ["change 0", "change 2"]);
        assert_eq!(model.content(size), data);
    }
}
