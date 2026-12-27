use std::sync::atomic::{AtomicU32, Ordering};

static COUNT: AtomicU32 = AtomicU32::new(0);

extern "C" fn handler(_: libc::c_int) {
    COUNT.fetch_add(1, Ordering::SeqCst);
}

extern "C" fn forced(_: libc::c_int) {
    COUNT.fetch_add(2, Ordering::SeqCst);
}

fn on(signal: libc::c_int, call: extern "C" fn(libc::c_int)) {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = call as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = 0;
        libc::sigaction(signal, &action, std::ptr::null_mut());
    }
}

pub fn install() {
    on(libc::SIGINT, handler);
    on(libc::SIGTERM, handler);
}

pub fn end_on_hangup() {
    on(libc::SIGHUP, forced);
}

pub fn count() -> u32 {
    COUNT.load(Ordering::SeqCst)
}

pub fn reset() {
    COUNT.store(0, Ordering::SeqCst);
}
