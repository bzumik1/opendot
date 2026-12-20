use std::time::{Duration, Instant};

use ed25519_dalek::Signer;
pub use ed25519_dalek::{Signature, SigningKey, VerifyingKey};

use crate::chosen::{BootInfo, BootReason};
use crate::identity::{BuildIdentity, RunningSystem, SystemId};
use crate::record::{self, RECORD_LEN, Record};
use crate::slot::Slot;
use crate::snapshot::Snapshot;
use crate::uboot::FAIL_COUNT_MAX;

pub type Nonce = [u8; 32];
pub type DeviceKey = [u8; 32];

pub const CONFIRMATION_TTL: Duration = Duration::from_secs(60);
pub const SIGNATURE_BYTES: usize = 64;
pub const STATEMENT_BYTES: usize = 192 + RECORD_LEN;
pub const SIGNED_STATEMENT_BYTES: usize = STATEMENT_BYTES + SIGNATURE_BYTES;

const STATEMENT_CONTEXT: &[u8] = b"opendot device statement 2\0";
const CONFIRMATION_CONTEXT: &[u8] = b"opendot trial confirmation 2\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmError {
    NoRandomness,
    NothingPending,
    Expired,
    BadSignature,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    OtherSlot,
    Committed,
    Undecided,
}

impl Standing {
    const ALL: [Standing; 3] = [
        Standing::OtherSlot,
        Standing::Committed,
        Standing::Undecided,
    ];

    fn of(raw: &[u8; RECORD_LEN], running: &RunningSystem) -> Standing {
        let Ok(current) = record::parse(raw) else {
            return Standing::Undecided;
        };
        let slot = running.boot().slot;
        if current.active != slot {
            return Standing::OtherSlot;
        }
        let build = current.build_id[usize::from(slot.index())];
        if build == [0; 8]
            || build != running.build().system.build_id()
            || !current.is_bootable(slot)
        {
            return Standing::Undecided;
        }
        Standing::Committed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Statement {
    pub device: DeviceKey,
    pub controller_nonce: Nonce,
    pub device_nonce: Nonce,
    pub standing: Standing,
    pub(crate) can_recreate: bool,
    raw: [u8; RECORD_LEN],
    pub running: RunningSystem,
}

pub(crate) fn fresh_nonce() -> Result<Nonce, ConfirmError> {
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|_| ConfirmError::NoRandomness)?;
    Ok(nonce)
}

fn in_context(context: &[u8], statement: &[u8; STATEMENT_BYTES]) -> Vec<u8> {
    [context, statement].concat()
}

fn verified(
    key: &VerifyingKey,
    context: &[u8],
    statement: &[u8; STATEMENT_BYTES],
    signature: &[u8],
) -> bool {
    Signature::from_slice(signature).is_ok_and(|s| {
        key.verify_strict(&in_context(context, statement), &s)
            .is_ok()
    })
}

fn agreed_header(snapshot: &Snapshot) -> [u8; RECORD_LEN] {
    if snapshot.consistent()
        && let Some(raw) = snapshot.newest_raw()
        && let Some((header, _)) = raw.split_first_chunk::<RECORD_LEN>()
    {
        return *header;
    }
    [0; RECORD_LEN]
}

fn recovery_boot(running: &RunningSystem) -> bool {
    let boot = running.boot();
    boot.slot == Slot::A
        && boot.reason == BootReason::NoRecord
        && !boot.trial
        && boot.record_seq == 0
}

impl Statement {
    pub fn current(&self) -> Option<Record> {
        record::parse(&self.raw).ok()
    }

