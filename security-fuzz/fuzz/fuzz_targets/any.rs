#![no_main]

use libfuzzer_sys::fuzz_target;
use security_fuzz::{TARGETS, Target};
use std::sync::LazyLock;

static CHOSEN: LazyLock<&'static Target> = LazyLock::new(|| {
    let name = std::env::var("SECURITY_FUZZ_TARGET").expect("SECURITY_FUZZ_TARGET names a target");
    TARGETS
        .iter()
        .find(|target| target.name == name)
        .expect("SECURITY_FUZZ_TARGET names a known target")
});

fuzz_target!(|data: &[u8]| CHOSEN.check(data));
