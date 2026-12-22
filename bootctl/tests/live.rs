#![cfg(target_os = "linux")]

mod common;

use std::cell::{Cell, RefCell};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::Path;
use std::time::{Duration, Instant};

use bootctl::SupervisorSocket;
use bootctl::chosen::{BootInfo, BootReason};
use bootctl::identity::RunningSystem;
use bootctl::mem::MemStore;
use bootctl::record::LEB_SIZE;
use bootctl::slot::Slot;
use bootctl::store::{IoError, RecordStore};
use bootctl::supervisor::{
    LIVE_TIMEOUT, Moment, SupervisorCheck, SupervisorError, SupervisorLink, SupervisorReport,
};
use bootctl::txn::{
    self, CommitLink, CommitReport, HealthCheck, LocalHealth, OperatorApproval, Proof, Refusal,
    TxnError,
};
use common::board::{Board, Round, eventually};
use common::{boot_id, build, identity, info, record, remote_at, running_as};

const SEQ: u32 = 6;
const SHORT: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Commit,
    Adopt,
    Recreate,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Commit, Kind::Adopt, Kind::Recreate];

    fn boot(self) -> BootInfo {
        match self {
            Kind::Commit => info(Slot::B, BootReason::Trial, SEQ),
            Kind::Adopt => info(Slot::B, BootReason::Fallback, SEQ),
            Kind::Recreate => info(Slot::A, BootReason::NoRecord, 0),
        }
    }

    fn store(self) -> MemStore {
        if self == Kind::Recreate {
            return MemStore::erased();
        }
        let rec = record(SEQ, Slot::A, [build(1), build(2)]).encode().unwrap();
        assert_eq!(rec.len(), LEB_SIZE);
        MemStore::with_copies(rec.clone(), rec)
    }
}

struct Scene {
    kind: Kind,
    board: RefCell<Board>,
    running: RunningSystem,
    started: Instant,
    suspended: Cell<Duration>,
    local: Cell<Result<(), HealthCheck>>,
    probe_ends: Cell<Option<u64>>,
    probe_suspends: Cell<Duration>,
    log: RefCell<Vec<&'static str>>,
}

fn failing(at: u64) -> Round {
    Round {
        keepalive_errno: 5,
        ..Round::at(at)
    }
}

fn file_report(board: &Board) -> Result<SupervisorReport, SupervisorError> {
    SupervisorReport::read_from(&board.report(), &board.path("proc/uptime"))
}

fn wait_for_report(board: &Board, at: u64) {
    eventually("a report of this round", || {
        file_report(board).is_ok_and(|r| r.checked() == Duration::from_millis(at * 10))
    });
}

impl Scene {
    fn healthy(kind: Kind, name: &str) -> Scene {
        let dir =
            Path::new("/dev/shm").join(format!("od-live-{}-{name}-{kind:?}", std::process::id()));
        let boot = kind.boot();
        let mut board = Board::start(&dir, &boot, &boot_id(1), Round::at(9500));
        board.mark_reachable();
        board.round(Round::at(10_000));
        wait_for_report(&board, 10_000);
        Scene {
            kind,
            board: RefCell::new(board),
            running: running_as(&boot, &boot_id(1), &identity(build(2))),
            started: Instant::now(),
            suspended: Cell::new(Duration::ZERO),
            local: Cell::new(Ok(())),
            probe_ends: Cell::new(None),
            probe_suspends: Cell::new(Duration::ZERO),
            log: RefCell::new(Vec::new()),
        }
    }

    fn round(&self, round: Round) {
        self.board.borrow_mut().round(round);
    }

    fn now(&self) -> Moment {
        let uptime = self.board.borrow().uptime();
        Moment {
            monotonic: self.started + uptime - self.suspended.get(),
            uptime,
        }
    }

    fn proof(&self) -> Proof {
        let now = self.now().monotonic;
        let read = |name: &str| std::fs::read_to_string(self.board.borrow().path(name)).unwrap();
        Proof {
            health: LocalHealth {
                supervisor: SupervisorReport::from_parts(
                    &read("proc/1/root/run/opendot/supervisor"),
                    &read("proc/uptime"),
                    now,
                )
                .unwrap(),
                boot_completed: true,
                agent: true,
            },
            remote: remote_at(&self.running, now),
        }
    }

