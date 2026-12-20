#[path = "remote.rs"]
pub(crate) mod remote;

use crate::{checkpoint, common, finish, prepare, selection};
use bootctl::supervisor::Moment;
use bootctl::{SupervisorCheck, SupervisorLink, SupervisorReport};
use common::board::{Board, Round, eventually};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use bootctl::txn::{CommitLink, HealthCheck};
use bootctl::{DeviceLink, RunningSystem};

#[test]
#[ignore = "requires an isolated ARM64 guest with a synthetic boot and agent"]
fn local_agent_health() {
    let cmdline = fs::read_to_string("/proc/cmdline").unwrap();
    let markers: Vec<_> = cmdline
        .split_whitespace()
        .filter(|s| s.starts_with("opendot.health"))
        .collect();
    assert_eq!(markers, ["opendot.health=1"]);
    let board = fs::read("/proc/device-tree/compatible").unwrap();
    assert!(board.split(|&b| b == 0).any(|s| s == b"linux,dummy-virt"));
    let net = fs::read_to_string("/proc/net/dev").unwrap();
    let devices: Vec<_> = net
        .lines()
        .skip(2)
        .map(|s| s.split_once(':').unwrap().0.trim())
        .collect();
    assert_eq!(devices, ["lo"]);

    let running = RunningSystem::read().unwrap();
    let mut link = DeviceLink::default();
    let start = Instant::now();
    let result = link.check_local(&running);
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(3));
    let expected = std::env::var("OPENDOT_EXPECT").unwrap();
    match expected.as_str() {
        "unconfirmed" | "trial" | "expired" | "lost" => {
            result.unwrap();
            return trial(running, link, &expected);
        }
        "ok" => result.unwrap(),
        "boot" => assert_eq!(result, Err(HealthCheck::BootCompleted)),
        "agent" => assert_eq!(result, Err(HealthCheck::Agent)),
        _ => panic!("unknown expected result"),
    }
    println!("LAB health {expected} elapsed_ms={}", elapsed.as_millis());
}

