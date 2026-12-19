use std::io::{self, Write};
use std::path::Path;

use bootctl::file::VOLUME_LEB_BYTES;
use bootctl::identity::{BuildIdentity, SystemId};
use otactl::approved::Package;
use otactl::measure::{fit_path, system_path};
use sha2::{Digest, Sha256};

const PAGE: u32 = 4096;
const LEB: u32 = VOLUME_LEB_BYTES as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Dense,
    Sparse,
    BlankEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub seed: u32,
    pub system: u32,
    pub fit: u32,
    pub shape: Shape,
}

impl Spec {
    fn page(&self, kind: u32, bytes: u32, page: u32) -> Vec<u8> {
        let filled = match self.shape {
            Shape::Dense => true,
            Shape::Sparse => (page * PAGE).is_multiple_of(LEB) || (page + 1) * PAGE >= bytes,
            Shape::BlankEnd => page == 0 || page / (LEB / PAGE) < (bytes - 1) / LEB,
        };
        if !filled {
            return vec![0xff; PAGE as usize];
        }
        let mut data: Vec<u8> = (0..PAGE / 4)
            .flat_map(|i| {
                (self.seed << 25 ^ kind << 24 ^ page << 10 ^ i)
                    .wrapping_add(1)
                    .wrapping_mul(2_654_435_761)
                    .to_le_bytes()
            })
            .collect();
        data[0] ^= self.seed as u8;
        data
    }

    fn part(&self, kind: u32, bytes: u32, to: &mut impl Write) -> io::Result<()> {
        for page in 0..bytes.div_ceil(PAGE) {
            let n = PAGE.min(bytes - page * PAGE) as usize;
            to.write_all(&self.page(kind, bytes, page)[..n])?;
        }
        Ok(())
    }

    pub fn send(&self, to: &mut impl Write) -> io::Result<()> {
        self.part(0, self.system, to)?;
        self.part(1, self.fit, to)
    }

    pub fn package(&self) -> Package {
        let sha = |kind, bytes| {
            let mut hash = Sha256::new();
            self.part(kind, bytes, &mut Hasher(&mut hash)).unwrap();
            hash.finalize().into()
        };
        Package {
            fit_bytes: self.fit,
            identity: BuildIdentity {
                fit_sha256: sha(1, self.fit),
                system: SystemId {
                    bytes: self.system,
                    sha256: sha(0, self.system),
                },
            },
        }
    }

    pub fn write_files(&self, builds: &Path, package: &Package) {
        let mut system = Vec::new();
        let mut fit = Vec::new();
        self.part(0, self.system, &mut system).unwrap();
        self.part(1, self.fit, &mut fit).unwrap();
        std::fs::write(system_path(builds, package), system).unwrap();
        std::fs::write(fit_path(builds, package), fit).unwrap();
    }
}

struct Hasher<'a>(&'a mut Sha256);

impl Write for Hasher<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.update(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