    fn run(
        &self,
        proof: &Proof,
        while_reading: impl FnMut(usize),
        while_waiting: impl FnMut(),
    ) -> Result<CommitReport, TxnError> {
        let mut store = SlowStore {
            inner: self.kind.store(),
            reads: 0,
            while_reading,
            scene: self,
        };
        let mut link = SceneLink {
            scene: self,
            socket: SupervisorSocket::named(&self.board.borrow().socket()),
            while_waiting,
        };
        self.log.borrow_mut().clear();
        let before = store.inner.lebs.clone();
        let result = transact(self.kind, &mut store, &self.running, proof, &mut link);
        if result.is_err() {
            assert_eq!(store.inner.lebs, before, "a refusal must not write");
            assert!(!self.log.borrow().contains(&"change"));
        } else {
            assert_ne!(store.inner.lebs, before);
            assert_eq!(store.inner.lebs[0], store.inner.lebs[1]);
        }
        result
    }
}

fn transact(
    kind: Kind,
    store: &mut dyn RecordStore,
    running: &RunningSystem,
    proof: &Proof,
    link: &mut dyn CommitLink,
) -> Result<CommitReport, TxnError> {
    match kind {
        Kind::Commit => txn::commit_trial(store, running, proof, link, 0),
        Kind::Adopt => {
            let approval = OperatorApproval {
                boot_id: *running.boot_id(),
            };
            txn::adopt_running(store, running, &approval, proof, link, 0)
        }
        Kind::Recreate => txn::recreate(store, running, proof, link, 0),
    }
}

struct SlowStore<'a, F> {
    inner: MemStore,
    reads: usize,
    while_reading: F,
    scene: &'a Scene,
}

impl<F: FnMut(usize)> RecordStore for SlowStore<'_, F> {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        self.scene.log.borrow_mut().push("read");
        (self.while_reading)(self.reads);
        self.reads += 1;
        self.inner.read(lnum)
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        self.scene.log.borrow_mut().push("change");
        self.inner.change(lnum, data)
    }
}

struct SceneLink<'a, F> {
    scene: &'a Scene,
    socket: SupervisorSocket,
    while_waiting: F,
}

impl<F: FnMut()> SupervisorLink for SceneLink<'_, F> {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        Ok(self.scene.now())
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        self.scene.log.borrow_mut().push("ask");
        self.socket.ask(request)
    }

    fn answer(&mut self, timeout: Duration) -> Result<String, SupervisorCheck> {
        assert_eq!(timeout, LIVE_TIMEOUT);
        (self.while_waiting)();
        self.socket.answer(SHORT)
    }
}

impl<F: FnMut()> CommitLink for SceneLink<'_, F> {
    fn check_local(&mut self, running: &RunningSystem) -> Result<(), HealthCheck> {
        let scene = self.scene;
        assert_eq!(running, &scene.running);
        scene.log.borrow_mut().push("local");
        if let Some(end) = scene.probe_ends.get() {
            scene.board.borrow().set_uptime(end);
        }
        scene
            .suspended
            .set(scene.suspended.get() + scene.probe_suspends.get());
        scene.local.get()
    }
}

