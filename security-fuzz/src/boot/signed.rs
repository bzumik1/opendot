use crate::{
    common::{device_key, identity},
    source::Source,
};
use bootctl::{
    Slot,
    chosen::BootReason,
    confirm::{SIGNED_STATEMENT_BYTES, STATEMENT_BYTES},
    record::{self, RECORD_LEN, Record},
    remote::probe_via,
};
use ed25519_dalek::Signer;

const CONTEXTS: [&[u8]; 3] = [
    b"opendot boot observation 2\0",
    b"opendot device statement 2\0",
    b"",
];
const RAW: usize = STATEMENT_BYTES - RECORD_LEN;

pub fn statement(data: &[u8]) {
    let mut source = Source::new(data);
    let device = device_key(1);
    let key = device.verifying_key().to_bytes();
    let build = identity([source.byte() % 3; 8]);
    let slot = source.pick(&Slot::ALL);
    let raw = Record {
        seq: (source.number() as u32).clamp(1, u32::MAX - 1),
        active: source.pick(&Slot::ALL),
        flags: 7,
        max_fail: 3,
        commit_time: 0,
        build_id: [build.system.build_id(); 2],
    }
    .encode()
    .expect("a valid record");

    let mut statement = Vec::with_capacity(STATEMENT_BYTES);
    statement.extend(key);
    statement.extend([0; 32]);
    statement.extend(source.array::<32>());
    statement.extend(source.array::<16>());
    statement.extend([
        slot.index(),
        source.byte() % 12,
        source.byte() % 18,
        source.byte() % 4,
    ]);
    statement.extend((source.number() as u32).to_le_bytes());
    statement.extend(build.system.bytes.to_le_bytes());
    statement.extend(build.fit_sha256);
    statement.extend(build.system.sha256);
    statement.extend([source.byte() % 2, 0, 0, 0]);
    statement.extend(if source.byte().is_multiple_of(4) {
        &[0; RECORD_LEN][..]
    } else {
        &raw[..RECORD_LEN]
    });
    assert_eq!(statement.len(), STATEMENT_BYTES);
    for _ in 0..source.below(4) {
        let at = source.below(STATEMENT_BYTES);
        statement[at] ^= source.byte();
    }
    let context = CONTEXTS[usize::from(source.byte() % 16).min(3) % 3];
    let echo = !source.byte().is_multiple_of(16);
    let forged = source.byte().is_multiple_of(16);
    let mut nonce = [0; 32];
    let observed = probe_via(&key, |query| {
        nonce.copy_from_slice(&query[8..]);
        assert_eq!(&query[..8], b"ODREAD2\n");
        if echo {
            statement[32..64].copy_from_slice(&nonce);
        }
        let signer = if forged {
            device_key(2)
        } else {
            device.clone()
        };
        let signature = signer.sign(&[context, &statement].concat());
        let mut signed = [0; SIGNED_STATEMENT_BYTES];
        signed[..STATEMENT_BYTES].copy_from_slice(&statement);
        signed[STATEMENT_BYTES..].copy_from_slice(&signature.to_bytes());
        Ok(signed)
    });
    let Ok(observed) = observed else {
        return;
    };
    assert!(!forged && context == CONTEXTS[0]);
    assert_eq!(
        (&statement[..32], &statement[32..64]),
        (&key[..], &nonce[..])
    );
    assert_eq!(
        observed.current,
        record::parse(&statement[RAW..]).ok(),
        "the record of the statement"
    );
    let running = &observed.seen.running;
    let boot = running.boot();
    assert_eq!(statement[112], boot.slot.index());
    assert_eq!(BootReason::ALL[usize::from(statement[113])], boot.reason);
    assert_eq!(boot.trial, boot.reason.is_trial());
    assert!(boot.fail_count <= 15 && running.build().is_complete());
    let committed = observed.current.as_ref().is_some_and(|current| {
        let build = current.build_id[usize::from(boot.slot.index())];
        current.active == boot.slot
            && current.is_bootable(boot.slot)
            && build != [0; 8]
            && build == running.build().system.build_id()
    });
    let elsewhere = observed
        .current
        .as_ref()
        .is_some_and(|current| current.active != boot.slot);
    assert_eq!(observed.seen.committed, committed);
    assert_eq!(observed.seen.undecided, !committed && !elsewhere);
}
