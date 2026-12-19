#![forbid(unsafe_code)]

#[path = "../../../../out/ubi-lab/transfer/device.rs"]
pub mod device;
#[path = "../../../../out/ubi-lab/transfer/volumes.rs"]
pub mod volumes;

pub use bootctl::file::FileStore;
pub use bootctl::store::RecordStore;
