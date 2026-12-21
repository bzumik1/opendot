#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::identity::RunningSystem;
use bootctl::mem::MemStore;
use bootctl::slot::Slot;
use bootctl::supervisor::{Keepalive, Moment, SupervisorCheck, SupervisorError, SupervisorReport};
use bootctl::txn::{self, CommitReport, LocalHealth, OperatorApproval, Refusal, TxnError};
use bootctl::uboot::Key;
use common::board::{Board, Round, eventually};
use common::{
    Content, Device, HealthyLink, boot_id, build, health_from, identity, info, proof_of, record,
    remote_at, running_as, supervisor_text, uuid,
};

const SEQ: u32 = 6;
const CRASHES: u32 = 3;
const CLEAR: &str = "sys/bus/platform/drivers/opendot-bootstate/bootstate0/clear_fail_count";

fn shm(name: &str) -> PathBuf {
    Path::new("/dev/shm").join(format!("od-supervisor-{}-{name}", std::process::id()))
}

fn trial_boot() -> BootInfo {
    info(Slot::B, BootReason::Trial, SEQ)
}

fn trial(name: &str, first: Round) -> Board {
    Board::start(&shm(name), &trial_boot(), &boot_id(1), first)
}

fn system(boot: &BootInfo, id: u32) -> RunningSystem {
    running_as(boot, &boot_id(id), &identity(build(2)))
}

fn store() -> MemStore {
    let rec = record(SEQ, Slot::A, [build(1), build(2)]).encode().unwrap();
    MemStore::with_copies(rec.clone(), rec)
}

fn commit_with(
    running: &RunningSystem,
    supervisor: SupervisorReport,
    now: Instant,
) -> Result<CommitReport, TxnError> {
    let mut store = store();
    let before = store.lebs.clone();
    let mut proof = proof_of(running);
    proof.health = LocalHealth {
        supervisor,
        boot_completed: true,
        agent: true,
    };
    proof.remote = remote_at(running, now);
    let mut link = HealthyLink::new(running, now);
    let result = txn::commit_trial(&mut store, running, &proof, &mut link, 0);
    assert_eq!(result.is_err(), store.lebs == before);
    result
}

