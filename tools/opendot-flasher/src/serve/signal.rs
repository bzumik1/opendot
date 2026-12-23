use std::sync::atomic::{AtomicU32, Ordering};

static COUNT: AtomicU32 = AtomicU32::new(0);

extern "C" fn handler(_: libc::c_int) {
    COUNT.fetch_add(1, Ordering::SeqCst);
}

pub fn install() {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as extern "C" fn(libc::c_int) as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = 0;
        libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut());
    }
}

pub fn count() -> u32 {
    COUNT.load(Ordering::SeqCst)
}

pub fn reset() {
    COUNT.store(0, Ordering::SeqCst);
}
