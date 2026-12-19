#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::mem::MemStore;
use bootctl::slot::Slot;
use bootctl::supervisor::{SupervisorCheck, SupervisorError, SupervisorReport};
use bootctl::txn::{self, Refusal, TxnError};
use common::board::{Board, Round, eventually};
use common::{
    HealthyLink, boot_id, build, identity, info, proof_of, record, remote_at, running_as,
};

const TRIAL: BootReason = BootReason::Trial;
const EVERY_CLOSED: [&str; 8] = ["", "0", "1", "2", "01", "02", "12", "012"];

fn shm(name: &str) -> PathBuf {
    Path::new("/dev/shm").join(format!("od-faults-{}-{name}", std::process::id()))
}

fn boot() -> BootInfo {
    info(Slot::B, TRIAL, 6)
}

fn with(at: u64, faults: &'static str) -> Round {
    Round {
        faults,
        ..Round::at(at)
    }
}

fn start(name: &str, faults: &'static str, closed: &str) -> Board {
    Board::start_closed(&shm(name), &boot(), &boot_id(1), with(1000, faults), closed)
}

fn report(board: &Board) -> Result<SupervisorReport, SupervisorError> {
    SupervisorReport::read_from(&board.report(), &board.path("proc/uptime"))
}

fn wait_for_report(board: &Board, at: u64) {
    eventually("a report of this round", || {
        report(board).is_ok_and(|r| r.checked() == Duration::from_millis(at * 10))
    });
}

fn fed_every_round(board: &mut Board, rounds: &[u64]) {
    for at in rounds {
        let before = board.keepalives();
        board.round(Round::at(*at));
        assert_eq!(board.keepalives(), before + 1, "{at}");
    }
}

#[test]
fn the_watchdog_never_gets_a_standard_number_even_without_dev_null() {
    for (n, faults) in ["null=2", "null@1=2", "null@2=24", "null@4=2", "null=13"]
        .into_iter()
        .enumerate()
    {
        for closed in EVERY_CLOSED {
            let mut board = start(&format!("null-{n}-{closed}"), faults, closed);
            fed_every_round(&mut board, &[1500, 2000]);
            let supervisor = board.supervisor();
            let open = board.descriptors(&supervisor);
            assert_eq!(
                open.iter().map(|(n, _)| *n).take(3).collect::<Vec<_>>(),
                [0, 1, 2],
                "{faults} {closed}"
            );
            for name in ["watchdog", "kmsg", "proc", "sys"] {
                let target = board.path(name);
                assert!(
                    open.iter().any(|(n, t)| *n > 2 && *t == target),
                    "{faults} {closed} {name} {open:?}"
                );
                assert!(open.iter().all(|(n, t)| *n > 2 || *t != target));
            }
            assert_eq!(board.holds_watchdog(&supervisor), 1);
        }
    }
}

#[test]
fn a_failed_redirection_is_logged_and_costs_nothing_else() {
    for (n, faults) in ["dup2=16", "dup2@1=16", "dup2@2=4", "dup2@3=24"]
        .into_iter()
        .enumerate()
    {
        for closed in EVERY_CLOSED {
            let mut board = start(&format!("dup2-{n}-{closed}"), faults, closed);
            fed_every_round(&mut board, &[1500, 2000]);
            let supervisor = board.supervisor();
            assert_eq!(board.holds_watchdog(&supervisor), 1);
            let open = board.descriptors(&supervisor);
            assert!(
                open.iter()
                    .all(|(n, t)| *n > 2 || *t != board.path("watchdog"))
            );
            assert!(
                board.log().contains(
                    "a standard descriptor still points where it did at the start: errno"
                ),
                "{faults} {closed}"
            );
            wait_for_report(&board, 2000);
        }
    }
}

#[test]
fn without_any_filler_the_supervisor_refuses_to_start_on_closed_descriptors() {
    for closed in &EVERY_CLOSED[1..] {
        let log = Board::start_refused(
            &shm(&format!("unfilled-{closed}")),
            &boot(),
            with(1000, "null=24,root=24"),
            closed,
        );
        assert!(
            log.contains("cannot fill the standard descriptors"),
            "{log}"
        );
    }
    let mut board = start("unfilled-open", "null=24,root=24", "");
    fed_every_round(&mut board, &[1500]);
}

#[test]
fn a_failed_first_fork_ends_the_start() {
    let log = Board::start_refused(&shm("fork-1"), &boot(), with(1000, "fork@1=11"), "");
    assert!(log.contains("fork failed"), "{log}");
}