    pub fn encode(&self) -> [u8; STATEMENT_BYTES] {
        let boot = self.running.boot();
        let build = self.running.build();
        let reason = BootReason::ALL
            .iter()
            .position(|r| *r == boot.reason)
            .map_or(u8::MAX, |i| i as u8);
        let fail_count = u8::try_from(boot.fail_count).unwrap_or(u8::MAX);
        let mut out = [0; STATEMENT_BYTES];
        let mut at = 0;
        for part in [
            &self.device[..],
            &self.controller_nonce,
            &self.device_nonce,
            self.running.boot_id(),
            &[boot.slot.index(), reason, fail_count, self.standing as u8],
            &boot.record_seq.to_le_bytes(),
            &build.system.bytes.to_le_bytes(),
            &build.fit_sha256,
            &build.system.sha256,
            &[u8::from(self.can_recreate), 0, 0, 0],
            &self.raw,
        ] {
            out[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        debug_assert_eq!(at, STATEMENT_BYTES);
        out
    }

    pub fn decode(raw: &[u8; STATEMENT_BYTES]) -> Option<Statement> {
        let mut rest = &raw[..];
        let mut take = |n: usize| {
            let (head, tail) = rest.split_at(n);
            rest = tail;
            head
        };
        let device = take(32).try_into().ok()?;
        let controller_nonce = take(32).try_into().ok()?;
        let device_nonce = take(32).try_into().ok()?;
        let boot_id = take(16).try_into().ok()?;
        let flags: [u8; 4] = take(4).try_into().ok()?;
        let record_seq = u32::from_le_bytes(take(4).try_into().ok()?);
        let bytes = u32::from_le_bytes(take(4).try_into().ok()?);
        let fit_sha256 = take(32).try_into().ok()?;
        let sha256 = take(32).try_into().ok()?;
        let can_recreate = take(4)[0] == 1;
        let header = take(RECORD_LEN).try_into().ok()?;
        let reason = *BootReason::ALL.get(usize::from(flags[1]))?;
        if flags[2] > FAIL_COUNT_MAX {
            return None;
        }
        let statement = Statement {
            device,
            controller_nonce,
            device_nonce,
            can_recreate,
            raw: header,
            standing: *Standing::ALL.get(usize::from(flags[3]))?,
            running: RunningSystem::claimed(
                BootInfo {
                    slot: Slot::ALL.into_iter().find(|s| s.index() == flags[0])?,
                    reason,
                    trial: reason.is_trial(),
                    fail_count: u32::from(flags[2]),
                    record_seq,
                },
                boot_id,
                BuildIdentity {
                    fit_sha256,
                    system: SystemId { bytes, sha256 },
                },
            ),
        };
        if header != [0; RECORD_LEN] && statement.current().is_none() {
            return None;
        }
        if can_recreate && (header != [0; RECORD_LEN] || !recovery_boot(&statement.running)) {
            return None;
        }
        (statement.encode() == *raw
            && statement.running.build().is_complete()
            && statement.standing == Standing::of(&header, &statement.running))
        .then_some(statement)
    }

    pub fn open(key: &VerifyingKey, signed: &[u8]) -> Option<Statement> {
        Self::open_in(key, signed, STATEMENT_CONTEXT)
    }

    pub(crate) fn issue(
        device: &SigningKey,
        running: &RunningSystem,
        record: &Snapshot,
        controller_nonce: Nonce,
        context: &[u8],
    ) -> Result<(Self, [u8; SIGNED_STATEMENT_BYTES]), ConfirmError> {
        let header = agreed_header(record);
        let statement = Statement {
            device: device.verifying_key().to_bytes(),
            controller_nonce,
            device_nonce: fresh_nonce()?,
            standing: Standing::of(&header, running),
            can_recreate: recovery_boot(running)
                && record.fully_readable()
                && record.chosen().is_none(),
            raw: header,
            running: *running,
        };
        let raw = statement.encode();
        let signature = device.sign(&in_context(context, &raw));
        let mut out = [0; SIGNED_STATEMENT_BYTES];
        out[..STATEMENT_BYTES].copy_from_slice(&raw);
        out[STATEMENT_BYTES..].copy_from_slice(&signature.to_bytes());
        Ok((statement, out))
    }

    pub(crate) fn open_in(key: &VerifyingKey, signed: &[u8], context: &[u8]) -> Option<Statement> {
        let signed: &[u8; SIGNED_STATEMENT_BYTES] = signed.try_into().ok()?;
        let (raw, signature) = signed.split_first_chunk::<STATEMENT_BYTES>()?;
        if !verified(key, context, raw, signature) {
            return None;
        }
        Statement::decode(raw).filter(|s| s.device == key.to_bytes())
    }

    pub fn confirm(&self, key: &SigningKey) -> [u8; SIGNATURE_BYTES] {
        key.sign(&in_context(CONFIRMATION_CONTEXT, &self.encode()))
            .to_bytes()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct RemoteConfirmation {
    seen: RunningSystem,
    pub(crate) can_recreate: bool,
    raw: [u8; RECORD_LEN],
    valid_until: Instant,
}

impl RemoteConfirmation {
    pub(crate) fn matches_record(&self, snapshot: &Snapshot) -> bool {
        self.raw != [0; RECORD_LEN] && self.raw == agreed_header(snapshot)
    }

    pub fn seen(&self) -> &RunningSystem {
        &self.seen
    }

    pub fn expired(&self, now: Instant) -> bool {
        now >= self.valid_until
    }
}

#[derive(Debug)]
struct Pending {
    statement: Statement,
    valid_until: Instant,
}

#[derive(Debug)]
pub struct Confirmer {
    device: SigningKey,
    controller: VerifyingKey,
    pending: Option<Pending>,
}

impl Confirmer {
    pub fn new(device: SigningKey, controller: VerifyingKey) -> Confirmer {
        Confirmer {
            device,
            controller,
            pending: None,
        }
    }

    pub fn statement(
        &mut self,
        running: &RunningSystem,
        record: &Snapshot,
        controller_nonce: Nonce,
        now: Instant,
    ) -> Result<[u8; SIGNED_STATEMENT_BYTES], ConfirmError> {
        self.pending = None;
        let (statement, out) = Statement::issue(
            &self.device,
            running,
            record,
            controller_nonce,
            STATEMENT_CONTEXT,
        )?;
        self.pending = Some(Pending {
            statement,
            valid_until: now + CONFIRMATION_TTL,
        });
        Ok(out)
    }

    pub fn accept(
        &mut self,
        confirmation: &[u8],
        now: Instant,
    ) -> Result<RemoteConfirmation, ConfirmError> {
        let pending = self.pending.as_ref().ok_or(ConfirmError::NothingPending)?;
        if now >= pending.valid_until {
            self.pending = None;
            return Err(ConfirmError::Expired);
        }
        if !verified(
            &self.controller,
            CONFIRMATION_CONTEXT,
            &pending.statement.encode(),
            confirmation,
        ) {
            return Err(ConfirmError::BadSignature);
        }
        let confirmed = RemoteConfirmation {
            seen: pending.statement.running,
            can_recreate: pending.statement.can_recreate,
            raw: pending.statement.raw,
            valid_until: pending.valid_until,
        };
        self.pending = None;
        Ok(confirmed)
    }
}
