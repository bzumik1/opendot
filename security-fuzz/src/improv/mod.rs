mount! {
    discovery: "../../../peripherals/src/improv/discovery.rs" + probe;
    lease: "../../../peripherals/src/improv/lease.rs" + probe;
    mgmt: "../../../peripherals/src/improv/mgmt.rs" + probe;
    packet: "../../../peripherals/src/improv/packet.rs" + probe;
    wifi: "../../../peripherals/src/improv/wifi.rs" + probe;
    wpa: "../../../peripherals/src/improv/wpa.rs" + probe;
}

mod machine;
mod stored;

use opendot_peripherals::improv::{Error, linux};
use packet::Settings;
use std::time::Duration;

pub use discovery::probe::requests;
pub use lease::probe::evidence;
pub use machine::{gestures, server};
pub use mgmt::probe::frames;
pub use packet::probe::settings;
pub use stored::store;
pub use wifi::probe::{listing, selection};

const CONNECTION: Duration = Duration::from_secs(45);
