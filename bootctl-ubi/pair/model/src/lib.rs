#![forbid(unsafe_code)]

#[path = "../../../../out/ubi-lab/transfer/conditions.rs"]
pub mod conditions;
#[path = "../../../../out/ubi-lab/transfer/device.rs"]
pub mod device;
#[path = "../../../../out/ubi-lab/transfer/faults.rs"]
pub mod faults;
#[path = "../../../../out/ubi-lab/transfer/supervision.rs"]
pub mod supervision;
#[path = "../../../../out/ubi-lab/transfer/volumes.rs"]
pub mod volumes;

pub use bootctl::file::FileStore;
pub use bootctl::store::RecordStore;
