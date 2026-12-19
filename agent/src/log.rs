use std::{
    fmt,
    io::{self, Write},
    time::Duration,
};

pub fn line(text: fmt::Arguments) {
    let mut fds = [libc::pollfd {
        fd: libc::STDERR_FILENO,
        events: libc::POLLOUT,
        revents: 0,
    }];
    let ready = crate::api::poll_all(&mut fds, Duration::ZERO);
    if ready.is_ok() && fds[0].revents == libc::POLLOUT {
        let _ = io::stderr().write_all(format!("{text}\n").as_bytes());
    }
}

macro_rules! eprintln {
    ($($part:tt)*) => {
        $crate::log::line(format_args!($($part)*))
    };
}
