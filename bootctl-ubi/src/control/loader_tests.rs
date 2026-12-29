use std::cell::RefCell;
use std::io::{self, BufReader};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use bootctl::Slot;
use bootctl::bl2::{Bl2Record, Phase, READ_LEN, RECORD_AT, RESERVES, select};
use bootctl::identity::{hex, unhex};
use bootctl::uboot_bundle::sample::{bl2, sign};
use bootctl::uboot_bundle::{Manifest, READY, receipt};
use bootctl::uboot_fit::sample::{image, with_os};
use bootctl::uboot_fit::{Fit, LEB, SIZE, Stamp};
use bootctl::uboot_ota::{BL2_COPIES, Flash, Guard, Held, Statement, TRIAL_LIMIT};

use super::tests::{Bench, ID, approver, controller, device, list, trial, with_loaders};
use crate::control::wire::Request;
use crate::uboot::receive;

struct Build {
    manifest: Manifest,
    signed: Vec<u8>,
    b: Vec<u8>,
    a: Vec<u8>,
}

fn build(n: u8) -> &'static Build {
    static BUILDS: [OnceLock<Build>; 3] = [const { OnceLock::new() }; 3];
    BUILDS[usize::from(n)].get_or_init(|| {
        let b = image(Slot::B, u32::from(n) + 1, "2026.10", n, b"key");
        let manifest = Manifest::describe(&b, vec![bl2()]).unwrap();
        Build {
            signed: sign(&approver(), &manifest),
            a: Fit::open(&b).unwrap().variant(&b, Slot::A).unwrap(),
            manifest,
            b,
        }
    })
}

pub(super) struct Board {
    loaders: [Vec<u8>; 2],
    misc: Vec<u8>,
    reserves: [Vec<u8>; RESERVES],
    guard: Guard,
    running: [u8; 32],
    committed: bool,
    misc_fails: bool,
    misc_unsure: bool,
    reserves_fail: bool,
    writes: usize,
}

pub(super) struct Chip(pub(super) Rc<RefCell<Board>>);

fn blank() -> Vec<u8> {
    vec![0xff; 4096]
}

impl Board {
    fn new() -> Rc<RefCell<Board>> {
        let first = build(0);
        let mut misc = vec![7; LEB];
        misc[RECORD_AT..READ_LEN].copy_from_slice(&[0, 0x41, 0x42, 0x42, 1, 0x8f, 0x3e, 0]);
        let mut board = Board {
            loaders: [first.a.clone(), first.b.clone()],
            misc,
            reserves: std::array::from_fn(|_| blank()),
            guard: Guard::None("not-attached".into()),
            running: [0; 32],
            committed: true,
            misc_fails: false,
            misc_unsure: false,
            reserves_fail: false,
            writes: 0,
        };
        board.boot(None);
        Rc::new(RefCell::new(board))
    }

    fn matches(&self, slot: Slot) -> bool {
        Stamp::find(&self.loaders[usize::from(slot.index())])
            .is_ok_and(|stamp| stamp.id == self.running)
    }

    fn boot(&mut self, dead: Option<[u8; 32]>) {
        for _ in 0..4 {
            let reserves = std::array::from_fn(|i| Some(&self.reserves[i][..]));
            let found = select(Some(&self.misc), reserves);
            if let Some(record) = found.writes {
                self.reserves[0].fill(0);
                self.reserves[0][RECORD_AT..READ_LEN].copy_from_slice(&record.encode());
            }
            let slot = found.booted;
            let id = Stamp::find(&self.loaders[usize::from(slot.index())])
                .unwrap()
                .id;
            if Some(id) == dead {
                continue;
            }
            self.running = id;
            let record = Bl2Record::strict(&self.misc).unwrap();
            let top = record.top();
            self.guard = match (record.phase(), self.matches(top)) {
                (Phase::Armed { .. }, true) => Guard::Trial(top),
                (Phase::Armed { .. }, false) => Guard::Failed(top),
                (_, true) => Guard::Stable {
                    slot: top,
                    erased: false,
                },
                _ => Guard::None("top-not-running".into()),
            };
            return;
        }
        panic!("no loader starts");
    }
}

impl Flash for Chip {
    fn guard(&mut self) -> io::Result<String> {
        Ok(format!("{}\n", self.0.borrow().guard))
    }

    fn running(&mut self) -> io::Result<Option<[u8; 32]>> {
        Ok(Some(self.0.borrow().running))
    }