fn refused(result: Result<CommitReport, TxnError>) -> Refusal {
    match result {
        Err(TxnError::Refused(r)) => r,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn read(board: &Board) -> Result<SupervisorReport, SupervisorError> {
    SupervisorReport::read_from(&board.report(), &board.path("proc/uptime"))
}

fn report_of(board: &Board, at: u64) -> SupervisorReport {
    let mut report = None;
    eventually("a report of this round", || {
        report = read(board).ok();
        report.is_some_and(|r| r.checked() == Duration::from_millis(at * 10))
    });
    report.unwrap()
}

fn commit(board: &Board, at: u64) -> Result<CommitReport, TxnError> {
    let report = report_of(board, at);
    commit_with(&system(&trial_boot(), 1), report, Instant::now())
}

fn check(board: &Board, at: u64) -> SupervisorCheck {
    match refused(commit(board, at)) {
        Refusal::Supervisor(c) => c,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_confirmed_trial_is_committed_on_the_report_of_the_real_supervisor() {
    let mut board = trial("commit", Round::at(1000));
    assert_eq!(check(&board, 1000), SupervisorCheck::NotConfirmed);
    board.mark_reachable();
    board.round(Round::at(2610));
    let report = report_of(&board, 2610);
    assert_eq!(report.confirmed(), Some(Duration::from_millis(26100)));
    assert_eq!(report.fed(), Some(Duration::from_millis(26100)));
    assert_eq!(report.keepalive(), Keepalive::Accepted);
    assert!(report.alive() && report.network() && report.feed() && !report.expired());
    assert_eq!(commit(&board, 2610).unwrap().record.active, Slot::B);

    fs::remove_dir_all(board.path("proc/1/root/run/opendot")).unwrap();
    board.round(Round::at(40000));
    let latched = report_of(&board, 40000);
    assert_eq!(latched.confirmed(), report.confirmed());
    commit(&board, 40000).unwrap();
    let mode = fs::metadata(board.report()).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o444);
}

#[test]
fn only_an_empty_single_link_reachability_marker_confirms() {
    for name in ["symlink", "hardlink", "data", "directory"] {
        let mut board = trial(name, Round::at(29000));
        assert_eq!(check_confirmed(&board, 29000), None);
        let marker = board.path("proc/1/root/run/opendot/reachable");
        let empty = board.path("empty");
        fs::write(&empty, "").unwrap();
        match name {
            "symlink" => symlink(&empty, &marker).unwrap(),
            "hardlink" => fs::hard_link(&empty, &marker).unwrap(),
            "data" => fs::write(&marker, "yes").unwrap(),
            _ => fs::create_dir(&marker).unwrap(),
        }
        board.round(Round::at(29500));
        assert_eq!(
            check(&board, 29500),
            SupervisorCheck::NotConfirmed,
            "{name}"
        );
        let fed = board.keepalives();
        board.round(Round::at(30000));
        let report = report_of(&board, 30000);
        assert!(report.expired() && !report.feed() && report.confirmed().is_none());
        assert_eq!(board.keepalives(), fed, "{name}");
    }
}

#[test]
fn the_marker_cannot_arrive_through_a_directory_symlink() {
    for name in ["run", "run/opendot"] {
        let mut board = trial(&name.replace('/', "-"), Round::at(1000));
        assert_eq!(check_confirmed(&board, 1000), None);
        let path = board.path("proc/1/root").join(name);
        let moved = board.path("moved");
        fs::rename(&path, &moved).unwrap();
        symlink(&moved, &path).unwrap();
        board.mark_reachable();
        board.round(Round::at(1500));
        fs::remove_file(&path).unwrap();
        fs::rename(&moved, &path).unwrap();
        fs::remove_file(board.path("proc/1/root/run/opendot/reachable")).unwrap();
        board.round(Round::at(2000));
        assert_eq!(check_confirmed(&board, 2000), None);
        board.mark_reachable();
        board.round(Round::at(2500));
        commit(&board, 2500).unwrap();
    }
}

#[test]
fn the_last_moment_before_the_deadline_still_confirms() {
    let mut board = trial("boundary", Round::at(29500));
    board.mark_reachable();
    board.round(Round::at(29999));
    assert_eq!(
        report_of(&board, 29999).confirmed(),
        Some(Duration::from_millis(299_990))
    );
    commit(&board, 29999).unwrap();
    board.round(Round::at(30500));
    commit(&board, 30500).unwrap();
}

#[test]
fn a_confirmation_seen_at_the_deadline_or_later_is_refused() {
    for (name, before, round) in [
        ("exact", 29500, Round::at(30000)),
        ("late", 29500, Round::at(32400)),
        (
            "slow-check",
            29400,
            Round {
                delay_confirm: 100,
                ..Round::at(29900)
            },
        ),
        (
            "slow-alive",
            29400,
            Round {
                delay_alive: 200,
                ..Round::at(29900)
            },
        ),
    ] {
        let mut board = trial(name, Round::at(before));
        board.mark_reachable();
        let fed = board.keepalives();
        board.round(round);
        let log = board.log();
        assert!(!log.contains("confirmed at"), "{name}: {log}");
        assert!(
            log.contains("trial not confirmed by 300 s, not feeding"),
            "{name}: {log}"
        );
        let report = report_of(&board, round.at);
        assert!(report.expired() && !report.feed() && report.confirmed().is_none());
        assert_eq!(
            check(&board, round.at),
            SupervisorCheck::NotFeeding,
            "{name}"
        );
        board.round(Round::at(33000));
        assert_eq!(board.keepalives(), fed, "{name}");
        assert_eq!(check(&board, 33000), SupervisorCheck::NotFeeding, "{name}");
    }
}

#[test]
fn a_failed_keepalive_never_leads_to_a_commit() {
    let mut board = trial("feed", Round::at(1000));
    board.mark_reachable();
    board.round(Round::at(1500));
    commit(&board, 1500).unwrap();
    let failing = |at| Round {
        keepalive_errno: 5,
        ..Round::at(at)
    };
    board.round(failing(2000));
    let report = report_of(&board, 2000);
    assert!(report.feed() && report.alive());
    assert_eq!(report.keepalive(), Keepalive::Failed);
    assert_eq!(report.keepalive_failures(), 1);
    assert_eq!(report.fed(), Some(Duration::from_secs(15)));
    assert_eq!(check(&board, 2000), SupervisorCheck::KeepaliveFailed);
    board.round(failing(2500));
    assert_eq!(report_of(&board, 2500).keepalive_failures(), 2);
    let log = board.log();
    assert_eq!(
        log.matches("the watchdog refused a keepalive: errno 5")
            .count(),
        1,
        "{log}"
    );
    assert!(
        log.ends_with("opendot-watchdogd: the watchdog refuses to be fed\n"),
        "{log}"
    );

    board.round(Round::at(3000));
    assert!(board.log().ends_with("opendot-watchdogd: alive\n"));
    assert_eq!(report_of(&board, 3000).fed(), Some(Duration::from_secs(30)));
    assert_eq!(check(&board, 3000), SupervisorCheck::KeepaliveFailedEarlier);
    assert_eq!(board.keepalives(), 6);
}

#[test]
fn a_keepalive_that_fails_before_the_first_check_counts() {
    let board = trial(
        "first-feed",
        Round {
            keepalive_errno: 95,
            ..Round::at(300)
        },
    );
    let report = report_of(&board, 300);
    assert_eq!((report.keepalive_failures(), report.fed()), (2, None));
    assert_eq!(check(&board, 300), SupervisorCheck::KeepaliveFailed);
}

#[test]
fn tolerance_feeds_but_is_not_health() {
    let mut board = trial("tolerance", Round::at(19000));
    board.mark_reachable();
    board.round(Round::at(19500));
    commit(&board, 19500).unwrap();

    board.round(Round {
        address: false,
        ..Round::at(20000)
    });
    let report = report_of(&board, 20000);
    assert!(report.feed() && report.alive() && !report.network());
    assert_eq!(check(&board, 20000), SupervisorCheck::NoNetwork);

    board.round(Round {
        link: 0,
        ..Round::at(20500)
    });
    let report = report_of(&board, 20500);
    assert!(report.feed() && !report.alive());
    assert_eq!(report.keepalive(), Keepalive::Accepted);
    assert_eq!(check(&board, 20500), SupervisorCheck::NotAlive);

    board.round(Round {
        link: 0,
        ..Round::at(26000)
    });
    let report = report_of(&board, 26000);
    assert!(!report.feed() && !report.expired());
    assert!(board.log().ends_with("not alive too long, not feeding\n"));
    assert_eq!(check(&board, 26000), SupervisorCheck::NotAlive);
}

#[test]
fn a_trial_that_was_never_alive_is_fed_only_until_180_s() {
    let dead = |at| Round {
        link: 0,
        ..Round::at(at)
    };
    let mut board = trial("never-alive", dead(17500));
    let report = report_of(&board, 17500);
    assert!(report.feed() && !report.alive());
    let fed = board.keepalives();
    board.round(dead(18000));
    let report = report_of(&board, 18000);
    assert!(!report.feed() && !report.expired());
    assert_eq!(report.keepalive(), Keepalive::NotSent);
    assert_eq!(report.fed(), Some(Duration::from_secs(175)));
    assert_eq!(board.keepalives(), fed);
    assert!(board.log().ends_with("not alive too long, not feeding\n"));
    assert_eq!(check(&board, 18000), SupervisorCheck::NotAlive);
}

#[test]
fn a_stuck_or_dead_reporter_never_holds_the_feeding_up() {
    let mut board = trial("stuck", Round::at(1000));
    board.mark_reachable();
    board.round(Round::at(1500));
    commit(&board, 1500).unwrap();

    board.signal_reporter("STOP");
    let fed = board.keepalives();
    for n in 1..=2000 {
        board.round(Round::at(1500 + n * 10));
    }
    assert_eq!(board.keepalives(), fed + 2000);
    assert_eq!(check(&board, 1500), SupervisorCheck::Stale);

    board.signal_reporter("CONT");
    board.round(Round::at(22000));
    board.round(Round::at(22500));
    eventually("fresh reports again", || {
        board.round(Round::at(22500));
        read(&board).is_ok_and(|r| r.checked() == Duration::from_secs(225))
    });
    commit(&board, 22500).unwrap();

    board.signal_reporter("KILL");
    let fed = board.keepalives();
    eventually("the end of the reporter", || {
        board.round(Round::at(23000));
        board.log().contains("the supervisor report ended")
    });
    for n in 1..=10 {
        board.round(Round::at(23000 + n * 500));
    }
    assert!(board.keepalives() >= fed + 11);
    assert!(
        board
            .log()
            .ends_with("nothing can be committed once the last one is old\n")
    );
    assert_eq!(check(&board, 22500), SupervisorCheck::Stale);
}

#[test]
fn the_report_disappears_with_the_supervisor() {
    let mut board = trial("gone", Round::at(1000));
    board.mark_reachable();
    board.round(Round::at(1500));
    report_of(&board, 1500);
    board.stop();
    eventually("no report", || {
        matches!(read(&board), Err(SupervisorError::NoReport))
    });
}

#[test]
fn reports_go_only_to_a_tmpfs_and_start_once_it_is_there() {
    let disk = Path::new(env!("CARGO_TARGET_TMPDIR")).join("supervisor-disk");
    let mut board = Board::start(&disk, &trial_boot(), &boot_id(1), Round::at(1000));
    board.mark_reachable();
    board.round(Round::at(1500));
    let fed = board.keepalives();
    let run = board.path("proc/1/root/run");
    let tmpfs = shm("late-run");
    fs::create_dir_all(&tmpfs).unwrap();

    fs::rename(&run, board.path("proc/1/root/run.old")).unwrap();
    symlink(&tmpfs, &run).unwrap();
    board.round(Round::at(2000));
    std::thread::sleep(Duration::from_millis(200));
    assert!(matches!(read(&board), Err(SupervisorError::NoReport)));
    assert!(!tmpfs.join("opendot").exists());
    let names: Vec<_> = fs::read_dir(board.path("proc/1/root/run.old/opendot"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");

    let root = board.path("proc/1/root");
    fs::rename(&root, board.path("proc/1/old")).unwrap();
    let new_root = tmpfs.join("root");
    fs::create_dir_all(new_root.join("run")).unwrap();
    symlink(&new_root, &root).unwrap();
    board.round(Round::at(2500));
    assert_eq!(check_confirmed(&board, 2500), None);
    board.mark_reachable();
    board.round(Round::at(3000));
    assert_eq!(check_confirmed(&board, 3000), Some(Duration::from_secs(30)));
    commit(&board, 3000).unwrap();
    assert_eq!(board.keepalives(), fed + 3);
    drop(board);
    fs::remove_dir_all(&tmpfs).unwrap();
}

fn check_confirmed(board: &Board, at: u64) -> Option<Duration> {
    report_of(board, at).confirmed()
}

#[test]
fn a_report_that_cannot_be_written_goes_stale() {
    let mut board = trial("unwritable", Round::at(1000));
    board.mark_reachable();
    board.round(Round::at(1500));
    commit(&board, 1500).unwrap();
    fs::create_dir(board.path("proc/1/root/run/opendot/supervisor.new")).unwrap();
    let fed = board.keepalives();
    for at in [2000, 2500, 3000, 3500] {
        board.round(Round::at(at));
    }
    assert_eq!(board.keepalives(), fed + 4);
    assert_eq!(check(&board, 1500), SupervisorCheck::Stale);
}

#[test]
fn a_file_from_the_image_is_not_taken_for_a_report() {
    let other = supervisor_text(&system(&trial_boot(), 2));
    let board = Board::start_changed(
        &shm("planted"),
        &trial_boot(),
        &boot_id(1),
        Round::at(20000),
        |dir| {
            let run = dir.join("proc/1/root/run/opendot");
            fs::create_dir_all(&run).unwrap();
            fs::write(run.join("supervisor"), &other).unwrap();
        },
    );
    report_of(&board, 20000);
    eventually("the report of this boot", || {
        read(&board).unwrap().boot_id() == &boot_id(1)
    });
    let planted = SupervisorReport::from_parts(&other, "200.10 1.00\n", Instant::now()).unwrap();
    assert_eq!(
        refused(commit_with(
            &system(&trial_boot(), 1),
            planted,
            Instant::now()
        )),
        Refusal::HealthFromAnotherBoot
    );
}

#[test]
fn without_an_exact_boot_identity_there_is_no_report() {
    let chosen = "sys/firmware/devicetree/base/chosen";
    let cases: [(&str, Option<&[u8]>); 6] = [
        ("opendot,slot", None),
        ("opendot,slot", Some(b"c\0")),
        ("opendot,slot", Some(b"a")),
        ("opendot,trial", None),
        ("opendot,trial", Some(&[0, 0, 0, 2])),
        ("boot_id", Some(b"short\n")),
    ];
    for (n, (name, value)) in cases.into_iter().enumerate() {
        let mut board = Board::start_changed(
            &shm(&format!("identity-{n}")),
            &trial_boot(),
            &boot_id(1),
            Round::at(1000),
            |dir| {
                let path = match name {
                    "boot_id" => dir.join("proc/sys/kernel/random/boot_id"),
                    _ => dir.join(chosen).join(name),
                };
                match value {
                    None => fs::remove_file(path).unwrap(),
                    Some(v) => fs::write(path, v).unwrap(),
                }
            },
        );
        let fed = board.keepalives();
        board.round(Round::at(1500));
        assert_eq!(board.keepalives(), fed + 1);
        assert!(
            board
                .log()
                .contains("no supervisor report in this boot, so nothing can be committed"),
            "{n}"
        );
        assert!(matches!(read(&board), Err(SupervisorError::NoReport)));
    }
}

#[test]
fn closed_standard_descriptors_cost_neither_the_feeding_nor_the_report() {
    for closed in ["0", "1", "2", "01", "02", "12", "012"] {
        let mut board = Board::start_closed(
            &shm(&format!("closed-{closed}")),
            &trial_boot(),
            &boot_id(1),
            Round::at(1000),
            closed,
        );
        board.mark_reachable();
        for at in [1500, 2000] {
            board.round(Round::at(at));
        }
        assert_eq!(board.keepalives(), 4, "{closed}");
        commit(&board, 2000).unwrap();
        assert!(board.log().contains("confirmed at 15 s"), "{closed}");
        let [supervisor, reporter] = board.forks();
        let standard: Vec<PathBuf> = (0..3).map(|_| "/dev/null".into()).collect();
        for pid in [&supervisor, &reporter] {
            let open = |fd: &str| fs::read_link(format!("/proc/{pid}/fd/{fd}")).unwrap();
            assert_eq!(["0", "1", "2"].map(open).to_vec(), standard, "{closed}");
        }
        assert_eq!(board.holds_watchdog(&supervisor), 1, "{closed}");
        assert_eq!(board.holds_watchdog(&reporter), 0, "{closed}");
    }
}

#[test]
fn a_committed_boot_that_stays_offline_does_not_repeat_the_outage_reboot() {
    let boot = info(Slot::A, BootReason::Normal, SEQ);
    let offline = |at| Round {
        address: false,
        ..Round::at(at)
    };
    let mut board = Board::start(&shm("offline"), &boot, &boot_id(2), offline(1000));
    for at in [18_000, 361_000, 721_000, 8_640_000] {
        board.round(offline(at));
        let report = report_of(&board, at);
        assert!(report.alive() && report.feed() && !report.network());
        assert_eq!(report.keepalive(), Keepalive::Accepted);
    }
    assert!(!board.events().iter().any(|e| e.starts_with("reboot")));
}

#[test]
fn a_restored_network_starts_a_fresh_hour_on_the_next_loss() {
    let boot = info(Slot::A, BootReason::Normal, SEQ);
    let mut board = Board::start(&shm("restored"), &boot, &boot_id(1), Round::at(1000));
    let down = |at| Round {
        address: false,
        ..Round::at(at)
    };
    board.round(down(1500));
    board.round(down(360_000));
    assert!(!report_of(&board, 360_000).network());
    board.round(Round::at(360_500));
    assert!(report_of(&board, 360_500).network());
    board.round(down(361_000));
    board.round(down(361_500));
    board.round(down(720_999));
    assert!(!board.events().iter().any(|e| e.starts_with("reboot")));
    board.round(down(721_000));
    let events = board.events();
    assert_eq!(
        events[events.len() - 2..],
        ["sync", "reboot 721000 0x1234567"]
    );
}

#[test]
fn a_router_outage_still_ends_in_one_orderly_reboot_after_an_hour() {
    for (name, errno) in [("outage", 0), ("outage-unfed", 5)] {
        let boot = info(Slot::A, BootReason::Normal, SEQ);
        let mut board = Board::start(&shm(name), &boot, &boot_id(1), Round::at(1000));
        let down = |at| Round {
            address: false,
            keepalive_errno: errno,
            ..Round::at(at)
        };
        board.round(down(1500));
        board.round(down(360_000));
        board.round(down(361_499));
        assert!(!board.events().iter().any(|e| e.starts_with("reboot")));
        board.round(down(361_500));
        let events = board.events();
        assert_eq!(
            events[events.len() - 3..],
            [
                format!("keepalive 361500 {errno}"),
                "sync".into(),
                "reboot 361500 0x1234567".into()
            ]
        );
    }
}

#[test]
fn refused_reboot_waits_another_hour_while_the_watchdog_keeps_feeding() {
    let boot = info(Slot::A, BootReason::Normal, SEQ);
    let mut board = Board::start(&shm("reboot-refused"), &boot, &boot_id(1), Round::at(1000));
    let down = |at| Round {
        address: false,
        faults: "reboot=1",
        ..Round::at(at)
    };
    for at in [1550, 361_549, 361_550, 362_050, 721_549] {
        board.round(down(at));
        let report = report_of(&board, at);
        assert!(report.alive() && report.feed() && !report.network());
        assert_eq!(report.keepalive(), Keepalive::Accepted);
    }
    let attempts = |board: &Board| {
        board
            .events()
            .into_iter()
            .filter(|e| e == "sync" || e.starts_with("reboot "))
            .collect::<Vec<_>>()
    };
    assert_eq!(attempts(&board), ["sync", "reboot 361550 0x1234567"]);
    assert_eq!(
        board
            .log()
            .matches("network recovery reboot failed (errno 1)")
            .count(),
        1
    );
    board.round(down(721_550));
    board.round(down(722_050));
    assert_eq!(attempts(&board).len(), 4);
    board.round(Round::at(722_550));
    board.round(down(723_050));
    board.round(down(1_083_049));
    assert_eq!(attempts(&board).len(), 4);
    board.round(down(1_083_050));
    board.round(down(1_083_550));
    assert_eq!(
        attempts(&board),
        [
            "sync",
            "reboot 361550 0x1234567",
            "sync",
            "reboot 721550 0x1234567",
            "sync",
            "reboot 1083050 0x1234567"
        ]
    );
    assert_eq!(
        board
            .log()
            .matches("network recovery reboot failed (errno 1)")
            .count(),
        3
    );
}

#[test]
fn a_committed_boot_reports_health_but_never_a_confirmation() {
    let fallback = info(Slot::B, BootReason::Fallback, SEQ);
    let mut board = Board::start(&shm("fallback"), &fallback, &boot_id(1), Round::at(1000));
    board.mark_reachable();
    board.round(Round::at(40000));
    let report = report_of(&board, 40000);
    assert!(report.feed() && report.confirmed().is_none() && !report.expired());
    let running = system(&fallback, 1);
    let approval = OperatorApproval {
        boot_id: boot_id(1),
    };
    let mut proof = proof_of(&running);
    proof.health.supervisor = report;
    let now = Instant::now();
    proof.remote = remote_at(&running, now);
    let mut link = HealthyLink::new(&running, now);
    let adopted = txn::adopt_running(&mut store(), &running, &approval, &proof, &mut link, 0);
    assert_eq!(adopted.unwrap().record.active, Slot::B);
    assert_eq!(
        refused(commit_with(
            &system(&trial_boot(), 1),
            report,
            Instant::now()
        )),
        Refusal::Supervisor(SupervisorCheck::Trial)
    );

    board.round(Round {
        keepalive_errno: 5,
        ..Round::at(40500)
    });
    proof.health.supervisor = report_of(&board, 40500);
    assert_eq!(
        refused(txn::adopt_running(
            &mut store(),
            &running,
            &approval,
            &proof,
            &mut HealthyLink::new(&running, Instant::now()),
            0
        )),
        Refusal::Supervisor(SupervisorCheck::KeepaliveFailed)
    );
}

fn change(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "{from}");
    text.replacen(from, to, 1)
}

#[test]
fn every_mismatch_with_the_running_trial_is_refused() {
    use SupervisorCheck as C;
    let running = system(&trial_boot(), 1);
    let good = supervisor_text(&running);
    let after = |text: &str, uptime: &str, later: Duration| {
        let now = Instant::now();
        let report = SupervisorReport::from_parts(text, uptime, now).unwrap();
        commit_with(&running, report, now + later)
    };
    let soon = Duration::ZERO;
    after(&good, "200.01 1.00\n", soon).unwrap();
    after(&good, "215.00 1.00\n", soon).unwrap();
    after(&good, "205.00 1.00\n", Duration::from_secs(10)).unwrap();
    for (uptime, later) in [
        ("215.01 1.00\n", soon),
        ("205.00 1.00\n", Duration::from_millis(10_001)),
        ("4000.00 1.00\n", soon),
    ] {
        assert_eq!(
            refused(after(&good, uptime, later)),
            Refusal::Supervisor(C::Stale)
        );
    }
    for (from, to, want) in [
        ("slot b", "slot a", C::Slot),
        ("deadline 300", "deadline 301", C::Deadline),
        ("commit-deadline 900", "commit-deadline 901", C::Deadline),
        ("commit-deadline 900", "commit-deadline none", C::Deadline),
        ("confirmed 26.10", "confirmed never", C::NotConfirmed),
        ("confirmed 26.10", "confirmed 300.00", C::ConfirmedTooLate),
        ("network 1", "network 0", C::NoNetwork),
        ("failures 0", "failures 1", C::KeepaliveFailedEarlier),
    ] {
        let text = change(&good, from, to);
        let text = if want == C::ConfirmedTooLate {
            let text = change(&text, "checked 200.00", "checked 310.00");
            change(&text, "fed 200.01", "fed 310.01")
        } else {
            text
        };
        let uptime = if want == C::ConfirmedTooLate {
            "311.00 1.00\n"
        } else {
            "201.00 1.00\n"
        };
        assert_eq!(
            refused(after(&text, uptime, soon)),
            Refusal::Supervisor(want),
            "{to}"
        );
    }
    let health = health_from(
        &change(&good, &uuid(&boot_id(1)), &uuid(&boot_id(2))),
        Instant::now(),
    );
    assert_eq!(
        refused(commit_with(&running, health.supervisor, Instant::now())),
        Refusal::HealthFromAnotherBoot
    );
}

#[test]
fn an_incomplete_or_contradictory_report_does_not_parse() {
    let good = supervisor_text(&system(&trial_boot(), 1));
    let parse = |text: &str, uptime: &str| {
        SupervisorReport::from_parts(text, uptime, Instant::now()).map(drop)
    };
    parse(&good, "201.00 1.00\n").unwrap();
    for cut in 0..good.len() {
        assert!(
            matches!(
                parse(&good[..cut], "201.00 1.00\n"),
                Err(SupervisorError::Malformed)
            ),
            "{cut}"
        );
    }
    for line in good.lines() {
        let without = change(&good, &format!("{line}\n"), "");
        let twice = change(&good, &format!("{line}\n"), &format!("{line}\n{line}\n"));
        for text in [without, twice] {
            assert!(matches!(
                parse(&text, "201.00 1.00\n"),
                Err(SupervisorError::Malformed)
            ));
        }
    }
    for (from, to) in [
        ("format 2", "format 1"),
        ("slot b", "slot c"),
        ("trial 1", "trial 2"),
        ("trial 1", "trial 0"),
        ("alive 1", "alive 0"),
        ("alive 1", "alive yes"),
        ("feed 1", "feed 0"),
        ("keepalive ok", "keepalive none"),
        ("keepalive ok", "keepalive failed"),
        ("keepalive ok", "keepalive maybe"),
        ("failures 0", "failures -1"),
        ("failures 0", "failures 4294967296"),
        ("fed 200.01", "fed 199.99"),
        ("fed 200.01", "fed never"),
        ("fed 200.01", "fed 200.1"),
        ("checked 200.00", "checked 0200.00"),
        ("checked 200.00", "checked never"),
        ("deadline 300", "deadline 300.00"),
        ("expired 0", "expired 1"),
        ("commit-deadline 900", "commit-deadline never"),
        ("commit-deadline 900", "commit-deadline 900.00"),
        ("committed never", "committed none"),
        ("committed never", "committed 26.09"),
        ("end\n", "end\r\n"),
    ] {
        assert!(
            matches!(
                parse(&change(&good, from, to), "201.00 1.00\n"),
                Err(SupervisorError::Malformed)
            ),
            "{to}"
        );
    }
    for uptime in ["200.00 1.00\n", "199.00 1.00\n", "10.00 1.00\n"] {
        assert!(matches!(
            parse(&good, uptime),
            Err(SupervisorError::FromTheFuture)
        ));
    }
    for uptime in ["", "201\n", "201.0 1\n", "x.00 1\n"] {
        assert!(matches!(
            parse(&good, uptime),
            Err(SupervisorError::MalformedUptime)
        ));
    }
}

#[test]
fn only_a_regular_file_is_read() {
    let dir = shm("files");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let good = dir.join("good");
    fs::write(&good, supervisor_text(&system(&trial_boot(), 1))).unwrap();
    let uptime = dir.join("uptime");
    fs::write(&uptime, "201.00 1.00\n").unwrap();
    SupervisorReport::read_from(&good, &uptime).unwrap();
    let link = dir.join("link");
    symlink(&good, &link).unwrap();
    for bad in [&link, &dir] {
        assert!(matches!(
            SupervisorReport::read_from(bad, &uptime),
            Err(SupervisorError::Io(..))
        ));
    }
    assert!(matches!(
        SupervisorReport::read_from(&good, &dir.join("none")),
        Err(SupervisorError::Io(..) | SupervisorError::NoReport)
    ));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_kernel_uptime_is_understood() {
    let uptime = fs::read_to_string(bootctl::supervisor::UPTIME_FILE).unwrap();
    let text = supervisor_text(&system(&trial_boot(), 1));
    let outcome = SupervisorReport::from_parts(&text, &uptime, Instant::now());
    assert!(!matches!(outcome, Err(SupervisorError::MalformedUptime)));
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn trial_text(running: &RunningSystem, checked: u64, confirmed: &str) -> String {
    let text = change(
        &supervisor_text(running),
        "checked 200.00",
        &format!("checked {checked}.00"),
    );
    let text = change(&text, "fed 200.01", &format!("fed {checked}.00"));
    change(&text, "confirmed 26.10", &format!("confirmed {confirmed}"))
}

fn reach(checked: u64, confirmed: &str, uptime_ms: u64, elapsed_ms: u64) -> bool {
    let running = system(&trial_boot(), 1);
    let read_at = Instant::now();
    let report = SupervisorReport::from_parts(
        &trial_text(&running, checked, confirmed),
        &format!("{checked}.00 1.00\n"),
        read_at,
    )
    .unwrap();
    report.allows_reach(
        &running,
        Moment {
            monotonic: read_at + Duration::from_millis(elapsed_ms),
            uptime: Duration::from_millis(uptime_ms),
        },
    )
}

#[test]
fn a_fresh_confirmed_trial_report_reaches() {
    assert!(reach(200, "26.10", 200_000, 0));
    assert!(reach(299, "never", 299_990, 990));
    assert!(reach(300, "26.10", 300_000, 0));
    assert!(reach(400, "299.99", 400_000, 0));
    assert!(reach(895, "26.10", 895_000, 0));
    assert!(reach(899, "26.10", 899_990, 990));
}

#[test]
fn reach_stops_at_the_confirmation_and_commit_deadlines() {
    assert!(!reach(300, "never", 300_000, 0));
    assert!(!reach(400, "300.00", 400_000, 0));
    assert!(!reach(900, "26.10", 900_000, 0));
    for (checked, confirmed) in [(299, "never"), (899, "26.10")] {
        assert!(!reach(checked, confirmed, checked * 1000, 1000));
        assert!(!reach(checked, confirmed, (checked + 1) * 1000, 0));
    }
}

#[test]
fn reach_needs_a_recent_report_on_both_clocks() {
    let running = system(&trial_boot(), 1);
    let read_at = Instant::now() + secs(1);
    let report = SupervisorReport::from_parts(
        &trial_text(&running, 200, "26.10"),
        "205.00 1.00\n",
        read_at,
    )
    .unwrap();
    let fresh = |monotonic, uptime| report.allows_reach(&running, Moment { monotonic, uptime });
    let last = read_at + secs(10);
    assert!(fresh(last, secs(215)));
    assert!(!fresh(last + Duration::from_millis(1), secs(205)));
    assert!(!fresh(read_at, secs(215) + Duration::from_millis(1)));
    assert!(!fresh(read_at, secs(204)));
    assert!(!fresh(read_at - secs(1), secs(205)));
}

#[test]
fn a_valid_report_that_does_not_match_a_healthy_running_trial_refuses_reach() {
    let running = system(&trial_boot(), 1);
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("slot", &[("slot b", "slot a")]),
        ("no-network", &[("network 1", "network 0")]),
        (
            "not-alive",
            &[("alive 1", "alive 0"), ("network 1", "network 0")],
        ),
        (
            "keepalive-failed",
            &[
                ("keepalive ok", "keepalive failed"),
                ("keepalive-failures 0", "keepalive-failures 1"),
            ],
        ),
        (
            "not-feeding",
            &[("keepalive ok", "keepalive none"), ("feed 1", "feed 0")],
        ),
        (
            "earlier-failure",
            &[("keepalive-failures 0", "keepalive-failures 1")],
        ),
        ("deadline", &[("deadline 300", "deadline 301")]),
        (
            "commit-deadline",
            &[("commit-deadline 900", "commit-deadline 901")],
        ),
        ("committed", &[("committed never", "committed 26.10")]),
        (
            "expired",
            &[
                ("expired 0", "expired 1"),
                ("feed 1", "feed 0"),
                ("keepalive ok", "keepalive none"),
            ],
        ),
    ];
    for &(name, changes) in cases {
        let read_at = Instant::now();
        let mut text = trial_text(&running, 200, "26.10");
        for &(from, to) in changes {
            text = change(&text, from, to);
        }
        let report = SupervisorReport::from_parts(&text, "200.00 1.00\n", read_at).unwrap();
        let now = Moment {
            monotonic: read_at,
            uptime: secs(200),
        };
        assert!(!report.allows_reach(&running, now), "{name}");
    }
}

#[test]
fn only_a_running_trial_reaches() {
    let read_at = Instant::now();
    let report = SupervisorReport::from_parts(
        &supervisor_text(&system(&trial_boot(), 1)),
        "201.00 1.00\n",
        read_at,
    )
    .unwrap();
    let now = Moment {
        monotonic: read_at,
        uptime: secs(201),
    };
    for reason in BootReason::ALL {
        let seq = if reason == BootReason::NoRecord {
            0
        } else {
            SEQ
        };
        let running = system(&info(Slot::B, reason, seq), 1);
        assert_eq!(
            report.allows_reach(&running, now),
            reason == BootReason::Trial,
            "{}",
            reason.name()
        );
    }
}

#[test]
fn a_report_from_another_boot_does_not_reach() {
    let running = system(&trial_boot(), 1);
    let read_at = Instant::now();
    let text = change(
        &trial_text(&running, 200, "26.10"),
        &uuid(&boot_id(1)),
        &uuid(&boot_id(2)),
    );
    let report = SupervisorReport::from_parts(&text, "200.00 1.00\n", read_at).unwrap();
    let now = Moment {
        monotonic: read_at,
        uptime: secs(200),
    };
    assert!(!report.allows_reach(&running, now));
}

fn failing_slot(x: Slot) -> Device {
    let image = Content::Image {
        build: build(1),
        healthy: true,
    };
    Device::new(&record(SEQ, x, [build(1), build(1)]), [image, image])
}

fn wlan(at: u64, up: bool) -> Round {
    Round {
        address: up,
        ..Round::at(at)
    }
}

fn fallback_boot(dev: &mut Device, x: Slot) -> BootInfo {
    for fail_count in 0..CRASHES {
        let boot = dev.boot(Key::None).boot_info().unwrap();
        let seen = (boot.slot, boot.reason, boot.fail_count);
        assert_eq!(seen, (x, BootReason::Normal, fail_count));
        dev.crash();
    }
    let boot = dev.boot(Key::None).boot_info().unwrap();
    let seen = (boot.slot, boot.reason, boot.fail_count);
    assert_eq!(seen, (x.other(), BootReason::Fallback, CRASHES));
    boot
}

fn fallback_board(dev: &Device, boot: &BootInfo, name: &str, first: Round) -> Board {
    Board::start_changed(&shm(name), boot, &boot_id(dev.boots), first, |dir| {
        let clear = dir.join(CLEAR);
        fs::create_dir_all(clear.parent().unwrap()).unwrap();
        fs::write(clear, "").unwrap();
    })
}

fn reboots(board: &Board) -> Vec<String> {
    board
        .events()
        .into_iter()
        .filter(|e| e.starts_with("reboot "))
        .collect()
}

const CLEARED_AT: u64 = 61_000;

fn clear_file(board: &Board) -> String {
    fs::read_to_string(board.path(CLEAR)).unwrap()
}

fn fallback_loop(x: Slot, network: &[(u64, bool)], reboot_at: u64, cleared: &str) {
    let mut dev = failing_slot(x);
    for cycle in 1..=3 {
        let boot = fallback_boot(&mut dev, x);
        assert_eq!(dev.boots, 4 * cycle);
        let name = format!("fallback-{reboot_at}");
        let mut board = fallback_board(&dev, &boot, &name, Round::at(1000));
        assert_eq!(clear_file(&board), "");
        for &(at, up) in network {
            board.round(wlan(at, up));
            let seen = clear_file(&board);
            assert_eq!(seen, if at >= CLEARED_AT { cleared } else { "" });
            if !seen.is_empty() {
                dev.clear_fail_count();
            }
        }
        board.round(wlan(reboot_at - 1, false));
        assert!(reboots(&board).is_empty());
        board.round(wlan(reboot_at, false));
        assert_eq!(reboots(&board), [format!("reboot {reboot_at} 0x1234567")]);
        assert_eq!(clear_file(&board), cleared);
        dev.reboot_orderly();
    }
    let rec = dev.newest().unwrap();
    assert_eq!((rec.seq, rec.active), (SEQ, x));
}

#[test]
#[ignore = "characterizes the restart loop through the fallback slot of docs/wifi-recovery.md"]
fn a_fallback_boot_that_loses_the_network_restarts_into_the_failing_slot() {
    for x in Slot::ALL {
        fallback_loop(x, &[(1500, false)], 361_500, "");
    }
}

#[test]
#[ignore = "characterizes the restart loop through the fallback slot of docs/wifi-recovery.md"]
fn a_fallback_boot_that_cleared_the_count_still_restarts_into_the_failing_slot() {
    let network = [(61_000, true), (61_500, true), (62_000, false)];
    for x in Slot::ALL {
        fallback_loop(x, &network, 422_000, "1\n");
    }
}

#[test]
#[ignore = "characterizes the restart loop through the fallback slot of docs/wifi-recovery.md"]
fn a_fallback_boot_without_a_network_sample_makes_no_restart_request() {
    for x in Slot::ALL {
        let mut dev = failing_slot(x);
        let boot = fallback_boot(&mut dev, x);
        let mut board = fallback_board(&dev, &boot, "fallback-offline", wlan(1000, false));
        for at in [361_000, 720_000] {
            board.round(wlan(at, false));
            let report = report_of(&board, at);
            assert!(report.alive() && report.feed() && !report.network());
        }
        assert!(reboots(&board).is_empty());
    }
}

#[test]
#[ignore = "characterizes the restart loop through the fallback slot of docs/wifi-recovery.md"]
fn a_fallback_boot_whose_restart_is_refused_stays_and_asks_again_after_an_hour() {
    for x in Slot::ALL {
        let mut dev = failing_slot(x);
        let boot = fallback_boot(&mut dev, x);
        let mut board = fallback_board(&dev, &boot, "fallback-refused", Round::at(1000));
        let down = |at| Round {
            faults: "reboot=1",
            ..wlan(at, false)
        };
        for at in [1500, 361_500, 721_499] {
            board.round(down(at));
        }
        assert_eq!(reboots(&board), ["reboot 361500 0x1234567"]);
        board.round(down(721_500));
        assert_eq!(
            reboots(&board),
            ["reboot 361500 0x1234567", "reboot 721500 0x1234567"]
        );
        assert_eq!(dev.running(), x.other());
    }
}