fn refused(result: Result<CommitReport, TxnError>) -> Refusal {
    match result {
        Err(TxnError::Refused(r)) => r,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn supervisor_check(result: Result<CommitReport, TxnError>) -> SupervisorCheck {
    match refused(result) {
        Refusal::Supervisor(c) => c,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_confirmation_comes_after_the_last_read_and_before_the_first_change() {
    for kind in Kind::ALL {
        let scene = Scene::healthy(kind, "order");
        let proof = scene.proof();
        let fed = scene.board.borrow().keepalives();
        scene
            .run(&proof, |_| {}, || scene.round(Round::at(10_500)))
            .unwrap();
        let asks = if kind == Kind::Commit { 2 } else { 1 };
        let log = scene.log.borrow().clone();
        let first = log.iter().position(|e| *e == "change").unwrap();
        assert_eq!(
            log[first - 4..=first],
            ["read", "read", "ask", "local", "change"]
        );
        assert_eq!(log.iter().filter(|e| **e == "ask").count(), asks);
        if kind == Kind::Commit {
            assert_eq!(log[log.len() - 3..], ["read", "read", "ask"]);
        }
        assert_eq!(scene.board.borrow().keepalives(), fed + asks, "{kind:?}");
    }
}

#[test]
fn a_healthy_report_does_not_outlive_its_writer_and_a_failed_keepalive() {
    for (name, next, want) in [
        (
            "still-failing",
            failing(11_000),
            SupervisorCheck::KeepaliveFailed,
        ),
        (
            "recovered",
            Round::at(11_000),
            SupervisorCheck::KeepaliveFailedEarlier,
        ),
    ] {
        let scene = Scene::healthy(Kind::Commit, name);
        scene.board.borrow().signal_reporter("KILL");
        eventually("the end of the reporter", || {
            scene.round(failing(10_500));
            scene
                .board
                .borrow()
                .log()
                .contains("the supervisor report ended")
        });
        scene.board.borrow().set_uptime(11_000);
        let old = file_report(&scene.board.borrow()).unwrap();
        assert_eq!(old.checked(), Duration::from_secs(100));
        assert_eq!(old.keepalive_failures(), 0);
        let proof = scene.proof();
        assert_eq!(
            supervisor_check(scene.run(&proof, |_| {}, || scene.round(next))),
            want
        );
    }
}

#[test]
fn without_a_writer_only_a_live_confirmation_commits_and_only_while_the_last_report_is_fresh() {
    let scene = Scene::healthy(Kind::Commit, "writer");
    scene.board.borrow().signal_reporter("KILL");
    scene.board.borrow().set_uptime(10_400);
    let proof = scene.proof();
    assert_eq!(
        supervisor_check(scene.run(&proof, |_| {}, || {})),
        SupervisorCheck::NoReply
    );
    scene.round(Round::at(10_500));
    scene
        .run(&proof, |_| {}, || scene.round(Round::at(11_000)))
        .unwrap();
    scene.round(Round::at(11_501));
    assert_eq!(
        supervisor_check(scene.run(&proof, |_| {}, || {})),
        SupervisorCheck::Stale
    );
}

#[test]
fn what_happens_during_a_slow_read_decides() {
    type Change = fn(u64) -> Round;
    let no_link: Change = |at| Round {
        link: 0,
        ..Round::at(at)
    };
    let no_network: Change = |at| Round {
        address: false,
        ..Round::at(at)
    };
    for kind in Kind::ALL {
        for (name, round, want) in [
            (
                "keepalive",
                failing as Change,
                SupervisorCheck::KeepaliveFailed,
            ),
            ("link", no_link, SupervisorCheck::NotAlive),
            ("network", no_network, SupervisorCheck::NoNetwork),
        ] {
            let scene = Scene::healthy(kind, name);
            let proof = scene.proof();
            let result = scene.run(
                &proof,
                |n| {
                    for step in 1..=2 {
                        scene.round(round(10_000 + (n as u64 * 2 + step) * 500));
                    }
                },
                || scene.round(round(12_500)),
            );
            assert_eq!(supervisor_check(result), want, "{kind:?} {name}");
        }
    }
}

#[test]
fn reads_slower_than_15_s_need_a_live_answer_and_slower_than_60_s_a_new_signature() {
    for kind in Kind::ALL {
        let slow = |name: &str, seconds: u64| {
            let scene = Scene::healthy(kind, name);
            let proof = scene.proof();
            scene.run(
                &proof,
                |n| {
                    if n == 1 {
                        for step in 1..=seconds / 5 {
                            scene.round(Round::at(10_000 + step * 500));
                        }
                    }
                },
                || scene.round(Round::at(10_000 + seconds * 100 + 400)),
            )
        };
        slow("20s", 20).unwrap();
        slow("55s", 55).unwrap();
        assert_eq!(refused(slow("60s", 60)), Refusal::ConfirmationExpired);
        assert_eq!(refused(slow("300s", 300)), Refusal::ConfirmationExpired);
    }
}

#[test]
fn time_in_which_only_one_clock_runs_still_counts() {
    for kind in Kind::ALL {
        let scene = Scene::healthy(kind, "suspend-read");
        let proof = scene.proof();
        let result = scene.run(
            &proof,
            |n| {
                if n == 1 {
                    scene.round(Round::at(16_100));
                    scene.suspended.set(Duration::from_secs(61));
                }
            },
            || scene.round(Round::at(16_500)),
        );
        assert_eq!(refused(result), Refusal::ConfirmationExpired, "{kind:?}");

        let scene = Scene::healthy(kind, "suspend-wait");
        let proof = scene.proof();
        let result = scene.run(
            &proof,
            |_| {},
            || {
                scene.round(Round::at(10_500));
                scene.board.borrow().set_uptime(10_801);
                scene.suspended.set(Duration::from_secs(8));
            },
        );
        assert_eq!(supervisor_check(result), SupervisorCheck::LateReply);

        let scene = Scene::healthy(kind, "backwards");
        let proof = scene.proof();
        let result = scene.run(
            &proof,
            |_| {},
            || {
                scene.round(Round::at(10_500));
                scene.suspended.set(Duration::from_secs(6));
            },
        );
        assert_eq!(supervisor_check(result), SupervisorCheck::ClockWentBack);
    }
}

#[test]
fn the_caller_cannot_pass_a_moment_before_its_own_report() {
    for kind in Kind::ALL {
        let scene = Scene::healthy(kind, "early");
        let proof = scene.proof();
        scene.suspended.set(Duration::from_millis(1));
        assert_eq!(
            supervisor_check(scene.run(&proof, |_| {}, || {})),
            SupervisorCheck::ClockWentBack
        );
    }
}

#[test]
fn local_health_lost_during_the_supervisor_wait_refuses_until_it_returns() {
    for kind in Kind::ALL {
        for check in [
            HealthCheck::BootCompleted,
            HealthCheck::Agent,
            HealthCheck::Sound,
            HealthCheck::Unavailable,
        ] {
            let scene = Scene::healthy(kind, &format!("local-{check:?}"));
            let proof = scene.proof();
            assert!(proof.health.boot_completed && proof.health.agent);
            let result = scene.run(
                &proof,
                |_| {},
                || {
                    scene.round(Round::at(10_500));
                    scene.local.set(Err(check));
                },
            );
            assert_eq!(refused(result), Refusal::Unhealthy(check), "{kind:?}");
            assert!(scene.log.borrow().ends_with(&["ask", "local"]));

            scene.local.set(Ok(()));
            scene
                .run(&proof, |_| {}, || scene.round(Round::at(11_000)))
                .unwrap();
        }
    }
}

#[test]
fn a_slow_local_probe_cannot_commit_a_trial_after_840_s() {
    for (end, in_time) in [(84_000, true), (84_100, false)] {
        let scene = Scene::healthy(Kind::Commit, &format!("probe-trial-{end}"));
        scene.round(Round::at(83_500));
        wait_for_report(&scene.board.borrow(), 83_500);
        let proof = scene.proof();
        scene.probe_ends.set(Some(end));
        let result = scene.run(&proof, |_| {}, || scene.round(Round::at(84_000)));
        if in_time {
            result.unwrap();
        } else {
            assert_eq!(supervisor_check(result), SupervisorCheck::TooLittleTime);
        }
    }
}

#[test]
fn the_local_probe_counts_towards_live_consent_and_report_age() {
    for kind in Kind::ALL {
        for (name, end, suspends, refusal) in [
            ("8s", 10_800, 0, None),
            ("late", 10_801, 0, Some(SupervisorCheck::LateReply)),
            (
                "late-suspended",
                10_801,
                3,
                Some(SupervisorCheck::LateReply),
            ),
            ("15s", 12_000, 0, Some(SupervisorCheck::LateReply)),
            ("16s", 12_100, 0, Some(SupervisorCheck::Stale)),
            ("16s-suspended", 12_100, 16, Some(SupervisorCheck::Stale)),
        ] {
            let scene = Scene::healthy(kind, &format!("probe-stale-{name}"));
            let proof = scene.proof();
            scene.probe_ends.set(Some(end));
            scene.probe_suspends.set(Duration::from_secs(suspends));
            let result = scene.run(&proof, |_| {}, || scene.round(Round::at(10_500)));
            if let Some(reason) = refusal {
                assert_eq!(supervisor_check(result), reason, "{kind:?} {name}");
            } else {
                result.unwrap();
            }
        }
    }
}

#[test]
fn a_signature_that_expires_during_the_local_probe_is_refused() {
    for kind in Kind::ALL {
        for (end, in_time) in [(15_999, true), (16_000, false)] {
            let scene = Scene::healthy(kind, &format!("probe-signature-{end}"));
            let proof = scene.proof();
            scene.probe_ends.set(Some(end));
            let result = scene.run(
                &proof,
                |n| {
                    if n == 1 {
                        for step in 1..=11 {
                            scene.round(Round::at(10_000 + step * 500));
                        }
                    }
                },
                || scene.round(Round::at(15_900)),
            );
            if in_time {
                result.unwrap();
            } else {
                assert_eq!(refused(result), Refusal::ConfirmationExpired, "{kind:?}");
            }
        }
    }
}

#[test]
fn a_clock_that_goes_back_during_the_local_probe_is_refused() {
    for kind in Kind::ALL {
        let scene = Scene::healthy(kind, "probe-backwards");
        let proof = scene.proof();
        scene.probe_suspends.set(Duration::from_secs(1));
        assert_eq!(
            supervisor_check(scene.run(&proof, |_| {}, || scene.round(Round::at(10_500)))),
            SupervisorCheck::ClockWentBack,
            "{kind:?}"
        );
    }
}

#[test]
fn eight_seconds_are_in_time_and_more_are_not() {
    for (end, in_time) in [(10_800, true), (10_801, false)] {
        let scene = Scene::healthy(Kind::Commit, &format!("wait-{end}"));
        let proof = scene.proof();
        let result = scene.run(
            &proof,
            |_| {},
            || {
                scene.round(Round::at(10_500));
                scene.board.borrow().set_uptime(end);
            },
        );
        if in_time {
            result.unwrap();
        } else {
            assert_eq!(supervisor_check(result), SupervisorCheck::LateReply);
        }
    }
}

#[test]
fn a_dead_supervisor_confirms_nothing_even_while_its_writer_lives() {
    for kind in Kind::ALL {
        let scene = Scene::healthy(kind, "dead-before");
        let proof = scene.proof();
        scene.board.borrow().signal_reporter("STOP");
        scene.board.borrow_mut().stop();
        let name = scene.board.borrow().socket();
        eventually("the end of the supervisor", || {
            SupervisorSocket::named(&name).ask("check").is_err()
        });
        assert_eq!(
            supervisor_check(scene.run(&proof, |_| {}, || {})),
            SupervisorCheck::Unreachable
        );
        scene.board.borrow().signal_reporter("CONT");

        let scene = Scene::healthy(kind, "dead-during");
        let proof = scene.proof();
        assert_eq!(
            supervisor_check(scene.run(&proof, |_| {}, || scene.board.borrow_mut().stop())),
            SupervisorCheck::NoReply
        );
    }
}

#[test]
fn the_production_link_gives_a_stuck_supervisor_eight_seconds() {
    let scene = Scene::healthy(Kind::Commit, "real-time");
    let name = scene.board.borrow().socket();
    let mut link = SupervisorSocket::named(&name);
    let before = link.now().unwrap();
    link.ask(&format!("check {}", "0".repeat(64))).unwrap();
    assert_eq!(link.answer(LIVE_TIMEOUT), Err(SupervisorCheck::NoReply));
    let waited = link.now().unwrap().elapsed_since(&before).unwrap();
    assert!(waited >= LIVE_TIMEOUT && waited < LIVE_TIMEOUT + Duration::from_secs(5));
    assert_eq!(link.answer(LIVE_TIMEOUT), Err(SupervisorCheck::NoReply));
}

type Tamper = fn(&str, &str) -> String;

struct Tampered<'a> {
    scene: &'a Scene,
    socket: SupervisorSocket,
    earlier: String,
    tamper: Tamper,
}

impl SupervisorLink for Tampered<'_> {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        Ok(self.scene.now())
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        self.socket.ask(request)
    }

    fn answer(&mut self, _timeout: Duration) -> Result<String, SupervisorCheck> {
        self.scene.round(Round::at(11_000));
        let reply = self.socket.answer(SHORT)?;
        Ok((self.tamper)(&reply, &self.earlier))
    }
}

impl CommitLink for Tampered<'_> {
    fn check_local(&mut self, _running: &RunningSystem) -> Result<(), HealthCheck> {
        Ok(())
    }
}

