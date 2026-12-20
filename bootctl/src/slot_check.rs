use crate::{
    Slot,
    approved::{Approved, MAX_LIST_BYTES, Package, is_name},
    confirm::VerifyingKey,
    identity::hex,
};
use std::io;

pub const MAX_REQUEST: usize = 20 + 1 + 64 + 1 + MAX_LIST_BYTES;

pub struct SlotCheck {
    slot: Slot,
    approver: [u8; 32],
    sequence: u64,
    version: String,
    package: Package,
}

fn invalid() -> io::Error {
    io::Error::other("invalid slot verification request")
}

impl SlotCheck {
    pub fn parse(slot: Slot, approver: &VerifyingKey, bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_REQUEST {
            return Err(invalid());
        }
        let end = bytes.iter().position(|b| *b == b'\n').ok_or_else(invalid)?;
        let header = std::str::from_utf8(&bytes[..end]).map_err(|_| invalid())?;
        let (seq, version) = header.split_once(' ').ok_or_else(invalid)?;
        let sequence = seq.parse::<u64>().map_err(|_| invalid())?;
        if sequence == 0 || sequence.to_string() != seq || !is_name(version) {
            return Err(invalid());
        }
        let approval = Approved::open(approver, &bytes[end + 1..]).map_err(io::Error::other)?;
        if approval.sequence != sequence {
            return Err(io::Error::other("unexpected approval sequence"));
        }
        let package = approval
            .builds
            .version(version)
            .ok_or_else(|| io::Error::other("version absent from approval"))?
            .package;
        Ok(Self {
            slot,
            approver: approver.to_bytes(),
            sequence,
            version: version.into(),
            package,
        })
    }

    pub fn slot(&self) -> Slot {
        self.slot
    }

    pub fn package(&self) -> &Package {
        &self.package
    }

    pub fn reply(&self) -> String {
        let build = &self.package.identity;
        format!(
            "verified slot={} approval={} version={} fit_bytes={} system_bytes={} fit_sha256={} system_sha256={} approver={}\n",
            self.slot,
            self.sequence,
            self.version,
            self.package.fit_bytes,
            build.system.bytes,
            hex(&build.fit_sha256),
            hex(&build.system.sha256),
            hex(&self.approver)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approved::{HEADER, signed_message, with_signature};
    use ed25519_dalek::{Signer, SigningKey};

    fn fixture() -> (VerifyingKey, Vec<u8>) {
        let key = SigningKey::from_bytes(&[9; 32]);
        let body = format!(
            "{HEADER}\nsequence 7\nbuild v1 12 {} 4096 {}\n",
            hex(&[1; 32]),
            hex(&[2; 32])
        );
        let signed = key.sign(&signed_message(&body));
        (
            key.verifying_key(),
            with_signature(&body, &signed.to_bytes()),
        )
    }

    #[test]
    fn only_a_canonical_header_and_exact_signed_list_are_accepted() {
        let (key, list) = fixture();
        for header in [
            "", "7 v1", "07 v1\n", "7 v1\r\n", "7 v1 \n", "7 v1\0\n", "7 v2\n", "8 v1\n",
            "7  v1\n", "+7 v1\n", "7 v1\n\n",
        ] {
            let input = [header.as_bytes(), &list].concat();
            assert!(
                SlotCheck::parse(Slot::A, &key, &input).is_err(),
                "{header:?}"
            );
        }
        let mut input = [b"7 v1\n".as_slice(), &list].concat();
        for slot in Slot::ALL {
            let check = SlotCheck::parse(slot, &key, &input).unwrap();
            assert_eq!(
                check.reply(),
                format!(
                    "verified slot={slot} approval=7 version=v1 fit_bytes=12 system_bytes=4096 fit_sha256={} system_sha256={} approver={}\n",
                    hex(&[1; 32]),
                    hex(&[2; 32]),
                    hex(&key.to_bytes())
                )
            );
        }
        input.push(0);
        assert!(SlotCheck::parse(Slot::A, &key, &input).is_err());
        input.resize(MAX_REQUEST + 1, 0);
        assert!(SlotCheck::parse(Slot::A, &key, &input).is_err());
    }
}
