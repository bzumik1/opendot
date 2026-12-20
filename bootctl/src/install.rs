use crate::{
    Slot,
    approved::Package,
    identity::{BootId, hex, unhex},
    record::{SEQ_FIRST, SEQ_LAST},
};
use std::io::{self, BufRead, Read};

pub const READY: &[u8] = b"ready\n";
const MAX_HEADER: u64 = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Install {
    pub boot_id: BootId,
    pub slot: Slot,
    pub seq: u32,
    pub approval_sequence: u64,
    pub package: Package,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid install request")
}

impl Install {
    pub fn header(&self) -> String {
        format!(
            "ODINSTALL1 {} {} {} {} {}\n",
            hex(&self.boot_id),
            self.slot,
            self.seq,
            self.approval_sequence,
            self.package
        )
    }

    pub fn receipt(&self, seq: u32) -> String {
        format!("installed {seq} {}", self.header())
    }

    pub fn read(input: &mut impl BufRead) -> io::Result<Self> {
        let mut line = String::new();
        input.take(MAX_HEADER).read_line(&mut line)?;
        let fields: Vec<_> = line
            .strip_suffix('\n')
            .ok_or_else(invalid)?
            .split(' ')
            .collect();
        let ["ODINSTALL1", id, slot, seq, approval, rest @ ..] = fields.as_slice() else {
            return Err(invalid());
        };
        let request = Self {
            boot_id: unhex(id).ok_or_else(invalid)?,
            slot: Slot::from_letter(slot).ok_or_else(invalid)?,
            seq: seq.parse().map_err(|_| invalid())?,
            approval_sequence: approval.parse().map_err(|_| invalid())?,
            package: Package::from_fields(rest).map_err(|_| invalid())?,
        };
        if !(SEQ_FIRST..=SEQ_LAST).contains(&request.seq)
            || request.approval_sequence == 0
            || request.header() != line
        {
            return Err(invalid());
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_canonical_header_preserves_payload() {
        let line = format!(
            "ODINSTALL1 {} b 42 17 123 {} 4096 {}\n",
            "ab".repeat(16),
            "cd".repeat(32),
            "ef".repeat(32)
        );
        let stream = format!("{line}\0\nbody");
        let mut bytes = stream.as_bytes();
        assert_eq!(Install::read(&mut bytes).unwrap().header(), line);
        assert_eq!(bytes, b"\0\nbody");
        for bad in ["ODINSTALL2", "odinstall1", "ODINSTALL1 "] {
            assert!(Install::read(&mut line.replace("ODINSTALL1", bad).as_bytes()).is_err());
        }
        for bad in [
            "a 042 17",
            "c 42 17",
            "b 42 0",
            "b 42 +17",
            "b 0 17",
            "b 4294967295 17",
            "b 42 18446744073709551616",
        ] {
            assert!(Install::read(&mut line.replace("b 42 17", bad).as_bytes()).is_err());
        }
        for bad in [
            line.to_uppercase(),
            line.replace('\n', "\r\n"),
            line.replace("4096", "4095"),
            line.trim().to_owned(),
        ] {
            assert!(Install::read(&mut bad.as_bytes()).is_err());
        }
        let mut oversized = &[b'x'; 4096][..];
        assert!(Install::read(&mut oversized).is_err());
        assert_eq!(oversized.len(), 4096 - MAX_HEADER as usize);
    }
}