#[test]
fn an_old_or_damaged_answer_is_refused() {
    use SupervisorCheck as C;
    let cases: [(Tamper, C); 6] = [
        (|_, earlier| earlier.into(), C::OldReply),
        (
            |reply, earlier| {
                let nonce = reply.split_once('\n').unwrap().0;
                format!("{nonce}\n{}", earlier.split_once('\n').unwrap().1)
            },
            C::OldReply,
        ),
        (
            |reply, _| reply[..reply.len() - 1].into(),
            C::MalformedReply,
        ),
        (
            |reply, _| reply.split_once('\n').unwrap().1.into(),
            C::MalformedReply,
        ),
        (|_, _| String::new(), C::MalformedReply),
        (
            |reply, _| reply.replace("checked 110.00", "checked 111.00"),
            C::MalformedReply,
        ),
    ];
    for (n, (tamper, want)) in cases.into_iter().enumerate() {
        let scene = Scene::healthy(Kind::Commit, &format!("tamper-{n}"));
        let proof = scene.proof();
        let mut socket = SupervisorSocket::named(&scene.board.borrow().socket());
        socket.ask(&format!("check {}", "a".repeat(64))).unwrap();
        scene.round(Round::at(10_500));
        let earlier = socket.answer(SHORT).unwrap();
        scene.board.borrow().set_uptime(10_501);
        let mut link = Tampered {
            scene: &scene,
            socket,
            earlier,
            tamper,
        };
        let mut store = scene.kind.store();
        let result = transact(scene.kind, &mut store, &scene.running, &proof, &mut link);
        assert_eq!(supervisor_check(result), want, "{n}");
        assert_eq!(store.lebs, scene.kind.store().lebs);
    }
}