    fn os_committed(&mut self) -> io::Result<bool> {
        Ok(self.0.borrow().committed)
    }

    fn loader(&mut self, slot: Slot) -> io::Result<Vec<u8>> {
        Ok(self.0.borrow().loaders[usize::from(slot.index())].clone())
    }

    fn erase(&mut self, slot: Slot, leb: usize) -> io::Result<()> {
        self.put(slot, leb, &vec![0xff; LEB])
    }

    fn put(&mut self, slot: Slot, leb: usize, data: &[u8]) -> io::Result<()> {
        let mut board = self.0.borrow_mut();
        assert!(matches!(&board.guard, Guard::Stable { slot: top, .. } if *top != slot));
        board.writes += 1;
        board.loaders[usize::from(slot.index())][leb * LEB..(leb + 1) * LEB].copy_from_slice(data);
        Ok(())
    }

    fn misc(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.borrow().misc.clone())
    }

    fn put_misc(&mut self, leb: &[u8]) -> io::Result<()> {
        let mut board = self.0.borrow_mut();
        if board.misc_fails {
            return Err(io::Error::other("misc"));
        }
        let new = Bl2Record::strict(leb).unwrap();
        let top = new.top();
        board.guard = match (new.phase(), board.guard.clone()) {
            (Phase::Armed { .. }, Guard::Stable { erased: true, .. }) => Guard::Armed(top),
            (_, Guard::Trial(slot)) if slot != top => Guard::Repaired {
                slot: top,
                erased: false,
            },
            (_, Guard::Armed(_) | Guard::Failed(_) | Guard::Trial(_)) => Guard::Stable {
                slot: top,
                erased: false,
            },
            (_, guard) => panic!("misc written in {guard}"),
        };
        board.misc = leb.to_vec();
        if board.misc_unsure {
            return Err(io::Error::other("flush"));
        }
        Ok(())
    }

    fn reserve(&mut self, index: usize) -> io::Result<Vec<u8>> {
        Ok(self.0.borrow().reserves[index].clone())
    }

    fn erase_reserves(&mut self) -> io::Result<()> {
        let mut board = self.0.borrow_mut();
        if board.reserves_fail {
            return Err(io::Error::other("reserve"));
        }
        board.reserves = std::array::from_fn(|_| blank());
        match &mut board.guard {
            Guard::Stable { erased, .. } | Guard::Repaired { erased, .. } => *erased = true,
            guard => panic!("reserves erased in {guard}"),
        }
        Ok(())
    }

    fn bl2(&mut self, _: u32) -> io::Result<[[u8; 32]; BL2_COPIES]> {
        Ok([bl2().sha256; BL2_COPIES])
    }

    fn coprocessors_match(&mut self) -> io::Result<bool> {
        Ok(true)
    }
}

const NONCE: [u8; 32] = [4; 32];

fn daemon(name: &str, board: &Rc<RefCell<Board>>) -> Bench {
    let held = Some(list(5, &[1, 2]));
    with_loaders(
        &format!("loader-{name}"),
        "normal",
        held,
        Some(board.clone()),
    )
}

fn stage(board: &Rc<RefCell<Board>>, n: u8) {
    let next = build(n);
    let input = [&next.signed[..], &next.b].concat();
    let mut output = Vec::new();
    receive(
        &mut Chip(board.clone()),
        &approver().verifying_key(),
        &mut BufReader::new(&input[..]),
        &mut output,
    )
    .unwrap();
    let want = [READY, receipt(&next.manifest.b.sha256).as_bytes()].concat();
    assert_eq!(output, want);
}

fn try_loader(slot: Slot, n: u8) -> Request {
    Request::LoaderTry {
        from: ID,
        slot,
        manifest: build(n).signed.clone(),
    }
}

fn statement(bench: &mut Bench) -> Statement {
    let reply = bench.ask(Request::LoaderStatement(NONCE), &[]);
    let raw = reply
        .strip_prefix("ok ")
        .unwrap_or_else(|| panic!("{reply}"));
    let raw = raw.trim_end().as_bytes().as_chunks::<2>().0;
    let signed: Vec<u8> = raw
        .iter()
        .map(|pair| unhex::<1>(std::str::from_utf8(pair).unwrap()).unwrap()[0])
        .collect();
    Statement::open(&device().verifying_key(), &NONCE, &signed).unwrap()
}

fn confirm(bench: &mut Bench) -> String {
    let signature = statement(bench).confirm(&controller());
    bench.ask(Request::LoaderConfirm(signature), &[])
}

