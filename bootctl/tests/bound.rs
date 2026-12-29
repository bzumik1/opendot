#![cfg(target_os = "linux")]

mod common;

use std::cell::RefCell;
use std::fs;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use bootctl::SupervisorSocket;
use bootctl::chosen::{BootInfo, BootReason};
use bootctl::identity::RunningSystem;
use bootctl::mem::{Fault, MemStore};
use bootctl::slot::Slot;
use bootctl::store::{IoError, RecordStore};
use bootctl::supervisor::{Moment, SupervisorCheck, SupervisorLink, SupervisorReport};
use bootctl::txn::{self, CommitReport, LocalHealth, Proof, Refusal, RepairReport, TxnError};
use bootctl::uboot::Key;
use common::board::{Board, Round, eventually};
use common::{
    Content, Device, SimStore as _, boot_id, build, identity, info, record, remote_at, running_as,
};

const SEQ: u32 = 6;
const SHORT: Duration = Duration::from_millis(300);
const ENDED: &str = "trial not committed by 900 s, not feeding";

fn shm(name: &str) -> PathBuf {
    Path::new("/dev/shm").join(format!("od-bound-{}-{name}", std::process::id()))
}

fn trial_boot() -> BootInfo {
    info(Slot::B, BootReason::Trial, SEQ)
}

fn confirmed_board(name: &str, boot: &BootInfo) -> Board {
    let mut board = Board::start(&shm(name), boot, &boot_id(1), Round::at(2000));
    board.mark_reachable();
    board.round(Round::at(2500));
    board
}

fn rounds(board: &mut Board, from: u64, to: u64, round: impl Fn(u64) -> Round) {
    for at in (from..=to).step_by(5) {
        board.round(round(at * 100));
    }
}

fn last_fed(board: &Board) -> u64 {
    board
        .events()
        .iter()
        .filter_map(|e| e.strip_prefix("keepalive ")?.strip_suffix(" 0"))
        .map(|at| at.parse().unwrap())
        .max()
        .unwrap()
}

fn reboots(board: &Board) -> usize {
    board
        .events()
        .iter()
        .filter(|e| e.starts_with("reboot"))
        .count()
}

fn no_access_point(at: u64) -> Round {
    Round {
        link: 1,
        address: false,
        ..Round::at(at)
    }
}

struct Link {
    board: Board,
    socket: SupervisorSocket,
    started: Instant,
    asked: Vec<String>,
    lost: Option<&'static str>,
}

impl Link {
    fn new(board: Board) -> Link {
        Link {
            socket: SupervisorSocket::named(&board.socket()),
            board,
            started: Instant::now(),
            asked: Vec::new(),
            lost: None,
        }
    }

    fn centis(&self) -> u64 {
        u64::try_from(self.board.uptime().as_millis() / 10).unwrap()
    }

    fn next(&self) -> u64 {
        self.centis() + 500
    }

    fn sent(&self, request: &str) -> usize {
        self.asked.iter().filter(|a| *a == request).count()
    }
}

impl txn::CommitLink for Link {
    fn check_local(&mut self, _: &RunningSystem) -> Result<(), txn::HealthCheck> {
        Ok(())
    }
}

impl SupervisorLink for Link {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        let uptime = self.board.uptime();
        Ok(Moment {
            monotonic: self.started + uptime,
            uptime,
        })
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        let kind = request.split(' ').next().unwrap();
        self.asked.push(kind.to_owned());
        if self.lost == Some(kind) {
            return Err(SupervisorCheck::Unreachable);
        }
        self.socket.ask(request)
    }

    fn answer(&mut self, _timeout: Duration) -> Result<String, SupervisorCheck> {
        self.board.round(Round::at(self.next()));
        self.socket.answer(SHORT)
    }
}

fn running() -> RunningSystem {
    running_as(&trial_boot(), &boot_id(1), &identity(build(2)))
}