fn client(scene: &Scene, name: Option<&str>) -> UnixDatagram {
    let socket = match name {
        Some(name) => {
            UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name).unwrap()).unwrap()
        }
        None => UnixDatagram::unbound().unwrap(),
    };
    let server = scene.board.borrow().socket();
    socket
        .connect_addr(&SocketAddr::from_abstract_name(server).unwrap())
        .unwrap();
    socket.set_nonblocking(true).unwrap();
    socket
}

#[test]
fn requests_never_feed_a_sick_board_nor_hold_the_feeding_up() {
    let scene = Scene::healthy(Kind::Commit, "flood");
    let name = format!("opendot/test/flood/{}", std::process::id());
    let socket = client(&scene, Some(&name));
    let request = |n: u64| format!("check {n:064x}");
    let fed = scene.board.borrow().keepalives();
    for n in 1..=20 {
        while socket.send(request(n).as_bytes()).is_ok() {}
        scene.round(Round::at(10_000 + n * 500));
    }
    assert_eq!(scene.board.borrow().keepalives(), fed + 20);

    let dead = |at| Round {
        link: 0,
        ..Round::at(at)
    };
    scene.round(dead(26_000));
    let fed = scene.board.borrow().keepalives();
    for n in 1..=20 {
        while socket.send(request(n).as_bytes()).is_ok() {}
        scene.round(dead(26_000 + n * 500));
    }
    assert_eq!(scene.board.borrow().keepalives(), fed);
}