fn guard(board: &Rc<RefCell<Board>>) -> String {
    board.borrow().guard.to_string()
}

#[test]
fn an_update_goes_from_the_bundle_to_a_commit_and_back_into_slot_a() {
    let board = Board::new();
    stage(&board, 1);
    let mut b = daemon("whole", &board);
    assert_eq!(b.ask(try_loader(Slot::B, 1), &[]), "ok\n");
    assert_eq!(*b.log.restarts.borrow(), ["normal"]);
    assert!(b.daemon.restarting());
    assert_eq!(guard(&board), "armed b");
    board.borrow_mut().boot(None);
    assert_eq!(guard(&board), "trial b");
    let mut b = daemon("whole", &board);
    b.daemon.tick();
    let seen = statement(&mut b);
    assert_eq!(seen.boot_id, ID);
    assert_eq!(seen.status.guard, Guard::Trial(Slot::B));
    assert!(
        matches!(seen.status.held(Slot::B), Held::Loader { id, .. } if *id == build(1).manifest.b.id)
    );
    for request in [
        trial(Slot::B, 5, 2, false),
        try_loader(Slot::B, 1),
        try_loader(Slot::A, 1),
    ] {
        assert!(b.ask(request, &[]).starts_with("refused "));
    }
    assert_eq!(
        b.ask(Request::LoaderConfirm([1; 64]), &[]),
        "refused bad-signature\n"
    );
    assert_eq!(confirm(&mut b), "ok\n");
    assert_eq!(guard(&board), "stable b erased");
    b.log.uptime.set(TRIAL_LIMIT * 2);
    b.daemon.tick();
    assert!(b.log.restarts.borrow().is_empty());
    board.borrow_mut().boot(None);
    let mut b = daemon("whole", &board);
    b.daemon.tick();
    assert!(board.borrow().loaders[0] == build(0).a);
    assert_eq!(b.ask(try_loader(Slot::A, 1), &[]), "ok\n");
    assert!(board.borrow().loaders[0] == build(1).a);
    board.borrow_mut().boot(None);
    assert_eq!(guard(&board), "trial a");
    let mut b = daemon("whole", &board);
    assert_eq!(confirm(&mut b), "ok\n");
    board.borrow_mut().boot(None);
    assert_eq!(guard(&board), "stable a");
}

#[test]
fn installed_loaders_that_name_u_boot_as_their_os_are_replaced() {
    let board = Board::new();
    for loader in &mut board.borrow_mut().loaders {
        *loader = with_os(loader, b"u-boot\0");
    }
    let old = board.borrow().loaders.clone();
    let mut a = daemon("os", &board);
    let seen = statement(&mut a);
    let same = [(Slot::A, &build(0).a), (Slot::B, &build(0).b)];
    for ((slot, image), old) in same.into_iter().zip(&old) {
        assert!(old != image);
        let want = Stamp::find(image).unwrap().id;
        assert_eq!(*seen.status.held(slot), Held::of(slot, old));
        assert!(matches!(seen.status.held(slot), Held::Loader { id, .. } if *id == want));
    }
    stage(&board, 1);
    for (slot, new) in [(Slot::B, &build(1).b), (Slot::A, &build(1).a)] {
        let mut bench = daemon("os", &board);
        assert_eq!(bench.ask(try_loader(slot, 1), &[]), "ok\n");
        assert!(board.borrow().loaders[usize::from(slot.index())] == *new);
        board.borrow_mut().boot(None);
        assert_eq!(guard(&board), format!("trial {slot}"));
        let mut bench = daemon("os", &board);
        assert_eq!(confirm(&mut bench), "ok\n");
        board.borrow_mut().boot(None);
        assert_eq!(guard(&board), format!("stable {slot}"));
    }
}

#[test]
fn a_dead_loader_is_rejected_once_and_leaves_the_running_one_committed() {
    let board = Board::new();
    stage(&board, 1);
    let mut b = daemon("dead", &board);
    assert_eq!(b.ask(try_loader(Slot::B, 1), &[]), "ok\n");
    board.borrow_mut().boot(Some(build(1).manifest.b.id));
    assert_eq!(guard(&board), "failed b");
    let mut b = daemon("dead", &board);
    b.daemon.tick();
    assert_eq!(guard(&board), "stable a erased");
    assert!(b.log.restarts.borrow().is_empty());
    assert!(!b.daemon.pending());
    assert!(!matches!(
        statement(&mut b).status.held(Slot::B),
        Held::Nothing
    ));
    assert!(board.borrow().reserves.iter().all(|r| *r == blank()));
}