fn report_of(board: &Board, at: Duration) -> SupervisorReport {
    let read = || SupervisorReport::read_from(&board.report(), &board.path("proc/uptime"));
    eventually("a report of this round", || {
        read().is_ok_and(|r| r.checked() == at)
    });
    read().unwrap()
}

fn proof(link: &mut Link) -> Proof {
    let now = link.now().unwrap();
    report_of(&link.board, now.uptime);
    let read = |name: &str| fs::read_to_string(link.board.path(name)).unwrap();
    Proof {
        health: LocalHealth {
            supervisor: SupervisorReport::from_parts(
                &read("proc/1/root/run/opendot/supervisor"),
                &read("proc/uptime"),
                now.monotonic,
            )
            .unwrap(),
            boot_completed: true,
            agent: true,
        },
        remote: remote_at(&running(), now.monotonic),
    }
}

fn trial_device() -> Device {
    let slots = [1, 2].map(|n| Content::Image {
        build: build(n),
        healthy: true,
    });
    let mut dev = Device::new(&record(SEQ, Slot::A, [build(1), build(2)]), slots);
    dev.boot(Key::None);
    let boot = dev.boot.unwrap();
    let request =
        txn::authorize_trial(&mut dev.store, &boot, Slot::B, &identity(build(2))).unwrap();
    dev.reboot_try(&request);
    dev.boot(Key::None);
    let boot = dev.boot.unwrap();
    assert_eq!(
        (boot.slot, boot.reason, boot.record_seq),
        (Slot::B, BootReason::Trial, SEQ)
    );
    dev
}

fn commit(dev: &mut Device, link: &mut Link) -> Result<CommitReport, TxnError> {
    let proof = proof(link);
    txn::commit_trial(&mut dev.store, &running(), &proof, link, 1)
}

fn ends_at_the_bound(link: &mut Link) {
    let from = link.next() / 100;
    rounds(&mut link.board, from, 2000, Round::at);
    assert!((89_500..90_000).contains(&last_fed(&link.board)));
    assert!(link.board.log().contains(ENDED));
    assert_eq!(reboots(&link.board), 0);
}

fn next_boot(dev: &mut Device) -> (Slot, BootReason, u32) {
    dev.crash();
    dev.boot(Key::None);
    let boot = dev.boot.unwrap();
    assert!(!boot.trial);
    (boot.slot, boot.reason, boot.fail_count)
}

#[test]
fn an_uncommitted_trial_ends_whatever_keeps_the_commit_away() {
    let one_failure = |at| Round {
        keepalive_errno: if at == 40_000 { 5 } else { 0 },
        ..Round::at(at)
    };
    for (name, kill, round) in [
        ("no-signature", false, &Round::at as &dyn Fn(u64) -> Round),
        ("one-failed-keepalive", false, &one_failure),
        ("no-reporter", true, &Round::at),
        ("no-access-point", false, &no_access_point),
    ] {
        let mut board = confirmed_board(name, &trial_boot());
        if kill {
            board.signal_reporter("KILL");
        }
        rounds(&mut board, 30, 8000, round);
        assert_eq!(last_fed(&board), 89_500, "{name}");
        assert_eq!(board.log().matches(ENDED).count(), 1, "{name}");
        assert_eq!(reboots(&board), 0, "{name}");
        assert_eq!(next_boot(&mut trial_device()).0, Slot::A);
    }
}

#[test]
fn the_bound_is_exact_and_a_stopped_trial_never_resumes() {
    let mut board = confirmed_board("exact", &trial_boot());
    board.round(Round::at(89_999));
    assert_eq!(last_fed(&board), 89_999);
    assert_eq!(board.log().matches(ENDED).count(), 0);
    board.round(Round::at(90_000));
    let mut link = Link::new(board);
    let mut dev = trial_device();
    commit(&mut dev, &mut link).unwrap_err();
    link.ask(&format!("committed {}", "0".repeat(64))).unwrap();
    let reply = link.answer(SHORT).unwrap();
    assert!(reply.contains("commit-deadline 900\ncommitted never\nexpired 1\n"));
    assert_eq!(last_fed(&link.board), 89_999);
}

