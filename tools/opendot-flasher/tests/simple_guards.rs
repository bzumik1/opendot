mod simple_common;

use opendot_flasher::api::Hardware;
use opendot_flasher::core::engine::Engine;
use opendot_flasher::core::switch::Switch;
use simple_common::*;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

struct Forbidden;

impl Hardware for Forbidden {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        panic!("serial port touched")
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        panic!("USB touched")
    }

    fn seen(&self) -> Option<LinkKind> {
        panic!("USB looked at")
    }

    fn bl2(&self, _: Duration, _: &AtomicBool) -> Outcome<Box<dyn Port>> {
        panic!("loader waited for")
    }
}

fn all_actions() -> Vec<Go> {
    vec![
        Go::Check {
            confirm: CONFIRM.iter().map(|id| (*id).to_owned()).collect(),
        },
        Go::Unplugged { sure: true },
        Go::Backup,
        Go::Second {
            disk: "stick".into(),
        },
        Go::SecondSkip,
        Go::Install {
            ssid: SSID.into(),
            password: "a long passphrase".into(),
        },
        Go::RestoreAsk,
        Go::Restore { sure: true },
        Go::RestoreCancel,
        Go::Retry,
    ]
}

#[test]
fn an_empty_key_list_touches_no_hardware() {
    for phase in [
        None,
        Some(Phase::Form),
        Some(Phase::Access),
        Some(Phase::Done),
    ] {
        let bench = Bench::new();
        if let Some(phase) = phase {
            bench.reach(phase);
        }
        let mut setup = bench.setup();
        let mut plan = (*setup.plan).clone();
        plan.release_keys.clear();
        setup.plan = Arc::new(plan);
        setup.outside.hardware = Arc::new(Forbidden);
        let switch = Switch::open(setup, bench.root.join("expert"), None).unwrap();
        switch.look();
        for run in all_actions() {
            let rev = switch.snapshot().simple.unwrap().rev;
            assert_eq!(code(switch.act(Action::Simple { rev, run })), "E_RELEASE");
        }
        switch.look();
        let simple = switch.snapshot().simple.unwrap();
        assert_eq!(format!("{:?}", simple.release.state), "None");
    }
}

#[test]
fn one_folder_has_one_owner_and_one_kind() {
    let bench = Bench::new();
    let engine = bench.engine();
    assert_eq!(
        SimpleEngine::open(bench.setup()).err().unwrap().code,
        "E_SESSION"
    );
    drop(engine);
    let expert = Engine::open(
        bench.session.clone(),
        None,
        bench.echo.clone(),
        bench.plan.clone(),
        bench.setup().tuning,
    );
    let stop = expert.err().unwrap();
    assert_eq!(stop.code, "E_SESSION");
    assert_eq!(
        stop.text,
        "This folder belongs to the simple installation. Open it with the program."
    );
    fs::remove_file(bench.session.join("simple.json")).unwrap();
    fs::write(bench.session.join("session.json"), "{}").unwrap();
    assert_eq!(
        SimpleEngine::open(bench.setup()).err().unwrap().code,
        "E_SESSION"
    );
}

#[test]
fn the_expert_view_is_offered_only_before_the_first_write() {
    let bench = Bench::new();
    let switch = Switch::open(bench.setup(), bench.root.join("expert"), None).unwrap();
    let act = |run: Go| switch.act(Action::Simple { rev: 0, run });
    act(Go::Expert).unwrap();
    assert!(switch.snapshot().simple.is_none());
    switch.look();
    act(Go::Home).unwrap();
    assert!(switch.snapshot().simple.is_some());
    drop(switch);
    let bench = Bench::at(Phase::Provision);
    let switch = Switch::open(bench.setup(), bench.root.join("expert"), None).unwrap();
    let rev = switch.snapshot().simple.unwrap().rev;
    assert_eq!(
        code(switch.act(Action::Simple {
            rev,
            run: Go::Expert
        })),
        "E_STATE"
    );
}

#[test]
fn the_points_and_the_disk_space_are_checked() {
    let bench = Bench::new();
    let mut setup = bench.setup();
    setup.free_needed = u64::MAX;
    let engine = SimpleEngine::open(setup).unwrap();
    assert_eq!(
        code(go(
            &engine,
            Go::Check {
                confirm: vec!["unit".into()]
            }
        )),
        "E_CONFIRM"
    );
    assert_eq!(code(confirm(&engine)), "E_DISK");
    assert_eq!(view(&engine).screen, Screen::Check);
    assert_eq!(
        code(engine.act(Action::Simple {
            rev: 999,
            run: Go::Backup
        })),
        "E_STATE"
    );
    assert_eq!(bench.world().bl2_calls, 0);
}

#[test]
fn the_release_in_the_folder_serves_without_a_network() {
    let bench = Bench::new();
    let engine = bench.engine();
    to_backup(&engine);
    drop(engine);
    bench
        .server
        .offline
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let engine = bench.engine();
    assert_eq!(view(&engine).screen, Screen::Backup);
    for name in ["release.json", "release.sig", "release/flasher"] {
        assert!(bench.session.join(name).is_file(), "{name}");
    }
    drop(engine);
    let flasher = bench.session.join("release/flasher");
    let mut data = fs::read(&flasher).unwrap();
    data[100] ^= 1;
    fs::write(&flasher, data).unwrap();
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Backup)), "E_RELEASE");
    assert_eq!(bench.world().cycles, 1);
}

#[test]
fn an_older_release_than_one_seen_here_is_refused() {
    let bench = Bench::new();
    let engine = bench.engine();
    to_backup(&engine);
    drop(engine);
    fs::remove_dir_all(&bench.session).unwrap();
    *bench.server.files.lock().unwrap() = release_files(&bench.base, 2, 5);
    let engine = bench.engine();
    assert_eq!(code(confirm(&engine)), "E_RELEASE");
    assert_eq!(bench.world().cycles, 1);
}

#[test]
fn a_release_signed_by_another_key_is_refused() {
    let bench = Bench::new();
    *bench.server.files.lock().unwrap() = release_files(&bench.base, 3, 6);
    let engine = bench.engine();
    assert_eq!(code(confirm(&engine)), "E_RELEASE");
    assert_eq!(bench.world().bl2_calls, 0);
}

#[test]
fn a_window_missed_at_the_first_cable_is_only_tried_again() {
    let bench = Bench::new();
    bench.world().miss = vec![1];
    let engine = bench.engine();
    assert_eq!(code(confirm(&engine)), "E_BL2");
    assert_eq!(stopped(&engine), ("E_BL2".into(), ProblemKind::Plug));
    go(&engine, Go::Unplugged { sure: false }).unwrap();
    assert_eq!(view(&engine).screen, Screen::Backup);
    assert!(!bench.journal().nand_start);
}