#[test]
fn an_unconfirmed_trial_ends_before_the_kernel_timer() {
    let board = Board::new();
    stage(&board, 1);
    let mut b = daemon("late", &board);
    assert_eq!(b.ask(try_loader(Slot::B, 1), &[]), "ok\n");
    board.borrow_mut().boot(None);
    let mut b = daemon("late", &board);
    b.daemon.tick();
    b.log.uptime.set(TRIAL_LIMIT - Duration::from_secs(1));
    b.daemon.tick();
    assert_eq!(guard(&board), "trial b");
    b.log.uptime.set(TRIAL_LIMIT);
    b.log.no_restart.set(true);
    b.daemon.tick();
    assert_eq!(guard(&board), "repaired a erased");
    assert!(!b.daemon.restarting());
    b.log.no_restart.set(false);
    b.log.ahead.set(Duration::from_secs(30));
    b.daemon.tick();
    assert!(b.daemon.restarting());
    assert_eq!(*b.log.restarts.borrow(), ["normal"]);
    board.borrow_mut().boot(None);
    assert_eq!(guard(&board), "stable a");
}

#[test]
fn a_misc_error_at_the_deadline_is_retried() {
    let board = Board::new();
    stage(&board, 1);
    assert_eq!(
        daemon("stuck", &board).ask(try_loader(Slot::B, 1), &[]),
        "ok\n"
    );
    board.borrow_mut().boot(None);
    let mut b = daemon("stuck", &board);
    b.daemon.tick();
    board.borrow_mut().misc_fails = true;
    b.log.uptime.set(TRIAL_LIMIT);
    b.daemon.tick();
    assert_eq!(guard(&board), "trial b");
    board.borrow_mut().misc_fails = false;
    b.daemon.tick();
    assert_eq!(guard(&board), "trial b");
    b.log.ahead.set(Duration::from_secs(6));
    b.daemon.tick();
    assert_eq!(guard(&board), "repaired a erased");
    assert!(b.daemon.restarting());
}

#[test]
fn a_commit_with_an_unsure_answer_is_not_taken_back() {
    let board = Board::new();
    stage(&board, 1);
    assert_eq!(
        daemon("unsure", &board).ask(try_loader(Slot::B, 1), &[]),
        "ok\n"
    );
    board.borrow_mut().boot(None);
    let mut b = daemon("unsure", &board);
    b.daemon.tick();
    board.borrow_mut().misc_unsure = true;
    let reply = confirm(&mut b);
    assert!(reply.starts_with("uncertain "), "{reply}");
    board.borrow_mut().misc_unsure = false;
    assert_eq!(guard(&board), "stable b");
    b.log.uptime.set(TRIAL_LIMIT * 2);
    b.daemon.tick();
    assert_eq!(guard(&board), "stable b");
    assert!(!b.daemon.pending() && !b.daemon.restarting());
}

#[test]
fn a_daemon_that_starts_after_a_repair_restarts_the_device() {
    let board = Board::new();
    stage(&board, 1);
    assert_eq!(
        daemon("resumed", &board).ask(try_loader(Slot::B, 1), &[]),
        "ok\n"
    );
    board.borrow_mut().boot(None);
    board.borrow_mut().misc[RECORD_AT + 5..READ_LEN - 1].copy_from_slice(&[0x8f, 0x0e]);
    board.borrow_mut().guard = Guard::Repaired {
        slot: Slot::A,
        erased: false,
    };
    let mut b = daemon("resumed", &board);
    b.daemon.tick();
    assert!(b.daemon.restarting());
    board.borrow_mut().boot(None);
    assert_eq!(guard(&board), "stable a");
}

#[test]
fn a_restart_that_does_not_start_takes_the_arming_back() {
    let board = Board::new();
    stage(&board, 1);
    let mut b = daemon("noreboot", &board);
    b.log.no_restart.set(true);
    assert_eq!(
        b.ask(try_loader(Slot::B, 1), &[]),
        "refused restart-not-started\n"
    );
    assert_eq!(guard(&board), "stable a erased");
    assert!(!b.daemon.restarting() && !b.daemon.pending());
}

#[test]
fn a_daemon_that_finds_an_armed_record_takes_it_back() {
    let board = Board::new();
    stage(&board, 1);
    assert_eq!(
        daemon("armed", &board).ask(try_loader(Slot::B, 1), &[]),
        "ok\n"
    );
    let mut b = daemon("armed", &board);
    b.daemon.tick();
    assert_eq!(guard(&board), "stable a erased");
}