#[test]
fn a_slow_check_cannot_carry_a_trial_over_the_bound() {
    let mut board = confirmed_board("slow", &trial_boot());
    board.round(Round {
        delay_alive: 1,
        ..Round::at(89_999)
    });
    assert!(board.log().contains(ENDED));
    assert_eq!(last_fed(&board), 2500);
}

#[test]
fn other_boots_have_no_bound() {
    for (name, reason, slot) in [
        ("committed", BootReason::Normal, Slot::A),
        ("fallback", BootReason::Fallback, Slot::B),
        ("key", BootReason::Key, Slot::B),
    ] {
        let mut board = confirmed_board(name, &info(slot, reason, SEQ));
        rounds(&mut board, 30, 3000, Round::at);
        assert_eq!(last_fed(&board), 300_000, "{name}");
        let last = report_of(&board, Duration::from_secs(3000));
        assert_eq!(last.commit_deadline(), None);
        assert!(!board.log().contains("unless it is committed"));
    }
    let mut board = Board::start_changed(
        &shm("stock-loader"),
        &trial_boot(),
        &boot_id(1),
        Round::at(2000),
        |dir| fs::remove_dir_all(dir.join("sys/firmware/devicetree/base/chosen")).unwrap(),
    );
    board.mark_reachable();
    rounds(&mut board, 25, 3000, Round::at);
    assert_eq!(last_fed(&board), 300_000);
}

fn key_board(name: &str) -> Board {
    let boot = info(Slot::B, BootReason::Key, SEQ);
    assert!(boot.trial);
    let board = Board::start(&shm(name), &boot, &boot_id(1), Round::at(2000));
    let log = board.log();
    assert!(log.contains("trial boot: needs a remote confirmation within 300 s"));
    assert!(!log.contains("unless it is committed"));
    board
}

#[test]
fn a_manual_trial_not_confirmed_by_300_s_ends_for_good() {
    for (name, seen_at_the_limit) in [("missing", false), ("at-300", true)] {
        let mut board = key_board(name);
        rounds(&mut board, 30, 295, Round::at);
        if seen_at_the_limit {
            board.mark_reachable();
        }
        board.round(Round::at(30_000));
        board.mark_reachable();
        rounds(&mut board, 305, 2000, Round::at);
        assert_eq!(last_fed(&board), 29_500, "{name}");
        let ended = "trial not confirmed by 300 s, not feeding";
        assert_eq!(board.log().matches(ended).count(), 1, "{name}");
        assert_eq!(reboots(&board), 0, "{name}");
        let last = report_of(&board, Duration::from_secs(2000));
        assert!(last.expired(), "{name}");
        assert_eq!(last.confirmed(), None, "{name}");
    }
}

#[test]
fn a_manual_trial_confirmed_at_299_99_s_is_fed_with_no_commit_deadline() {
    let mut board = key_board("at-299-99");
    rounds(&mut board, 30, 295, Round::at);
    board.mark_reachable();
    board.round(Round::at(29_999));
    assert!(board.log().contains("confirmed at 299 s"));
    rounds(&mut board, 300, 2000, Round::at);
    assert_eq!(last_fed(&board), 200_000);
    assert!(!board.log().contains("not feeding"));
    let last = report_of(&board, Duration::from_secs(2000));
    assert_eq!(last.confirmed(), Some(Duration::from_millis(299_990)));
    assert_eq!(last.commit_deadline(), None);
    assert!(!last.expired());
}

