mod simple_common;

use simple_common::*;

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

fn every_save_after_a_missed_window(change: Option<&str>) {
    let bench = Bench::at(Phase::Cycle2);
    bench.world().running = None;
    if let Some(name) = change {
        bench.change_volume(name, b"used by the original software");
    }
    bench.edit_journal(|state| state.nand_start = true);
    forward(bench, Phase::Provision);
}

#[test]
fn every_save_while_an_unchanged_flash_is_compared() {
    every_save_after_a_missed_window(None);
}

#[test]
fn every_save_while_a_changed_flash_becomes_the_backup() {
    every_save_after_a_missed_window(Some("cache"));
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
