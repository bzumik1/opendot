mod mount;
mod prepare;
pub mod skip;
mod store;
mod sys;
pub mod wipe;

pub use mount::writable;
pub use prepare::prepare;
pub use store::{Saved, Store};

pub struct Entry {
    pub name: &'static str,
    pub mode: u32,
    pub limit: usize,
}

pub const ENTRIES: [Entry; 5] = [
    Entry {
        name: "name",
        mode: 0o644,
        limit: 64,
    },
    Entry {
        name: "satellite.args",
        mode: 0o600,
        limit: 4096,
    },
    Entry {
        name: "room-temp.conf",
        mode: 0o644,
        limit: 4096,
    },
    Entry {
        name: "ha-ca.pem",
        mode: 0o600,
        limit: 65536,
    },
    Entry {
        name: "api.key",
        mode: 0o600,
        limit: 256,
    },
];

pub const FLOOR: u64 = 16 << 20;