#[test]
fn only_an_exact_request_with_a_return_address_is_answered() {
    let scene = Scene::healthy(Kind::Commit, "requests");
    let name = format!("opendot/test/requests/{}", std::process::id());
    let socket = client(&scene, Some(&name));
    let good = format!("check {}", "0f".repeat(32));
    let mut reply = [0; 1024];
    let mut at = 10_000;
    let mut answered = |requests: &[&str]| {
        for r in requests {
            socket.send(r.as_bytes()).unwrap();
        }
        at += 500;
        scene.round(Round::at(at));
        socket
            .recv(&mut reply)
            .ok()
            .map(|n| String::from_utf8(reply[..n].to_vec()).unwrap())
    };
    for bad in [
        "",
        "check ",
        &good[..good.len() - 1],
        &format!("{good}0"),
        &format!("{good}\n"),
        &good.replace('f', "F"),
        &good.replace("check", "other"),
        &"x".repeat(2000),
    ] {
        assert_eq!(answered(&[bad]), None, "{bad}");
    }
    let last = format!("check {}", "1e".repeat(32));
    let reply = answered(&[&good, &last, "noise"]).unwrap();
    assert!(reply.starts_with(&format!("reply {}\nformat 2\n", "1e".repeat(32))));
    assert!(reply.ends_with("end\n"));
    assert_eq!(answered(&[]), None);

    let unnamed = client(&scene, None);
    unnamed.send(good.as_bytes()).unwrap();
    assert_eq!(answered(&[]), None);
}

#[test]
fn without_the_socket_the_board_is_fed_but_nothing_commits() {
    let dir = Path::new("/dev/shm").join(format!("od-live-{}-taken", std::process::id()));
    let name = common::board::socket_name(&dir);
    let _taken = UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
    let mut board = Board::start(&dir, &Kind::Commit.boot(), &boot_id(1), Round::at(1000));
    let fed = board.keepalives();
    board.round(Round::at(1500));
    assert_eq!(board.keepalives(), fed + 1);
    assert!(
        board
            .log()
            .contains("cannot answer a commit in this boot: errno 98"),
        "{}",
        board.log()
    );
    wait_for_report(&board, 1500);
}