#[test]
fn a_failed_trial_of_slot_a_is_derived_again() {
    let board = Board::new();
    stage(&board, 1);
    assert_eq!(
        daemon("sync", &board).ask(try_loader(Slot::B, 1), &[]),
        "ok\n"
    );
    board.borrow_mut().boot(None);
    assert_eq!(confirm(&mut daemon("sync", &board)), "ok\n");
    board.borrow_mut().boot(None);
    let other = daemon("sync", &board).ask(try_loader(Slot::A, 2), &[]);
    assert_eq!(other, "refused another-running-build\n");
    assert_eq!(
        daemon("sync", &board).ask(try_loader(Slot::A, 1), &[]),
        "ok\n"
    );
    board.borrow_mut().boot(Some(build(1).manifest.a.id));
    assert_eq!(guard(&board), "failed a");
    board.borrow_mut().loaders[0][5000] ^= 1;
    let mut b = daemon("sync", &board);
    b.daemon.tick();
    assert_eq!(guard(&board), "stable b erased");
    assert!(board.borrow().loaders[0] == build(1).a);
    let writes = board.borrow().writes;
    b.daemon.tick();
    statement(&mut b);
    assert_eq!(board.borrow().writes, writes);
}

#[test]
fn a_loader_update_needs_a_committed_system_and_a_signed_manifest() {
    let board = Board::new();
    stage(&board, 1);
    let mut b = daemon("gates", &board);
    let mut forged = build(1).signed.clone();
    let last = forged.len() - 2;
    forged[last] = if forged[last] == b'0' { b'1' } else { b'0' };
    let request = |from, manifest| Request::LoaderTry {
        from,
        slot: Slot::B,
        manifest,
    };
    assert!(
        b.ask(request(ID, forged), &[])
            .starts_with("refused bundle-")
    );
    assert_eq!(
        b.ask(request([1; 16], build(1).signed.clone()), &[]),
        "refused another-boot\n"
    );
    assert_eq!(
        b.ask(try_loader(Slot::B, 2), &[]),
        "refused loader-not-staged\n"
    );
    assert_eq!(b.ask(try_loader(Slot::A, 1), &[]), "refused wrong-slot\n");
    board.borrow_mut().committed = false;
    assert_eq!(
        b.ask(try_loader(Slot::B, 1), &[]),
        "refused os-not-committed\n"
    );
    board.borrow_mut().committed = true;
    board.borrow_mut().reserves_fail = true;
    assert!(
        b.ask(try_loader(Slot::B, 1), &[])
            .starts_with("refused reserves-not-erased")
    );
    assert_eq!(guard(&board), "stable a");
    assert!(b.log.restarts.borrow().is_empty());
}

#[test]
fn a_bundle_is_read_exactly() {
    let next = build(1);
    let whole = [&next.signed[..], &next.b].concat();
    let long = [&whole[..], b"x"].concat();
    let other = [&next.signed[..], &build(2).b].concat();
    let endless = [&next.signed[..40], &vec![b'a'; SIZE]].concat();
    for (input, ready) in [
        (&whole[..whole.len() - 1], true),
        (&long, true),
        (&other, true),
        (&endless, false),
        (&next.signed[..next.signed.len() - 1], false),
        (b"", false),
    ] {
        let board = Board::new();
        let mut output = Vec::new();
        let result = receive(
            &mut Chip(board.clone()),
            &approver().verifying_key(),
            &mut BufReader::new(input),
            &mut output,
        );
        assert!(result.is_err());
        assert_eq!(output, if ready { READY } else { b"" });
        assert_eq!(board.borrow().writes, 0);
        assert!(board.borrow().loaders[1] == build(0).b, "{}", hex(&output));
    }
}

#[test]
fn a_kernel_without_the_loader_guard_has_no_loader_updates() {
    let mut b = with_loaders("loader-none", "normal", Some(list(5, &[1, 2])), None);
    b.daemon.tick();
    assert!(!b.daemon.pending());
    for request in [Request::LoaderStatement(NONCE), try_loader(Slot::B, 1)] {
        assert_eq!(b.ask(request, &[]), "refused uboot-updates-unsupported\n");
    }
    assert_eq!(b.ask(trial(Slot::B, 5, 2, false), &[]), "ok\n");
}