#[test]
fn a_trial_that_cannot_name_its_boot_is_bounded_too() {
    for missing in [
        "proc/sys/kernel/random/boot_id",
        "sys/firmware/devicetree/base/chosen/opendot,boot-reason",
    ] {
        let mut board = Board::start_changed(
            &shm("unnamed"),
            &trial_boot(),
            &boot_id(1),
            Round::at(2000),
            |dir| fs::remove_file(dir.join(missing)).unwrap(),
        );
        board.mark_reachable();
        rounds(&mut board, 25, 1000, Round::at);
        assert_eq!(last_fed(&board), 89_500, "{missing}");
    }
}

#[test]
fn a_finished_commit_lifts_the_bound_and_then_an_outage_is_an_ordinary_one() {
    let mut link = Link::new(confirmed_board("commit", &trial_boot()));
    let mut dev = trial_device();
    let done = commit(&mut dev, &mut link).unwrap();
    assert_eq!((done.record.active, done.settled), (Slot::B, Ok(())));
    assert_eq!(link.asked, ["check", "committed"]);
    let from = link.next() / 100;
    rounds(&mut link.board, from, 2000, Round::at);
    assert_eq!(last_fed(&link.board), 200_000);
    let last = report_of(&link.board, Duration::from_secs(2000));
    assert_eq!(last.committed(), Some(Duration::from_secs(35)));
    assert!(!last.expired());
    rounds(&mut link.board, 2005, 5600, no_access_point);
    assert_eq!(reboots(&link.board), 0);
    link.board.round(no_access_point(560_500));
    assert_eq!(reboots(&link.board), 1);
    assert!(!link.board.log().contains(ENDED));
    dev.reboot_orderly();
    dev.boot(Key::None);
    let boot = dev.boot.unwrap();
    assert_eq!((boot.slot, boot.reason), (Slot::B, BootReason::Normal));
}

#[test]
fn a_commit_needs_an_admitting_check_no_later_than_840_s() {
    for (at, allowed) in [(83_500, true), (83_501, false), (89_000, false)] {
        let mut board = confirmed_board(&format!("reserve-{at}"), &trial_boot());
        board.round(Round::at(at));
        let mut link = Link::new(board);
        let mut dev = trial_device();
        let before = dev.store.lebs.clone();
        let result = commit(&mut dev, &mut link);
        if allowed {
            assert_eq!(result.unwrap().settled, Ok(()));
        } else {
            assert_eq!(
                result.unwrap_err(),
                Refusal::Supervisor(SupervisorCheck::TooLittleTime).into()
            );
            assert_eq!(dev.store.lebs, before);
            assert_eq!(link.sent("committed"), 0);
        }
    }
}

const LAST_ADMITTING_CHECK: u64 = 84_000;

struct Shared(Rc<RefCell<Link>>);

impl txn::CommitLink for Shared {
    fn check_local(&mut self, running: &RunningSystem) -> Result<(), txn::HealthCheck> {
        txn::CommitLink::check_local(&mut *self.0.borrow_mut(), running)
    }
}

impl SupervisorLink for Shared {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        self.0.borrow_mut().now()
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        self.0.borrow_mut().ask(request)
    }

    fn answer(&mut self, timeout: Duration) -> Result<String, SupervisorCheck> {
        self.0.borrow_mut().answer(timeout)
    }
}

struct StalledStore<'a> {
    store: &'a mut MemStore,
    link: Rc<RefCell<Link>>,
    stall_before: usize,
    until: u64,
    changed_at: Vec<u64>,
}

impl RecordStore for StalledStore<'_> {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        self.store.read(lnum)
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        let mut link = self.link.borrow_mut();
        if self.changed_at.len() == self.stall_before {
            let from = link.next() / 100;
            rounds(&mut link.board, from, self.until / 100, Round::at);
        }
        self.changed_at.push(link.centis());
        self.store.change(lnum, data)
    }
}

