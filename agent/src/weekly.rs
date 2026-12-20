use crate::{session_time::Clock, stop::Closing};
use bootctl::{RunningSystem, confirm::VerifyingKey, identity::unhex};
use bootctl_ubi::{UbiStore, maintenance::Approvals};
use std::{
    fs,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(900);

#[derive(Default)]
struct State {
    clocks: Vec<Weak<Clock>>,
    changed: bool,
    done: bool,
}

#[derive(Default)]
pub struct Worker {
    state: Mutex<State>,
    wake: Condvar,
    cancel: AtomicBool,
}

fn schedule(root: &Path) -> Result<fs::File, String> {
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root.join("service"))
        .map_err(|e| e.to_string())?;
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", dir.as_raw_fd()))
        .map_err(|e| e.to_string())?;
    let id = info
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))
        .ok_or("missing schedule mount ID")?
        .trim();
    let mounts = fs::read_to_string("/proc/self/mountinfo").map_err(|e| e.to_string())?;
    let mounted = mounts.lines().any(|line| {
        let Some((head, tail)) = line.split_once(" - ") else {
            return false;
        };
        let mut fields = head.split_whitespace();
        fields.next() == Some(id)
            && fields.nth(2) == Some("/")
            && fields
                .nth(1)
                .is_some_and(|options| options.split(',').any(|o| o == "rw"))
            && tail.starts_with("ubifs ubi0:lab_weekly ")
    });
    if !mounted || dir.metadata().map_err(|e| e.to_string())?.ino() != 1 {
        return Err("weekly schedule requires the writable lab_weekly UBIFS mount".into());
    }
    Ok(dir)
}

impl Worker {
    pub fn start(root: &Path) -> Result<Arc<Self>, String> {
        drop(UbiStore::open().map_err(|e| e.to_string())?);
        let running = RunningSystem::read_from(
            &root.join("chosen"),
            &root.join("uuid"),
            &root.join("stage1"),
        )
        .map_err(|e| e.to_string())?;
        let key = fs::read_to_string(root.join("approver")).map_err(|e| e.to_string())?;
        let approver = unhex(key.trim())
            .and_then(|bytes| VerifyingKey::from_bytes(&bytes).ok())
            .ok_or("invalid weekly approver")?;
        let list = root.join("approved");
        let schedule = schedule(root)?;
        let worker = Arc::new(Self::default());
        let task = Arc::clone(&worker);
        thread::Builder::new()
            .name("weekly".into())
            .spawn(move || {
                let dir =
                    std::path::PathBuf::from(format!("/proc/self/fd/{}/.", schedule.as_raw_fd()));
                let approvals = Approvals {
                    approver: &approver,
                    list: &list,
                };
                task.run(INTERVAL, |clock| {
                    match clock.maintain(
                        &running,
                        approvals,
                        &dir,
                        || crate::read_uptime().map(Duration::from_secs),
                        &task.cancel,
                    ) {
                        Ok(true) => eprintln!("weekly: verified both boot volumes"),
                        Ok(false) => eprintln!("weekly: not due"),
                        Err(e) => eprintln!("weekly: {e}"),
                    }
                });
            })
            .map_err(|e| e.to_string())?;
        Ok(worker)
    }

    pub fn subscribe(&self, clock: &Arc<Clock>) {
        let mut state = self.state.lock().unwrap();
        if !self.cancel.load(Ordering::SeqCst) {
            state
                .clocks
                .retain(|entry| entry.upgrade().is_some_and(|c| !c.is_closed()));
            state.clocks.push(Arc::downgrade(clock));
            state.changed = true;
            self.wake.notify_one();
        }
    }

    fn run(&self, interval: Duration, mut poll: impl FnMut(&Clock)) {
        let mut state = self.state.lock().unwrap();
        while !self.cancel.load(Ordering::SeqCst) {
            state.changed = false;
            let selected = state
                .clocks
                .iter()
                .rev()
                .filter_map(Weak::upgrade)
                .find(|c| !c.is_closed());
            let Some(clock) = selected else {
                state = self.wake.wait(state).unwrap();
                continue;
            };
            drop(state);
            poll(&clock);
            drop(clock);
            state = self
                .wake
                .wait_timeout_while(self.state.lock().unwrap(), interval, |s| {
                    !s.changed && !self.cancel.load(Ordering::SeqCst)
                })
                .unwrap()
                .0;
        }
        state.done = true;
        self.wake.notify_all();
    }
}

impl Closing for Worker {
    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        self.cancel.store(true, Ordering::SeqCst);
        state.clocks.clear();
        self.wake.notify_all();
    }

    fn wait_closed(&self, deadline: Instant) -> bool {
        self.wake
            .wait_timeout_while(
                self.state.lock().unwrap(),
                deadline.saturating_duration_since(Instant::now()),
                |s| !s.done,
            )
            .unwrap()
            .0
            .done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn weekly_timer_returns_to_a_live_subscription_and_stops() {
        let worker = Arc::new(Worker::default());
        let first = Arc::new(Clock::pair(INTERVAL).unwrap().0);
        let last = Arc::new(Clock::pair(INTERVAL).unwrap().0);
        worker.subscribe(&first);
        worker.subscribe(&last);
        let task = Arc::clone(&worker);
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            task.run(Duration::from_millis(20), |clock| {
                tx.send(std::ptr::eq(clock, Arc::as_ptr(&last))).unwrap();
                if std::ptr::eq(clock, Arc::as_ptr(&last)) {
                    clock.close();
                }
            });
        });
        let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(next());
        assert!(!next());
        assert!(!next());
        worker.close();
        assert!(worker.wait_closed(Instant::now() + Duration::from_secs(3)));
        handle.join().unwrap();
    }

    #[test]
    fn weekly_subscription_during_a_poll_wakes_the_next_poll() {
        let worker = Arc::new(Worker::default());
        let first = Arc::new(Clock::pair(INTERVAL).unwrap().0);
        let second = Arc::new(Clock::pair(INTERVAL).unwrap().0);
        worker.subscribe(&first);
        let task = Arc::clone(&worker);
        let handle = thread::spawn(move || {
            let mut turns = 0;
            task.run(INTERVAL, |clock| {
                turns += 1;
                if turns == 1 {
                    assert!(std::ptr::eq(clock, Arc::as_ptr(&first)));
                    task.subscribe(&second);
                } else {
                    assert!(std::ptr::eq(clock, Arc::as_ptr(&second)));
                    task.close();
                }
            });
            turns
        });
        assert!(worker.wait_closed(Instant::now() + Duration::from_secs(3)));
        assert_eq!(handle.join().unwrap(), 2);
    }
}