pub(crate) fn signal_guest(request: &str, reply: &str) {
    fs::write(format!("/run/{request}"), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !Path::new("/run").join(reply).exists() {
        assert!(
            Instant::now() < deadline,
            "guest did not acknowledge {request}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) struct Watched {
    pub(crate) device: DeviceLink,
    board: Board,
    pub(crate) checks: usize,
    pub(crate) settlements: usize,
    lose_message: bool,
}

impl Watched {
    pub(crate) fn start(running: &RunningSystem, device: DeviceLink) -> Self {
        Self::launch(running, device, true)
    }

    pub(crate) fn launch(running: &RunningSystem, mut device: DeviceLink, reachable: bool) -> Self {
        let first = device.now().unwrap().uptime.as_millis() as u64 / 10;
        let board = Board::boot(
            Path::new("/tmp/board"),
            running.boot(),
            running.boot_id(),
            Round::at(first),
            |dir| {
                fs::write(
                    dir.join("sys/firmware/devicetree/base/chosen/opendot,fit-sha256"),
                    running.build().fit_sha256,
                )
                .unwrap()
            },
            "",
            (
                Path::new("/supervisor"),
                bootctl::link::SUPERVISOR_SOCKET.into(),
            ),
        );
        if reachable {
            board.mark_reachable();
        }
        let mut watched = Self {
            device,
            board,
            checks: 0,
            settlements: 0,
            lose_message: false,
        };
        watched.round_now().unwrap();
        eventually("the watchdog reports the expected reachability", || {
            SupervisorReport::read().is_ok_and(|r| {
                r.confirmed().is_some() == (reachable && running.boot().trial)
                    && r.network()
                    && r.feed()
                    && r.boot_id() == running.boot_id()
            })
        });
        watched
    }

    pub(crate) fn round_now(&mut self) -> Result<(), SupervisorCheck> {
        let at = self.device.now()?.uptime.as_millis() as u64 / 10;
        self.board.round(Round::at(at));
        Ok(())
    }

    pub(crate) fn check_deadline(&mut self, committed: bool, local_checks: usize) {
        let from = self.board.uptime().as_secs() + 1;
        assert!(from < 895);
        for at in (from.div_ceil(5) * 5..=930).step_by(5) {
            self.board.round(Round::at(at * 100));
            if matches!(at, 895 | 900 | 930) {
                self.check_report(at, committed);
            }
        }
        let events = self.board.events();
        assert!(!events.iter().any(|e| e.starts_with("reboot ")));
        assert_eq!(self.settlements, usize::from(committed));
        assert_eq!(self.checks, local_checks);
    }
    fn check_report(&self, at: u64, committed: bool) {
        let read =
            || SupervisorReport::read_from(&self.board.report(), &self.board.path("proc/uptime"));
        eventually("watchdog report at the sampled time", || {
            read().is_ok_and(|r| r.checked() == Duration::from_secs(at))
        });
        let report = read().unwrap();
        let expired = !committed && at >= 900;
        assert_eq!(report.committed().is_some(), committed);
        assert_eq!(report.expired(), expired, "expiry at {at}s");
        assert_eq!(report.feed(), !expired);
        assert_eq!(report.keepalive_failures(), 0);
        let last = if expired { 895 } else { at };
        assert_eq!(report.fed(), Some(Duration::from_secs(last)));
        let events = self.board.events();
        let feed = events
            .iter()
            .rev()
            .find(|e| e.starts_with("keepalive "))
            .unwrap();
        assert_eq!(feed, &format!("keepalive {} 0", last * 100));
    }
}

impl SupervisorLink for Watched {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        self.device.now()
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        if request.starts_with("committed ") && self.lose_message {
            self.lose_message = false;
            return Err(SupervisorCheck::Unreachable);
        }
        self.device.ask(request)?;
        match request.split_once(' ').unwrap().0 {
            "check" => {
                self.checks += 1;
                if self.checks == 1 {
                    signal_guest("pause-agent", "paused");
                }
            }
            "committed" => self.settlements += 1,
            _ => panic!("unexpected supervisor request"),
        }
        self.round_now()
    }

    fn answer(&mut self, timeout: Duration) -> Result<String, SupervisorCheck> {
        self.device.answer(timeout)
    }
}

impl CommitLink for Watched {
    fn check_local(&mut self, running: &RunningSystem) -> Result<(), HealthCheck> {
        self.device.check_local(running)
    }
}

fn trial(running: RunningSystem, device: DeviceLink, scenario: &str) {
    use bootctl::txn::{Proof, Refusal, TxnError, commit_trial};
    use bootctl::{RepairReport, Snapshot};

    let slot = running.boot().slot;
    let initial = selection::initial(&running);
    let mut successor = bootctl::record::parse(&initial).unwrap();
    successor.seq = 3;
    successor.active = slot;
    let mut store = prepare(&initial);
    if scenario == "unconfirmed" {
        let mut link = Watched::launch(&running, device, false);
        remote::begin(&running);
        let proof = Proof {
            remote: remote::confirm(&running, &mut store),
            health: link.device.health(&running).unwrap(),
        };
        assert_eq!(
            commit_trial(&mut store, &running, &proof, &mut link, 0),
            Err(TxnError::Refused(Refusal::Supervisor(
                SupervisorCheck::NotConfirmed
            )))
        );
        assert_eq!((link.checks, link.settlements), (0, 0));
        assert_eq!(
            checkpoint(&mut store, 0),
            [initial.clone(), initial.clone()]
        );
        let from = link.board.uptime().as_secs() + 1;
        assert!(from <= 295);
        for at in (from.div_ceil(5) * 5..=305).step_by(5) {
            if at == 300 {
                link.board.mark_reachable();
            }
            link.board.round(Round::at(at * 100));
            if at >= 295 {
                let read = || {
                    SupervisorReport::read_from(
                        &link.board.report(),
                        &link.board.path("proc/uptime"),
                    )
                };
                eventually("the trial deadline is observed", || {
                    read().is_ok_and(|r| r.checked() == Duration::from_secs(at))
                });
                let report = read().unwrap();
                assert!(report.network() && report.alive());
                assert_eq!(report.confirmed(), None);
                assert_eq!(report.committed(), None);
                assert_eq!(report.expired(), at >= 300);
                assert_eq!(report.feed(), at < 300);
                assert_eq!(report.fed(), Some(Duration::from_secs(295)));
                assert_eq!(report.keepalive_failures(), 0);
            }
        }
        let events = link.board.events();
        assert_eq!(
            events
                .iter()
                .rev()
                .find(|e| e.starts_with("keepalive "))
                .map(String::as_str),
            Some("keepalive 29500 0")
        );
        assert!(!events.iter().any(|e| e.starts_with("reboot ")));
        let unchanged = checkpoint(&mut store, 0);
        selection::verify(&unchanged, &running, false);
        finish(store);
        println!(
            "\nLAB trial unconfirmed slot={slot} agent=ok signed=yes commit=refused last_feed=295 expired=300 late=refused writes=0 watchdog_slot={}",
            slot.other()
        );
        return;
    }
    let mut link = Watched::start(&running, device);
    remote::begin(&running);
    let previous = common::running_as(running.boot(), &common::boot_id(11), running.build());
    assert_ne!(previous.boot_id(), running.boot_id());
    let stale = Proof {
        remote: remote::confirm(&previous, &mut store),
        health: link.device.health(&running).unwrap(),
    };
    assert_eq!(
        commit_trial(&mut store, &running, &stale, &mut link, 0),
        Err(TxnError::Refused(Refusal::ConfirmationFromAnotherBoot))
    );
    assert_eq!(link.checks, 0);
    assert_eq!(
        checkpoint(&mut store, 0),
        [initial.clone(), initial.clone()]
    );
    println!("LAB controller previous_boot=refused writes=0");
    let mut other = bootctl::record::parse(&initial).unwrap();
    other.max_fail = 4;
    let raw = other.encode().unwrap();
    assert_ne!(raw, initial);
    let mut fixture = bootctl::mem::MemStore::with_copies(raw.clone(), raw);
    let changed = Proof {
        remote: remote::confirm(&running, &mut fixture),
        health: link.device.health(&running).unwrap(),
    };
    assert_eq!(
        commit_trial(&mut store, &running, &changed, &mut link, 0),
        Err(TxnError::Refused(Refusal::ConfirmationForAnotherRecord))
    );
    assert_eq!(link.checks, 0);
    assert_eq!(
        checkpoint(&mut store, 0),
        [initial.clone(), initial.clone()]
    );
    println!("LAB controller other_record=refused same_seq=yes writes=0");
    let attempt = |store: &mut dyn bootctl::store::RecordStore, link: &mut Watched| {
        let health = link.device.health(&running).unwrap();
        let proof = Proof {
            health,
            remote: remote::confirm(&running, store),
        };
        commit_trial(store, &running, &proof, link, 0)
    };
    assert_eq!(
        attempt(&mut store, &mut link),
        Err(TxnError::Refused(Refusal::Unhealthy(HealthCheck::Agent)))
    );
    let unchanged = checkpoint(&mut store, 0);
    assert_eq!(unchanged, [initial.clone(), initial]);
    if scenario == "expired" {
        link.check_deadline(false, 1);
        selection::verify(&unchanged, &running, false);
        finish(store);
        signal_guest("resume-agent", "resumed");
        println!(
            "LAB trial stalled_writes=0 last_feed=895 expired=yes watchdog_slot={}",
            slot.other()
        );
        return;
    }
    signal_guest("resume-agent", "resumed");
    link.lose_message = scenario == "lost";
    let done = attempt(&mut store, &mut link).unwrap();
    if scenario == "lost" {
        assert_eq!(done.settled, Err(SupervisorCheck::Unreachable));
        assert_eq!(link.settlements, 0);
        let saved = checkpoint(&mut store, 2);
        assert_eq!(
            bootctl::txn::repair_trial(&mut store, &running).unwrap(),
            RepairReport::Consistent { seq: 3 }
        );
        let recovered = bootctl::txn::settle_trial(&mut store, &running, &mut link).unwrap();
        recovered.settled.unwrap();
        assert_eq!(recovered.record, done.record);
        assert_eq!(checkpoint(&mut store, 2), saved);
    } else {
        done.settled.unwrap();
    }
    remote::check(&running, &mut store, bootctl::Reply::Committed);
    link.check_deadline(true, 2);
    assert_eq!(done.record, successor);
    assert_eq!(done.record.active, slot);
    assert_eq!(
        done.record.build_id[usize::from(slot.index())],
        running.build().system.build_id()
    );
    let copies = checkpoint(&mut store, 2);
    assert_eq!(copies, [(); 2].map(|_| done.record.encode().unwrap()));
    let snapshot = Snapshot::load(&mut store);
    assert!(snapshot.consistent());
    assert_eq!(snapshot.newest(), Some(&done.record));
    selection::verify(&copies, &running, true);
    finish(store);
    println!(
        "LAB trial stalled_writes=0 retry_writes=2 settled=yes last_feed=930 watchdog_slot={slot} scenario={scenario}"
    );
}
