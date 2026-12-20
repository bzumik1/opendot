#![forbid(unsafe_code)]

#[path = "../../../../out/ubi-lab/transfer/approved.rs"]
pub mod approved;
#[path = "../../../../out/ubi-lab/transfer/files.rs"]
pub mod files;
#[path = "../../../../out/ubi-lab/transfer/measure.rs"]
pub mod measure;
pub use controller::{api, install_stream, journal, link, registry, service};
