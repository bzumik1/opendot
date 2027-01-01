mod simple_common;

use simple_common::*;
use std::fs;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn until(what: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !what() {
        assert!(Instant::now() < end, "waited too long");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn loaded(engine: &SimpleEngine) {
    until(|| view(engine).release.state == ReleaseState::Ready);
}

fn changed_file(phase: Phase, role: &str) {
    let bench = Bench::at(phase);
    if phase == Phase::Connect {
        bench.world().running = None;
    }
    let engine = bench.engine();
    loaded(&engine);
    let path = bench.session.join("release").join(role);
    let mut data = fs::read(&path).unwrap();
    let last = data.len() - 1;
    data[last] ^= 1;
    fs::write(&path, data).unwrap();
    let before: Vec<Vec<u8>> = VOLUMES.iter().map(|name| bench.volume(name)).collect();
    assert_eq!(code(go(&engine, Go::Retry)), "E_HASH");
    let after: Vec<Vec<u8>> = VOLUMES.iter().map(|name| bench.volume(name)).collect();
    assert!(before == after, "a volume changed");
    assert!(bench.journal().write.is_none());
    let sent = bench.sent();
    for word in ["flash write", "flash write-pair", "image", "uboot_a.fit"] {
        assert!(!sent.contains(word), "{word} was sent");
    }
}

#[test]
fn a_changed_ram_uboot_is_not_sent() {
    changed_file(Phase::Connect, "ram-uboot");
}

#[test]
fn a_changed_flasher_is_not_started() {
    changed_file(Phase::Connect, "flasher");
}

#[test]
fn a_changed_system_is_not_written() {
    changed_file(Phase::SystemB, "system-cannoli-base.sqfs");
}

#[test]
fn a_changed_boot_image_is_not_written() {
    changed_file(Phase::BootB, "cannoli-612.itb");
}

#[test]
fn a_changed_system_gives_no_record() {
    changed_file(Phase::Record1, "system-cannoli-base.sqfs");
}

#[test]
fn a_changed_first_uboot_is_not_written() {
    changed_file(Phase::Pair, "uboot_a");
}

#[test]
fn a_changed_second_uboot_is_not_written() {
    changed_file(Phase::Pair, "uboot_b");
}

fn off_the_cable() -> Bench {
    let bench = Bench::at(Phase::Connect);
    bench.world().running = None;
    bench.edit_journal(|state| state.dump = 0);
    bench.clock.hands_off.store(true, Ordering::SeqCst);
    bench
}

fn asks_to_unplug(engine: &SimpleEngine) -> bool {
    view(engine)
        .plug
        .is_some_and(|plug| plug.phase == PlugPhase::Unplug)
}

fn press(engine: &SimpleEngine, rev: u64) -> bool {
    engine.nudge(&Action::Simple {
        rev,
        run: Go::Unplugged { sure: false },
    })
}

#[test]
fn the_power_is_waited_for_until_the_person_says_it_is_cut() {
    let bench = off_the_cable();
    let engine = bench.engine();
    bench.world().stays = true;
    std::thread::scope(|scope| {
        let action = scope.spawn(|| go(&engine, Go::Retry));
        until(|| asks_to_unplug(&engine));
        let rev = view(&engine).rev;
        assert!(!press(&engine, rev + 1));
        assert!(press(&engine, rev));
        std::thread::sleep(Duration::from_millis(300));
        assert!(asks_to_unplug(&engine), "went on while the Echo is there");
        assert_eq!(bench.world().bl2_calls, 0);
        bench.world().stays = false;
        action.join().unwrap().unwrap();
    });
    assert_eq!(view(&engine).screen, Screen::Backup);
    assert!(!press(&engine, view(&engine).rev));
}

#[test]
fn without_a_press_nothing_happens_and_the_stop_counts_as_one() {
    let bench = off_the_cable();
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_POWER");
    assert_eq!(stopped(&engine), ("E_POWER".into(), ProblemKind::Plug));
    assert_eq!(bench.world().bl2_calls, 0);
    assert!(*bench.clock.offset.lock().unwrap() >= Duration::from_secs(600));
    go(&engine, Go::Unplugged { sure: false }).unwrap();
    assert_eq!(view(&engine).screen, Screen::Backup);
    assert_eq!(bench.world().bl2_calls, 1);
}

#[test]
fn the_key_can_be_read_while_the_last_check_runs() {
    let bench = Bench::at(Phase::Cycle4);
    bench.world().slow_return = true;
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    assert_eq!(view(&engine).screen, Screen::Done);
    let seen = bench.clock.revealed.lock().unwrap().take();
    let secret = seen.expect("nothing was asked").unwrap().unwrap();
    assert_eq!(secret, engine.act(Action::Reveal).unwrap().unwrap());
}

#[test]
fn a_failed_download_can_be_tried_again() {
    let bench = Bench::new();
    bench.server.offline.store(true, Ordering::SeqCst);
    let engine = bench.engine();
    until(|| view(&engine).release.state == ReleaseState::Refused);
    let said = |engine: &SimpleEngine, words: &str| {
        view(engine).details.iter().any(|line| line.contains(words))
    };
    assert!(said(&engine, "could not be downloaded"));
    assert!(!said(&engine, "did not pass the check"));
    bench.server.offline.store(false, Ordering::SeqCst);
    go(&engine, Go::Retry).unwrap();
    loaded(&engine);
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    to_backup(&engine);
}

#[test]
fn a_release_that_fails_the_check_says_so() {
    let bench = Bench::new();
    *bench.server.files.lock().unwrap() = release_files(&bench.base, 3, 6);
    let engine = bench.engine();
    until(|| view(&engine).release.state == ReleaseState::Refused);
    let details = view(&engine).details;
    assert!(
        details
            .iter()
            .any(|line| line.contains("did not pass the check")),
        "{details:?}"
    );
}

fn started_the_factory_system_again(second: SecondState) -> (Bench, Screen) {
    let bench = if second == SecondState::Done {
        let bench = Bench::at(Phase::Second);
        let engine = bench.engine();
        go(
            &engine,
            Go::Second {
                disk: "stick".into(),
            },
        )
        .unwrap();
        bench.kill(Phase::Open);
        install_form(&engine).unwrap_err();
        bench
    } else {
        Bench::at(Phase::Cycle2)
    };
    assert_eq!(bench.journal().second.state, second);
    bench.world().running = None;
    bench.change_volume("cache", b"used by the original software");
    bench.edit_journal(|state| state.nand_start = true);
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    let screen = view(&engine).screen;
    assert_eq!(bench.journal().dump, 2);
    bench.nothing_written();
    (bench, screen)
}

#[test]
fn a_done_second_copy_is_offered_again_after_a_new_dump() {
    let (bench, screen) = started_the_factory_system_again(SecondState::Done);
    assert_eq!(screen, Screen::Second);
    assert_eq!(bench.journal().second.state, SecondState::None);
}

#[test]
fn a_declined_second_copy_is_offered_again_after_a_new_dump() {
    let (bench, screen) = started_the_factory_system_again(SecondState::Declined);
    assert_eq!(screen, Screen::Second);
    assert_eq!(bench.journal().second.state, SecondState::None);
}

#[test]
fn an_unknown_software_stays_a_stop_and_is_read_again() {
    let bench = Bench::new();
    let engine = bench.engine();
    to_backup(&engine);
    bench.change_volume("tee1", &[0; 64]);
    assert_eq!(code(go(&engine, Go::Backup)), "E_DEVICE");
    let checks = view(&engine).problem.unwrap().checks;
    assert!(!checks.is_empty());
    drop(engine);
    let engine = bench.engine();
    assert_eq!(stopped(&engine), ("E_DEVICE".into(), ProblemKind::Help));
    assert_eq!(view(&engine).problem.unwrap().checks, checks);
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    let journal = bench.journal();
    assert_eq!((journal.phase, journal.dump), (Phase::Read, 2));
    bench.nothing_written();
}
