#![forbid(unsafe_code)]

pub mod approved;
pub mod chosen;
pub mod confirm;
pub mod control;
pub mod crc;
#[cfg(target_os = "linux")]
pub mod device;
pub mod file;
pub mod identity;
pub mod install;
#[cfg(target_os = "linux")]
pub mod link;
pub mod mem;
pub mod record;
pub mod remote;
pub mod seq;
pub mod slot;
pub mod slot_check;
pub mod snapshot;
pub mod store;
pub mod supervisor;
pub mod txn;
pub mod uboot;

pub use chosen::{BootInfo, BootReason, ChosenError};
pub use confirm::{ConfirmError, Confirmer, RemoteConfirmation};
pub use control::{ControlError, Controller, Ledger, Order, Reply};
#[cfg(target_os = "linux")]
pub use device::DeviceLink;
pub use identity::{BuildIdentity, IdentityError, RunningSystem, SystemId};
#[cfg(target_os = "linux")]
pub use link::SupervisorSocket;
pub use record::{ParseError, Record, RecordError};
pub use slot::Slot;
pub use snapshot::{Copy, Snapshot};
pub use store::{IoError, RecordStore};
pub use supervisor::{
    Keepalive, Moment, SupervisorCheck, SupervisorError, SupervisorLink, SupervisorReport,
};
pub use txn::{
    BootView, CommitReport, ImageEvidence, InactiveSlotLease, LocalHealth, OperatorApproval, Proof,
    Refusal, RepairReport, TrialRequest, TxnError,
};
