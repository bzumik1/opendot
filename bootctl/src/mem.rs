use crate::record::{LEB_SIZE, PAD_BYTE};
use crate::store::{COPIES, IoError, RecordStore};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    PowerCutBefore,
    PowerCutTorn(usize),
    PowerCutAfter,
    WriteFails,
    WriteFailsLanded,
    WriteLandsCorrupt { offset: usize, xor: u8 },
    ReadFails,
    ReadCorrupt { offset: usize, xor: u8 },
    ReadShort(usize),
}

impl Fault {
    pub fn is_power_cut(self) -> bool {
        matches!(
            self,
            Fault::PowerCutBefore | Fault::PowerCutTorn(_) | Fault::PowerCutAfter
        )
    }

    pub fn hits_read(self) -> bool {
        self.is_power_cut()
            || matches!(
                self,
                Fault::ReadFails | Fault::ReadCorrupt { .. } | Fault::ReadShort(_)
            )
    }

    pub fn hits_change(self) -> bool {
        self.is_power_cut()
            || matches!(
                self,
                Fault::WriteFails | Fault::WriteFailsLanded | Fault::WriteLandsCorrupt { .. }
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Read,
    Change,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op {
    pub index: u64,
    pub kind: OpKind,
    pub lnum: usize,
}

#[derive(Clone, Debug)]
pub struct MemStore {
    pub lebs: [Vec<u8>; COPIES],
    pub powered: bool,
    pub log: Vec<Op>,
    pub fired: u32,
    ops: u64,
    faults: Vec<(u64, Fault)>,
}

impl Default for MemStore {
    fn default() -> Self {
        MemStore::erased()
    }
}

impl MemStore {
    pub fn erased() -> Self {
        MemStore {
            lebs: [vec![PAD_BYTE; LEB_SIZE], vec![PAD_BYTE; LEB_SIZE]],
            powered: true,
            log: Vec::new(),
            fired: 0,
            ops: 0,
            faults: Vec::new(),
        }
    }

    pub fn with_copies(copy0: Vec<u8>, copy1: Vec<u8>) -> Self {
        let mut store = MemStore::erased();
        store.lebs = [copy0, copy1];
        store
    }

    pub fn inject(&mut self, at_op: u64, fault: Fault) {
        self.faults.push((at_op, fault));
    }

    pub fn clear_faults(&mut self) {
        self.faults.clear();
    }

    pub fn ops(&self) -> u64 {
        self.ops
    }

    pub fn power_on(&mut self) {
        self.powered = true;
    }

    fn next_op(&mut self, kind: OpKind, lnum: usize) -> Result<Option<Fault>, IoError> {
        if !self.powered {
            return Err(IoError::PowerLost);
        }
        let index = self.ops;
        self.ops += 1;
        self.log.push(Op { index, kind, lnum });
        Ok(self
            .faults
            .iter()
            .find(|(at, _)| *at == index)
            .map(|(_, f)| *f))
    }

    fn cut(&mut self) -> IoError {
        self.powered = false;
        IoError::PowerLost
    }
}

impl RecordStore for MemStore {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        if lnum >= COPIES {
            return Err(IoError::Read);
        }
        let fault = self.next_op(OpKind::Read, lnum)?;
        let mut data = self.lebs[lnum].clone();
        if fault.is_some_and(Fault::hits_read) {
            self.fired += 1;
        }
        match fault {
            None => Ok(data),
            Some(Fault::ReadFails) => Err(IoError::Read),
            Some(Fault::ReadCorrupt { offset, xor }) => {
                if let Some(b) = data.get_mut(offset) {
                    *b ^= xor;
                }
                Ok(data)
            }
            Some(Fault::ReadShort(len)) => {
                data.truncate(len);
                Ok(data)
            }
            Some(Fault::PowerCutBefore | Fault::PowerCutTorn(_) | Fault::PowerCutAfter) => {
                Err(self.cut())
            }
            Some(_) => Ok(data),
        }
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        if lnum >= COPIES || data.len() != LEB_SIZE {
            return Err(IoError::Write);
        }
        let fault = self.next_op(OpKind::Change, lnum)?;
        if fault.is_some_and(Fault::hits_change) {
            self.fired += 1;
        }
        match fault {
            None => {
                self.lebs[lnum] = data.to_vec();
                Ok(())
            }
            Some(Fault::PowerCutBefore) => Err(self.cut()),
            Some(Fault::PowerCutTorn(n)) => {
                let n = n.min(LEB_SIZE);
                self.lebs[lnum][..n].copy_from_slice(&data[..n]);
                Err(self.cut())
            }
            Some(Fault::PowerCutAfter) => {
                self.lebs[lnum] = data.to_vec();
                Err(self.cut())
            }
            Some(Fault::WriteFails) => Err(IoError::Write),
            Some(Fault::WriteFailsLanded) => {
                self.lebs[lnum] = data.to_vec();
                Err(IoError::Write)
            }
            Some(Fault::WriteLandsCorrupt { offset, xor }) => {
                let mut stored = data.to_vec();
                if let Some(b) = stored.get_mut(offset) {
                    *b ^= xor;
                }
                self.lebs[lnum] = stored;
                Ok(())
            }
            Some(_) => {
                self.lebs[lnum] = data.to_vec();
                Ok(())
            }
        }
    }
}
