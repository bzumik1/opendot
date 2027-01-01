mod simple_common;

use opendot_flasher::core::bytes::sha;
use simple_common::*;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;

fn killed_after_every_save(
    bench: &Bench,
    done: impl Fn(&Bench, &SimpleEngine) -> bool,
    act: impl Fn(&SimpleEngine),
) {
    *bench.every.lock().unwrap() = Some(["a stop".to_owned()].into());
    let kills = || bench.every.lock().unwrap().as_ref().unwrap().len();
    let mut engine = bench.engine();
    for _ in 0..200 {
        if done(bench, &engine) {
            return;
        }
        let before = kills();
        act(&engine);
        if kills() != before {
            drop(engine);
            bench.back_to_the_save();
            engine = bench.engine();
        }
    }
    panic!("no end: {:?}", view(&engine));
}

fn forward(bench: Bench, target: Phase) {
    killed_after_every_save(
        &bench,
        |bench, engine| bench.journal().phase >= target && view(engine).screen != Screen::Working,
        step,
    );
}

#[test]
fn every_save_up_to_the_form() {
    let bench = Bench::new();
    forward(bench, Phase::Form);
}

#[test]
fn every_save_of_the_first_writes() {
    forward(Bench::at(Phase::Form), Phase::SystemA);
}

#[test]
fn every_save_of_the_second_slot_and_the_restart_into_uboot() {
    forward(Bench::at(Phase::SystemA), Phase::Reopen);
}

#[test]
fn every_save_of_the_pair_to_the_end() {
    let bench = Bench::at(Phase::Reopen);
    let installed = |bench: &Bench, engine: &SimpleEngine| {
        let done = view(engine).screen == Screen::Done;
        if done {
            bench.is_installed();
            assert!(bench.world().tried <= 1);
        }
        done
    };
    killed_after_every_save(&bench, installed, step);
}

#[test]
fn every_save_of_the_way_back() {
    let bench = Bench::at(Phase::Done);
    let back = |bench: &Bench, engine: &SimpleEngine| {
        let restored = view(engine).screen == Screen::Restored;
        if restored {
            bench.is_factory();
        }
        restored
    };
    let act = |engine: &SimpleEngine| {
        let _ = match view(engine).screen {
            Screen::Done => restore(engine),
            Screen::Restore => go(engine, Go::Restore { sure: true }),
            _ if view(engine).restoring => follow(engine),
            _ => restore(engine),
        };
    };
    killed_after_every_save(&bench, back, act);
}

#[test]
fn every_save_with_a_second_copy() {
    let bench = Bench::at(Phase::Second);
    let copied = |bench: &Bench, _: &SimpleEngine| bench.journal().phase >= Phase::Open;
    let act = |engine: &SimpleEngine| {
        if view(engine).screen == Screen::Second {
            let _ = go(
                engine,
                Go::Second {
                    disk: "stick".into(),
                },
            );
        } else {
            step(engine);
        }
    };
    killed_after_every_save(&bench, copied, act);
    assert_eq!(format!("{:?}", bench.journal().second.state), "Done");
}

fn backup_is_whole(bench: &Bench, state: &Journal) {
    let read = |name: &str| fs::read(bench.session.join(name)).unwrap();
    let manifest = read(&format!("dump-{}/backup/manifest.json", state.dump));
    assert_eq!(state.dump_sum, Some(sha(&manifest)));
    assert_eq!(state.factory_list, Some(sha(&read("factory/SHA256SUMS"))));
    for name in VOLUMES {
        let file = read(&format!("factory/{name}.bin"));
        assert_eq!(state.volumes.get(name), Some(&sha(&file)), "{name}");
    }
}

fn every_save_after_a_missed_window(change: Option<&str>) -> BTreeSet<(u32, bool)> {
    let bench = Bench::at(Phase::Cycle2);
    bench.world().running = None;
    if let Some(name) = change {
        bench.change_volume(name, b"used by the original software");
    }
    bench.started_normally();
    bench.edit_journal(|state| state.nand_start = true);
    let first = bench.journal();
    let seen = RefCell::new(BTreeSet::new());
    let checked = |bench: &Bench, engine: &SimpleEngine| {
        let now = bench.journal();
        assert!(now.cold_starts.starts_with(&first.cold_starts));
        if now.dump == first.dump {
            assert_eq!(now.dump_sum, first.dump_sum);
            assert_eq!(now.volumes, first.volumes);
            assert_eq!(now.acceptance, first.acceptance);
            assert_eq!(
                now.nand_start,
                now.phase == Phase::Cycle2,
                "{:?}",
                now.phase
            );
        } else {
            assert_eq!(now.dump, first.dump + 1);
            assert!(change.is_some() && now.acceptance != first.acceptance);
        }
        if let Some(proof) = &now.acceptance {
            backup_is_whole(bench, &now);
            let accepted_before = first.cold_starts.contains(&proof.boot_id);
            assert_eq!(accepted_before, now.dump == first.dump);
            assert!(now.cold_starts.contains(&proof.boot_id));
        }
        if now.phase >= Phase::Open {
            assert!(!now.nand_start);
            assert!(now.cold_starts.len() > first.cold_starts.len());
            assert_eq!(now.cold_starts.last(), Some(&bench.boot_id()));
        }
        seen.borrow_mut().insert((now.dump, now.nand_start));
        now.phase >= Phase::Provision && view(engine).screen != Screen::Working
    };
    killed_after_every_save(&bench, checked, step);
    seen.into_inner()
}

#[test]
fn every_save_while_an_unchanged_flash_is_compared() {
    let seen = every_save_after_a_missed_window(None);
    assert_eq!(seen, [(1, false), (1, true)].into());
}

#[test]
fn every_save_while_a_changed_flash_becomes_the_backup() {
    let seen = every_save_after_a_missed_window(Some("cache"));
    assert_eq!(seen, [(1, true), (2, false), (2, true)].into());
}

#[test]
fn every_save_while_the_settings_are_checked_again() {
    let bench = Bench::at(Phase::SystemB);
    bench.world().running = None;
    bench.edit_journal(|state| state.nand_start = true);
    forward(bench, Phase::BootB);
}

#[test]
fn every_save_of_the_second_start_after_silence() {
    let bench = Bench::at(Phase::FirstReport);
    bench.world().reach_down = true;
    let ended = |_: &Bench, engine: &SimpleEngine| view(engine).screen == Screen::Done;
    killed_after_every_save(&bench, ended, step);
}