#[test]
fn a_write_paused_after_the_last_admitting_check_settles_only_up_to_the_900_s_check() {
    for stall_before in [0, 1] {
        for (until, settles) in [(89_500, true), (90_000, false)] {
            let name = format!("paused-{stall_before}-{until}");
            let mut board = confirmed_board(&name, &trial_boot());
            board.round(Round::at(LAST_ADMITTING_CHECK - 500));
            let link = Rc::new(RefCell::new(Link::new(board)));
            let mut dev = trial_device();
            let proof = proof(&mut link.borrow_mut());
            let mut store = StalledStore {
                store: &mut dev.store,
                link: Rc::clone(&link),
                stall_before,
                until,
                changed_at: Vec::new(),
            };
            let done = txn::commit_trial(
                &mut store,
                &running(),
                &proof,
                &mut Shared(Rc::clone(&link)),
                1,
            )
            .unwrap();
            let first = if stall_before == 0 {
                until
            } else {
                LAST_ADMITTING_CHECK
            };
            assert_eq!(store.changed_at, [first, until], "{name}");

            let settled = if settles {
                Ok(())
            } else {
                Err(SupervisorCheck::NotSettled)
            };
            assert_eq!(
                (done.record.active, done.settled),
                (Slot::B, settled),
                "{name}"
            );
            assert_eq!(link.borrow().asked, ["check", "committed"], "{name}");
            assert_eq!(dev.store.lebs[0], dev.store.lebs[1], "{name}");
            assert_eq!(dev.newest().unwrap(), done.record, "{name}");

            let mut link = link.borrow_mut();
            let from = link.next() / 100;
            rounds(&mut link.board, from, 2000, Round::at);
            let last = report_of(&link.board, Duration::from_secs(2000));
            let want_fed = if settles { 200_000 } else { 89_500 };
            assert_eq!(last_fed(&link.board), want_fed, "{name}");
            let ended = link.board.log().matches(ENDED).count();
            assert_eq!(ended, usize::from(!settles), "{name}");
            assert_eq!(last.expired(), !settles, "{name}");
            let committed = settles.then_some(Duration::from_secs(900));
            assert_eq!(last.committed(), committed, "{name}");
            assert_eq!(reboots(&link.board), 0, "{name}");
            if !settles {
                let late = txn::settle_trial(&mut dev.store, &running(), &mut *link).unwrap();
                assert_eq!(late.settled, Err(SupervisorCheck::NotSettled), "{name}");
            }
            assert_eq!(
                next_boot(&mut dev),
                (Slot::B, BootReason::Normal, 1),
                "{name}"
            );
        }
    }
}

#[test]
fn a_commit_whose_message_is_lost_stays_a_commit() {
    for settle_later in [false, true] {
        let name = format!("lost-{settle_later}");
        let mut link = Link::new(confirmed_board(&name, &trial_boot()));
        link.lost = Some("committed");
        let mut dev = trial_device();
        let done = commit(&mut dev, &mut link).unwrap();
        assert_eq!(done.settled, Err(SupervisorCheck::Unreachable));
        assert_eq!(dev.store.lebs[0], dev.store.lebs[1]);
        assert_eq!(dev.newest().unwrap(), done.record);
        if settle_later {
            link.lost = None;
            let ops = dev.store.log.len();
            let again = txn::settle_trial(&mut dev.store, &running(), &mut link).unwrap();
            assert_eq!((again.record, again.settled), (done.record, Ok(())));
            assert!(
                dev.store.log[ops..]
                    .iter()
                    .all(|o| o.kind == bootctl::mem::OpKind::Read)
            );
            let from = link.next() / 100;
            rounds(&mut link.board, from, 2000, Round::at);
            assert_eq!(last_fed(&link.board), 200_000);
        } else {
            ends_at_the_bound(&mut link);
            assert_eq!(next_boot(&mut dev), (Slot::B, BootReason::Normal, 1));
        }
    }
}

