use crate::voice::Voice;
use std::{
    io, mem, ptr,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const HARD_LIMIT_SECS: libc::c_uint = 4;
const SHUTDOWN: Duration = Duration::from_millis(3500);

pub trait Closing: Send + Sync {
    fn close(&self);
    fn wait_closed(&self, deadline: Instant) -> bool;
}

#[cfg(feature = "announce")]
impl Closing for crate::announce::Player {
    fn close(&self) {
        crate::announce::Player::close(self);
    }

    fn wait_closed(&self, deadline: Instant) -> bool {
        crate::announce::Player::wait_closed(self, deadline)
    }
}

pub(crate) struct Both(pub Arc<dyn Closing>, pub Arc<dyn Closing>);

impl Closing for Both {
    fn close(&self) {
        self.0.close();
        self.1.close();
    }

    fn wait_closed(&self, deadline: Instant) -> bool {
        let first = self.0.wait_closed(deadline);
        let second = self.1.wait_closed(deadline);
        first && second
    }
}

impl Closing for crate::timers::Timers {
    fn close(&self) {
        crate::timers::Timers::close(self);
    }

    fn wait_closed(&self, deadline: Instant) -> bool {
        crate::timers::Timers::wait_closed(self, deadline)
    }
}

fn settle(deadline: Instant, voice: Option<&Voice>, player: Option<&dyn Closing>) -> bool {
    if let Some(player) = player {
        player.close();
    }
    if let Some(voice) = voice {
        voice.close();
    }
    let player = player.is_none_or(|player| player.wait_closed(deadline));
    let voice = voice.is_none_or(Voice::wait_closed);
    player && voice && Instant::now() <= deadline
}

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
        player: Option<Arc<dyn Closing>>,
    ) -> io::Result<()> {
        thread::Builder::new()
            .name("signals".into())
            .spawn(move || {
                let signal = self.wait();
                unsafe { libc::alarm(HARD_LIMIT_SECS) };
                let deadline = Instant::now() + SHUTDOWN;
                eprintln!("stopping on {signal}");
                let clean = settle(deadline, voice.as_deref(), player.as_deref());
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        events: Mutex<Vec<&'static str>>,
        outcome: bool,
        waits: Option<Duration>,
    }

    impl Closing for Fake {
        fn close(&self) {
            self.events.lock().unwrap().push("close");
        }

        fn wait_closed(&self, deadline: Instant) -> bool {
            self.events.lock().unwrap().push("wait");
            if let Some(wait) = self.waits {
                thread::sleep(wait.min(deadline.saturating_duration_since(Instant::now())));
            }
            self.outcome
        }
    }

    fn fake(outcome: bool) -> Fake {
        Fake {
            outcome,
            ..Fake::default()
        }
    }

    #[test]
    fn both_closing_in_time_is_clean() {
        let player = fake(true);
        let voice = Voice::synthetic();
        let deadline = Instant::now() + SHUTDOWN;
        assert!(settle(deadline, Some(&voice), Some(&player)));
        assert!(voice.closing().is_some());
        assert_eq!(*player.events.lock().unwrap(), ["close", "wait"]);
    }

    #[test]
    fn without_voice_the_player_decides_the_exit_status() {
        let player = fake(true);
        let deadline = Instant::now() + SHUTDOWN;
        assert!(settle(deadline, None, Some(&player)));
        assert!(!settle(deadline, None, Some(&fake(false))));
        assert_eq!(*player.events.lock().unwrap(), ["close", "wait"]);
    }

    #[test]
    fn a_failing_player_fails_the_stop_and_the_voice_is_still_closed() {
        let player = fake(false);
        let voice = Voice::synthetic();
        let deadline = Instant::now() + SHUTDOWN;
        assert!(!settle(deadline, Some(&voice), Some(&player)));
        assert!(voice.closing().is_some());
    }

    #[test]
    fn a_stop_without_a_player_depends_on_the_voice_alone() {
        let voice = Voice::synthetic();
        let deadline = Instant::now() + SHUTDOWN;
        assert!(settle(deadline, Some(&voice), None));
        assert!(settle(deadline, None, None));
    }

    #[test]
    fn a_player_that_never_settles_is_given_up_at_the_deadline() {
        let player = Fake {
            waits: Some(Duration::from_secs(30)),
            ..fake(false)
        };
        let voice = Voice::synthetic();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(150);
        assert!(!settle(deadline, Some(&voice), Some(&player)));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn the_deadline_is_below_the_hard_limit() {
        assert!(SHUTDOWN < Duration::from_secs(u64::from(HARD_LIMIT_SECS)));
    }
}
