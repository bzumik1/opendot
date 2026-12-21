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
                task.run(INTERVAL, |clocks| {
                    match Clock::maintain_first(
                        clocks.iter().map(Arc::as_ref),
                        *running.boot_id(),
                        || crate::read_uptime().map(Duration::from_secs),
                        &task.cancel,
                        |sample, now| approvals.poll(&dir, sample, now, &running),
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

    fn run(&self, interval: Duration, mut poll: impl FnMut(&[Arc<Clock>])) {
        let mut state = self.state.lock().unwrap();
        while !self.cancel.load(Ordering::SeqCst) {
            state.changed = false;
            let live: Vec<_> = state
                .clocks
                .iter()
                .rev()
                .filter_map(Weak::upgrade)
                .filter(|clock| !clock.is_closed())
                .collect();
            if live.is_empty() {
                state = self.wake.wait(state).unwrap();
                continue;
            }
            drop(state);
            poll(&live);
            drop(live);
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
    use crate::{
        api::{
            HELLO_REQUEST, HELLO_RESPONSE,
            tests::{KEY, NoiseClient, noise_config, start_counted, wait_for_free_slots},
        },
        session_time::{
            self,
            tests::{NOW, answer_then_close, response},
        },
    };
    use std::{
        io,
        sync::{
            atomic::{AtomicU32, AtomicUsize},
            mpsc,
        },
    };

    const BOOT: [u8; 16] = [7; 16];
    const UPTIME: Duration = Duration::from_secs(40);
    const SUBSCRIBE_STATES_REQUEST: u16 = 20;
    const SENSOR_STATE_RESPONSE: u32 = 25;

    struct Peer {
        clock: Arc<Clock>,
        requests: Arc<AtomicUsize>,
        epoch: Arc<AtomicU32>,
        gone: Arc<AtomicBool>,
    }

    impl Peer {
        fn connect(patience: Duration, epoch: u32) -> Self {
            let peer = Self {
                clock: Arc::new(Clock::pair(patience).unwrap().0),
                requests: Arc::default(),
                epoch: Arc::new(AtomicU32::new(epoch)),
                gone: Arc::default(),
            };
            let clock = Arc::clone(&peer.clock);
            let requests = Arc::clone(&peer.requests);
            let epoch = Arc::clone(&peer.epoch);
            let gone = Arc::clone(&peer.gone);
            thread::spawn(move || {
                while !gone.load(Ordering::SeqCst) {
                    if clock.take_request() {
                        requests.fetch_add(1, Ordering::SeqCst);
                        match epoch.load(Ordering::SeqCst) {
                            0 => {}
                            seconds => clock.receive(&response(seconds)),
                        }
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            });
            peer
        }

        fn requests(&self) -> usize {
            self.requests.load(Ordering::SeqCst)
        }
    }

    impl Drop for Peer {
        fn drop(&mut self) {
            self.gone.store(true, Ordering::SeqCst);
        }
    }

    #[derive(Default)]
    struct Env {
        no_uptime: bool,
        storage: Option<io::ErrorKind>,
        close_on_uptime: Option<Arc<Clock>>,
    }

    struct Lab {
        worker: Arc<Worker>,
        settled: Arc<AtomicUsize>,
        cycles: mpsc::Receiver<io::Result<u32>>,
        go: mpsc::Sender<()>,
        handle: thread::JoinHandle<()>,
    }

    impl Lab {
        fn start(worker: &Arc<Worker>, interval: Duration, env: Env) -> Self {
            let task = Arc::clone(worker);
            let settled = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&settled);
            let (reported, cycles) = mpsc::channel();
            let (go, gate) = mpsc::channel::<()>();
            let handle = thread::spawn(move || {
                task.run(interval, |clocks| {
                    let result = Clock::maintain_first(
                        clocks.iter().map(Arc::as_ref),
                        BOOT,
                        || {
                            if let Some(clock) = &env.close_on_uptime {
                                clock.close();
                            }
                            (!env.no_uptime).then_some(UPTIME)
                        },
                        &task.cancel,
                        |sample, _| {
                            counted.fetch_add(1, Ordering::SeqCst);
                            match env.storage {
                                Some(kind) => Err(kind.into()),
                                None => Ok(sample.epoch_seconds),
                            }
                        },
                    );
                    reported.send(result).unwrap();
                    let _ = gate.recv_timeout(Duration::from_secs(5));
                });
            });
            Self {
                worker: Arc::clone(worker),
                settled,
                cycles,
                go,
                handle,
            }
        }

        fn next_within(&self, limit: Duration) -> Result<u32, io::ErrorKind> {
            self.cycles
                .recv_timeout(limit)
                .unwrap()
                .map_err(|e| e.kind())
        }

        fn next(&self) -> Result<u32, io::ErrorKind> {
            self.next_within(Duration::from_secs(3))
        }

        fn step(&self) {
            self.go.send(()).unwrap();
        }

        fn settled(&self) -> usize {
            self.settled.load(Ordering::SeqCst)
        }

        fn finish(self) {
            self.worker.close();
            drop(self.go);
            assert!(
                self.worker
                    .wait_closed(Instant::now() + Duration::from_secs(3))
            );
            self.handle.join().unwrap();
        }
    }

    fn wait_until(mut ready: impl FnMut() -> bool) {
        let started = Instant::now();
        while !ready() {
            assert!(started.elapsed() < Duration::from_secs(2), "not ready");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn served_at(epoch: Result<u32, io::ErrorKind>, from: u64) {
        assert!((from..from + 3).contains(&u64::from(epoch.unwrap())));
    }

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
            task.run(Duration::from_millis(20), |clocks| {
                let newest = std::ptr::eq(Arc::as_ptr(&clocks[0]), Arc::as_ptr(&last));
                tx.send(newest).unwrap();
                if newest {
                    clocks[0].close();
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
            task.run(INTERVAL, |clocks| {
                turns += 1;
                if turns == 1 {
                    assert_eq!(clocks.len(), 1);
                    assert!(Arc::ptr_eq(&clocks[0], &first));
                    task.subscribe(&second);
                } else {
                    assert_eq!(clocks.len(), 2);
                    assert!(Arc::ptr_eq(&clocks[0], &second));
                    assert!(Arc::ptr_eq(&clocks[1], &first));
                    task.close();
                }
            });
            turns
        });
        assert!(worker.wait_closed(Instant::now() + Duration::from_secs(3)));
        assert_eq!(handle.join().unwrap(), 2);
    }

    #[test]
    fn weekly_cycle_falls_back_from_a_silent_newest_clock() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_millis(200), 0);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let lab = Lab::start(&worker, Duration::from_millis(20), Env::default());
        served_at(lab.next(), NOW);
        assert_eq!(lab.settled(), 1);
        assert_eq!((newest.requests(), older.requests()), (1, 1));
        lab.step();
        served_at(lab.next(), NOW);
        assert_eq!(lab.settled(), 2);
        assert_eq!((newest.requests(), older.requests()), (1, 2));
        lab.finish();
    }

    #[test]
    fn weekly_cycle_reaches_the_older_clock_once_the_newest_closes() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_secs(3), 0);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let lab = Lab::start(&worker, Duration::from_millis(20), Env::default());
        wait_until(|| newest.requests() == 1);
        let started = Instant::now();
        newest.clock.close();
        served_at(lab.next(), NOW);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(lab.settled(), 1);
        assert_eq!(older.requests(), 1);
        lab.finish();
    }

    #[test]
    fn weekly_cycle_falls_back_when_the_newest_closes_before_maintenance() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_secs(2), NOW as u32 + 100);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let env = Env {
            close_on_uptime: Some(Arc::clone(&newest.clock)),
            ..Env::default()
        };
        let lab = Lab::start(&worker, Duration::from_millis(20), env);
        served_at(lab.next(), NOW);
        assert_eq!(lab.settled(), 1);
        assert_eq!((newest.requests(), older.requests()), (1, 1));
        lab.finish();
    }

    #[test]
    fn weekly_cycle_does_not_fall_back_from_an_invalid_answer_published_with_the_close() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_secs(2), 0);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let lab = Lab::start(&worker, Duration::from_millis(20), Env::default());
        wait_until(|| newest.requests() == 1);
        answer_then_close(&newest.clock, &response(7));
        assert_eq!(lab.next(), Err(io::ErrorKind::InvalidData));
        assert_eq!(lab.settled(), 0);
        assert_eq!((newest.requests(), older.requests()), (1, 0));
        lab.finish();
    }

    #[test]
    fn weekly_cycle_falls_back_when_a_valid_answer_is_published_with_the_close() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_secs(2), 0);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let lab = Lab::start(&worker, Duration::from_millis(20), Env::default());
        wait_until(|| newest.requests() == 1);
        answer_then_close(&newest.clock, &response(NOW as u32 + 100));
        served_at(lab.next(), NOW);
        assert_eq!(lab.settled(), 1);
        assert_eq!((newest.requests(), older.requests()), (1, 1));
        lab.finish();
    }

    #[test]
    fn weekly_cycle_ignores_a_stale_invalid_answer_when_the_newest_closes_later() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_secs(2), 7);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let lab = Lab::start(&worker, Duration::from_millis(20), Env::default());
        assert_eq!(lab.next(), Err(io::ErrorKind::InvalidData));
        assert_eq!(lab.settled(), 0);
        newest.epoch.store(0, Ordering::SeqCst);
        lab.step();
        wait_until(|| newest.requests() == 2);
        newest.clock.close();
        served_at(lab.next(), NOW);
        assert_eq!(lab.settled(), 1);
        assert_eq!((newest.requests(), older.requests()), (2, 1));
        lab.finish();
    }

    #[test]
    fn weekly_cycle_does_not_fall_back_from_an_invalid_answer() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_secs(2), 7);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let lab = Lab::start(&worker, Duration::from_millis(20), Env::default());
        assert_eq!(lab.next(), Err(io::ErrorKind::InvalidData));
        lab.step();
        assert_eq!(lab.next(), Err(io::ErrorKind::InvalidData));
        assert_eq!(lab.settled(), 0);
        assert_eq!((newest.requests(), older.requests()), (2, 0));
        lab.finish();
    }

    #[test]
    fn weekly_cycle_does_not_fall_back_when_cancelled() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(3), NOW as u32);
        let newest = Peer::connect(Duration::from_secs(3), 0);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let lab = Lab::start(&worker, Duration::from_millis(20), Env::default());
        wait_until(|| newest.requests() == 1);
        let started = Instant::now();
        worker.close();
        assert_eq!(
            lab.next_within(Duration::from_secs(3)),
            Err(io::ErrorKind::Interrupted)
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(lab.settled(), 0);
        assert_eq!(older.requests(), 0);
        lab.finish();
    }

    #[test]
    fn weekly_cycle_does_not_fall_back_when_uptime_is_unusable() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_secs(2), NOW as u32 + 100);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let env = Env {
            no_uptime: true,
            ..Env::default()
        };
        let lab = Lab::start(&worker, Duration::from_millis(20), env);
        assert_eq!(lab.next(), Err(io::ErrorKind::InvalidData));
        assert_eq!(lab.settled(), 0);
        assert_eq!((newest.requests(), older.requests()), (1, 0));
        lab.finish();
    }

    #[test]
    fn weekly_cycle_does_not_retry_after_a_maintenance_failure() {
        for kind in [
            io::ErrorKind::NotConnected,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::Other,
        ] {
            let worker = Arc::new(Worker::default());
            let older = Peer::connect(Duration::from_secs(2), NOW as u32);
            let newest = Peer::connect(Duration::from_secs(2), NOW as u32 + 100);
            worker.subscribe(&older.clock);
            worker.subscribe(&newest.clock);
            let env = Env {
                storage: Some(kind),
                ..Env::default()
            };
            let lab = Lab::start(&worker, Duration::from_millis(20), env);
            assert_eq!(lab.next(), Err(kind));
            assert_eq!(lab.settled(), 1);
            lab.step();
            assert_eq!(lab.next(), Err(kind));
            assert_eq!(lab.settled(), 2);
            assert_eq!((newest.requests(), older.requests()), (2, 0));
            lab.finish();
        }
    }

    #[test]
    fn weekly_newest_clock_keeps_priority_after_a_late_answer_is_discarded() {
        let worker = Arc::new(Worker::default());
        let older = Peer::connect(Duration::from_secs(2), NOW as u32);
        let newest = Peer::connect(Duration::from_millis(150), 0);
        worker.subscribe(&older.clock);
        worker.subscribe(&newest.clock);
        let lab = Lab::start(&worker, Duration::from_millis(20), Env::default());
        served_at(lab.next(), NOW);
        assert_eq!((newest.requests(), older.requests()), (1, 1));
        newest.clock.receive(&response(NOW as u32 + 5));
        newest.epoch.store(NOW as u32 + 9, Ordering::SeqCst);
        lab.step();
        served_at(lab.next(), NOW + 9);
        assert_eq!((newest.requests(), older.requests()), (2, 1));
        lab.step();
        served_at(lab.next(), NOW + 9);
        assert_eq!((newest.requests(), older.requests()), (3, 1));
        assert_eq!(lab.settled(), 3);
        lab.finish();
    }

    #[test]
    fn weekly_encrypted_sessions_fall_back_from_a_silent_newest_subscription() {
        let worker = Arc::new(Worker::default());
        let mut config = noise_config();
        config.weekly = Some(Arc::clone(&worker));
        let (addr, slots) = start_counted(config);
        let subscribe = || {
            let mut client = NoiseClient::connect(addr);
            client.handshake(KEY).unwrap();
            client.send(HELLO_REQUEST as u16, &[]);
            client.expect(HELLO_RESPONSE);
            client.send(SUBSCRIBE_STATES_REQUEST, &[]);
            client.expect(SENSOR_STATE_RESPONSE);
            client
        };
        let mut older = subscribe();
        let mut newest = subscribe();
        let lab = Lab::start(&worker, INTERVAL, Env::default());
        newest.expect(session_time::REQUEST);
        let started = Instant::now();
        while older.is_quiet(Duration::from_millis(100)) {
            assert!(started.elapsed() < Duration::from_secs(15), "no request");
        }
        older.expect(session_time::REQUEST);
        assert!(started.elapsed() > Duration::from_secs(3));
        older.send(session_time::RESPONSE as u16, &response(NOW as u32));
        served_at(lab.next_within(Duration::from_secs(15)), NOW);
        assert_eq!(lab.settled(), 1);
        assert!(newest.is_quiet(Duration::from_millis(300)));
        assert!(older.is_quiet(Duration::from_millis(300)));
        lab.finish();
        drop((older, newest));
        wait_for_free_slots(&slots);
    }
}