#[test]
fn an_updater_that_dies_in_the_record_leaves_one_of_two_whole_systems() {
    let first_change = {
        let mut dev = trial_device();
        let mut link = Link::new(confirmed_board("probe", &trial_boot()));
        let before = dev.store.log.len();
        commit(&mut dev, &mut link).unwrap();
        dev.store.log[before..]
            .iter()
            .find(|o| o.kind == bootctl::mem::OpKind::Change)
            .unwrap()
            .index
    };
    for (name, at, fault, landed) in [
        ("before-first", 0, Fault::PowerCutBefore, 0),
        ("torn-first", 0, Fault::PowerCutTorn(40), 0),
        ("after-first", 0, Fault::PowerCutAfter, 1),
        ("failed-first", 0, Fault::WriteFailsLanded, 1),
        ("before-second", 2, Fault::PowerCutBefore, 1),
        ("after-second", 2, Fault::PowerCutAfter, 2),
    ] {
        for restarted in [false, true] {
            let name = format!("{name}-{restarted}");
            let mut link = Link::new(confirmed_board(&name, &trial_boot()));
            let mut dev = trial_device();
            dev.store.inject(first_change + at, fault);
            let failed = commit(&mut dev, &mut link).unwrap_err();
            assert!(failed.outcome_uncertain(), "{name}");
            assert_eq!(link.sent("committed"), 0, "{name}");
            let new = dev
                .valid_copies()
                .iter()
                .filter(|r| r.active == Slot::B)
                .count();
            assert_eq!(new, landed, "{name}");

            let slot = if landed > 0 { Slot::B } else { Slot::A };
            if restarted {
                dev.store.restart();
                if dev.store.lebs[0] != dev.store.lebs[1] {
                    let refused = txn::settle_trial(&mut dev.store, &running(), &mut link);
                    assert_eq!(refused.unwrap_err(), Refusal::RecordsDiverge.into());
                    let repaired = txn::repair(&mut dev.store, &trial_boot()).unwrap();
                    assert!(matches!(repaired, RepairReport::Repaired { .. }));
                }
                let settled = txn::settle_trial(&mut dev.store, &running(), &mut link);
                if landed > 0 {
                    assert_eq!(settled.unwrap().settled, Ok(()), "{name}");
                    let from = link.next() / 100;
                    rounds(&mut link.board, from, 2000, Round::at);
                    assert_eq!(last_fed(&link.board), 200_000);
                    continue;
                }
                assert_eq!(settled.unwrap_err(), Refusal::NotCommitted.into());
                assert_eq!(link.sent("committed"), 0);
            }
            ends_at_the_bound(&mut link);
            let (booted, reason, _) = next_boot(&mut dev);
            assert_eq!(booted, slot, "{name}");
            let want = if landed > 0 {
                BootReason::Normal
            } else {
                BootReason::TrialFailed
            };
            assert_eq!(reason, want, "{name}");
            dev.reboot_orderly();
            dev.boot(Key::None);
            assert_eq!(dev.boot.unwrap().slot, slot, "{name}: no second trial");
        }
    }
}

#[test]
fn only_the_running_committed_trial_is_settled() {
    let mut link = Link::new(confirmed_board("settle", &trial_boot()));
    let settle = |rec, boot: &BootInfo, link: &mut Link| {
        let raw = common::record(rec, Slot::B, [build(1), build(2)])
            .encode()
            .unwrap();
        let mut store = MemStore::with_copies(raw.clone(), raw);
        let running = running_as(boot, &boot_id(1), &identity(build(2)));
        txn::settle_trial(&mut store, &running, link)
    };
    let refused = |r: Result<CommitReport, TxnError>| match r {
        Err(TxnError::Refused(r)) => r,
        other => panic!("{other:?}"),
    };
    for (boot, seq, want) in [
        (
            info(Slot::B, BootReason::Key, SEQ),
            SEQ + 1,
            Refusal::NotAnUpdateTrial,
        ),
        (
            info(Slot::B, BootReason::Normal, SEQ),
            SEQ + 1,
            Refusal::NotAnUpdateTrial,
        ),
        (
            trial_boot(),
            SEQ + 2,
            Refusal::RecordChangedSinceBoot {
                at_boot: SEQ,
                now: SEQ + 2,
            },
        ),
    ] {
        assert_eq!(refused(settle(seq, &boot, &mut link)), want);
    }
    let raw = record(SEQ + 1, Slot::B, [build(1), build(3)])
        .encode()
        .unwrap();
    let mut store = MemStore::with_copies(raw.clone(), raw);
    assert_eq!(
        refused(txn::settle_trial(&mut store, &running(), &mut link)),
        Refusal::BuildMismatch
    );
    assert!(link.asked.is_empty());
    settle(SEQ + 1, &trial_boot(), &mut link).unwrap();
}

