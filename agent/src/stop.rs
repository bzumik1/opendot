use crate::voice::Voice;
use std::{io, mem, ptr, sync::Arc, thread};

const HARD_LIMIT_SECS: libc::c_uint = 4;

pub struct Signals(libc::sigset_t);

impl Signals {
    pub fn block() -> io::Result<Self> {
        let stop = set(&[libc::SIGTERM, libc::SIGINT]);
        let alarm = set(&[libc::SIGALRM]);
        unsafe {
            if libc::signal(libc::SIGALRM, libc::SIG_DFL) == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            check(libc::pthread_sigmask(
                libc::SIG_UNBLOCK,
                &raw const alarm,
                ptr::null_mut(),
            ))?;
            check(libc::pthread_sigmask(
                libc::SIG_BLOCK,
                &raw const stop,
                ptr::null_mut(),
            ))?;
        }
        Ok(Self(stop))
    }

    pub fn watch(
        self,
        voice: Option<Arc<Voice>>,
        silence: impl FnOnce() + Send + 'static,
    ) -> io::Result<()> {
        thread::Builder::new()
            .name("signals".into())
            .spawn(move || {
                let signal = self.wait();
                unsafe { libc::alarm(HARD_LIMIT_SECS) };
                silence();
                let clean = voice.is_none_or(|voice| {
                    voice.close();
                    eprintln!("stopping on {signal}");
                    voice.wait_closed()
                });
                eprintln!("stopped");
                unsafe { libc::_exit(i32::from(!clean)) }
            })?;
        Ok(())
    }

    fn wait(&self) -> &'static str {
        let mut signal = 0;
        while unsafe { libc::sigwait(&raw const self.0, &raw mut signal) } != 0 {}
        if signal == libc::SIGINT {
            "SIGINT"
        } else {
            "SIGTERM"
        }
    }
}

fn set(signals: &[libc::c_int]) -> libc::sigset_t {
    unsafe {
        let mut set = mem::zeroed();
        libc::sigemptyset(&raw mut set);
        for signal in signals {
            libc::sigaddset(&raw mut set, *signal);
        }
        set
    }
}

fn check(error: libc::c_int) -> io::Result<()> {
    if error == 0 {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(error))
}