#[test]
fn without_a_report_writer_the_board_is_fed_and_nothing_commits() {
    let mut open = Vec::new();
    for (name, faults) in [
        ("fork", "fork@2=11"),
        ("pipe", "pipe=24"),
        ("setfl", "setfl=22"),
    ] {
        let mut board = start(name, faults, "");
        board.mark_reachable();
        fed_every_round(&mut board, &[1500, 2000]);
        assert!(board.log().contains("no supervisor report in this boot"));
        assert!(matches!(report(&board), Err(SupervisorError::NoReport)));
        open.push(board.descriptors(&board.supervisor()).len());
    }
    assert_eq!(open[0], open[1]);
    assert_eq!(open[0], open[2], "no end of the pipe stays open");
}

#[test]
fn a_failed_fdopen_leaks_nothing_and_counts_as_not_alive() {
    let mut board = start("fdopen", "-", "");
    board.round(Round::at(20_000));
    let supervisor = board.supervisor();
    let open = board.descriptors(&supervisor);
    let fed = board.keepalives();
    for n in 1..=40 {
        board.round(with(20_000 + n * 500, "fdopen=12"));
    }
    assert_eq!(board.descriptors(&supervisor), open);
    assert_eq!(board.keepalives(), fed + 11, "60 s of tolerance, then none");
    assert!(board.log().contains("not alive too long, not feeding"));
}

#[test]
fn a_process_without_free_descriptors_is_tolerated_for_60_s_and_can_recover() {
    for (rounds, recovers) in [(11, true), (12, false)] {
        let mut board = start(&format!("nofile-{rounds}"), "-", "");
        board.mark_reachable();
        board.round(Round::at(20_000));
        let supervisor = board.supervisor();
        let open = board.descriptors(&supervisor);
        let fed = board.keepalives();
        for n in 1..=rounds {
            board.round(with(20_000 + n * 500, "nofile=24"));
        }
        let at = 20_000 + rounds * 500;
        wait_for_report(&board, at);
        let last = report(&board).unwrap();
        assert!(!last.alive() && !last.network());
        assert_eq!(last.feed(), recovers);
        assert_eq!(board.keepalives(), fed + 11);
        assert_eq!(board.descriptors(&supervisor), open);
        fed_every_round(&mut board, &[at + 500]);
        assert_eq!(board.descriptors(&supervisor), open);
    }
}

#[test]
fn a_short_read_of_the_boot_identity_gives_no_report_and_the_deadline_stays() {
    let mut board = start("short", "read=1", "");
    fed_every_round(&mut board, &[1500, 2000]);
    assert!(board.log().contains("trial boot"));
    assert!(matches!(report(&board), Err(SupervisorError::NoReport)));
    let fed = board.keepalives();
    board.round(Round::at(30_000));
    assert_eq!(board.keepalives(), fed);
}

#[test]
fn a_full_tmpfs_leaves_an_old_whole_report_that_no_longer_commits() {
    let mut board = start("full", "-", "");
    board.mark_reachable();
    board.round(Round::at(1500));
    wait_for_report(&board, 1500);
    fs::write(board.path("full"), "").unwrap();
    fed_every_round(&mut board, &[2000, 2500, 3000, 3500]);
    let running = running_as(&boot(), &boot_id(1), &identity(build(2)));
    let commit = |board: &Board| {
        let rec = record(6, Slot::A, [build(1), build(2)]).encode().unwrap();
        let mut store = MemStore::with_copies(rec.clone(), rec);
        let mut proof = proof_of(&running);
        proof.health.supervisor = report(board).unwrap();
        let now = Instant::now();
        proof.remote = remote_at(&running, now);
        let mut link = HealthyLink::new(&running, now);
        txn::commit_trial(&mut store, &running, &proof, &mut link, 0)
    };
    assert_eq!(report(&board).unwrap().checked(), Duration::from_secs(15));
    assert!(matches!(
        commit(&board),
        Err(TxnError::Refused(Refusal::Supervisor(
            SupervisorCheck::Stale
        )))
    ));
    fs::remove_file(board.path("full")).unwrap();
    board.round(Round::at(4000));
    wait_for_report(&board, 4000);
    assert!(!board.report().with_extension("new").exists());
    commit(&board).unwrap();
}

#[test]
fn the_log_names_a_timeout_only_when_the_driver_told_one() {
    for (n, (faults, want)) in [
        ("-", "timeout 30 s\n"),
        (
            "settimeout=22",
            "timeout 31 s, the driver refused to set 30 s\n",
        ),
        (
            "settimeout=22,gettimeout=25",
            "timeout unknown, the driver neither set 30 s nor told its own: errno 25\n",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let board = start(&format!("timeout-{n}"), faults, "");
        let log = board.log();
        let lines: Vec<_> = log
            .lines()
            .filter(|l| l.starts_with("opendot-watchdogd: timeout"))
            .collect();
        assert_eq!(lines, [format!("opendot-watchdogd: {}", want.trim_end())]);
    }
}