#[test]
fn unknown_flags_do_not_stop_a_committed_trial_from_being_settled() {
    let mut link = Link::new(confirmed_board("settle-flags", &trial_boot()));
    let mut raw = record(SEQ + 1, Slot::B, [build(1), build(2)])
        .encode()
        .unwrap();
    raw[13] |= 8;
    let crc = bootctl::crc::crc32(&raw[..60]);
    raw[60..64].copy_from_slice(&crc.to_le_bytes());
    let mut store = MemStore::with_copies(raw.clone(), raw.clone());
    txn::settle_trial(&mut store, &running(), &mut link).unwrap();
    assert_eq!(link.sent("committed"), 1);
    assert_eq!(store.lebs, [raw.clone(), raw]);
}

fn messenger(board: &Board, name: &str) -> UnixDatagram {
    let own = format!("opendot/test/bound/{}/{name}", std::process::id());
    let socket = UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(own).unwrap()).unwrap();
    socket
        .connect_addr(&SocketAddr::from_abstract_name(board.socket()).unwrap())
        .unwrap();
    socket.set_nonblocking(true).unwrap();
    socket
}

#[test]
fn a_late_message_counts_only_in_the_check_that_would_end_the_trial() {
    let committed = format!("committed {}", "a".repeat(64));
    for (at, name, lifted) in [(90_000, "in-time", true), (90_500, "late", false)] {
        let mut board = confirmed_board(name, &trial_boot());
        rounds(&mut board, 30, 895, Round::at);
        if !lifted {
            board.round(Round::at(90_000));
        }
        messenger(&board, name).send(committed.as_bytes()).unwrap();
        board.round(Round::at(at));
        board.round(Round::at(at + 500));
        assert_eq!(board.log().contains(ENDED), !lifted, "{name}");
        let want = if lifted { at + 500 } else { 89_500 };
        assert_eq!(last_fed(&board), want, "{name}");
    }
}

#[test]
fn only_an_exact_message_after_the_confirmation_lifts_the_bound() {
    let digits = "a".repeat(64);
    let mut board = Board::start(
        &shm("exact-message"),
        &trial_boot(),
        &boot_id(1),
        Round::at(2000),
    );
    let socket = messenger(&board, "exact-message");
    socket
        .send(format!("committed {digits}").as_bytes())
        .unwrap();
    board.round(Round::at(2500));
    board.mark_reachable();
    for (n, bad) in [
        format!("check {digits}"),
        format!("committed {}", &digits[1..]),
        format!("committed {digits}\n"),
        format!("Committed {digits}"),
        "committed".into(),
    ]
    .iter()
    .enumerate()
    {
        socket.send(bad.as_bytes()).unwrap();
        board.round(Round::at(3000 + 500 * n as u64));
    }
    assert!(!board.log().contains("committed at"));
    socket
        .send(format!("committed {digits}").as_bytes())
        .unwrap();
    socket.send(format!("check {digits}").as_bytes()).unwrap();
    board.round(Round::at(6000));
    assert!(board.log().contains("committed at 60 s"));
}
