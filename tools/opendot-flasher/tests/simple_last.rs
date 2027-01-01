mod simple_common;

use opendot_flasher::api::{Hardware, UsbPipe};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::store::Store;
use opendot_flasher::core::switch::Switch;
use simple_common::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Slow {
    inner: Arc<Echo>,
    block: AtomicBool,
    entered: AtomicBool,
}

impl Hardware for Slow {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        self.inner.serial()
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        self.inner.usb()
    }

    fn seen(&self) -> Option<LinkKind> {
        if self.block.load(Ordering::SeqCst) {
            self.entered.store(true, Ordering::SeqCst);
            while self.block.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        Some(LinkKind::None)
    }

    fn bl2(&self, limit: Duration, stop: &AtomicBool) -> Outcome<Box<dyn Port>> {
        self.inner.bl2(limit, stop)
    }

    fn watch(&self) -> Box<dyn Watch> {
        self.inner.watch()
    }
}

#[test]
fn home_waits_for_a_look_at_the_hardware() {
    let bench = Bench::new();
    let slow = Arc::new(Slow {
        inner: bench.echo.clone(),
        block: AtomicBool::new(false),
        entered: AtomicBool::new(false),
    });
    let mut setup = bench.setup();
    setup.outside.hardware = slow.clone();
    let switch = Switch::open(setup, bench.root.join("expert"), None).unwrap();
    let act = |run: Go| switch.act(Action::Simple { rev: 0, run });
    act(Go::Expert).unwrap();
    slow.block.store(true, Ordering::SeqCst);
    std::thread::scope(|scope| {
        let looking = scope.spawn(|| switch.look());
        while !slow.entered.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let home = scope.spawn(|| act(Go::Home));
        std::thread::sleep(Duration::from_millis(100));
        let early = home.is_finished();
        slow.block.store(false, Ordering::SeqCst);
        assert!(!early);
        looking.join().unwrap();
        home.join().unwrap().unwrap();
    });
}

fn finish(engine: &SimpleEngine) {
    for _ in 0..16 {
        if view(engine).screen == Screen::Restored {
            return;
        }
        let _ = follow(engine);
    }
    panic!("not restored: {:?}", view(engine));
}

#[test]
fn the_way_back_finishes_when_every_answer_of_a_rollback_is_lost() {
    let bench = Bench::at(Phase::Pair);
    bench.fault(serde_json::json!({"tear": {"volume": "uboot_b"}}));
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    assert!(bench.journal().damaged.contains("uboot_b"));
    bench.world().cuts = vec![
        ("flash rollback system_b", Cut::Cable),
        ("flash rollback boot_b", Cut::Cable),
        ("flash rollback system_a", Cut::Cable),
        ("flash rollback boot_a", Cut::Cable),
    ];
    let _ = restore(&engine);
    finish(&engine);
    assert!(bench.world().cuts.is_empty());
    bench.is_factory();
}

#[test]
fn a_new_backup_after_a_lost_second_copy_asks_about_it_again() {
    let bench = Bench::at(Phase::Second);
    let engine = bench.engine();
    let stick = || Go::Second {
        disk: "stick".into(),
    };
    go(&engine, stick()).unwrap();
    fs::remove_dir_all(&bench.echo.disk).unwrap();
    assert_eq!(code(install_form(&engine)), "E_COPY");
    fs::write(bench.session.join("factory/system_a.bin"), "damaged").unwrap();
    assert_eq!(code(go(&engine, stick())), "E_BACKUP");
    let journal = bench.journal();
    assert_eq!((journal.phase, journal.dump), (Phase::Read, 2));
    assert_eq!(journal.second.state, SecondState::None);
    drop(engine);
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    assert_eq!(view(&engine).screen, Screen::Second);
}

#[test]
fn a_planned_start_covers_one_start_only() {
    let bench = Bench::at(Phase::Done);
    bench.world().cuts = vec![("flash rollback system_b", Cut::Power)];
    let engine = bench.engine();
    assert_eq!(code(restore(&engine)), "E_LINK");
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    assert_eq!(stopped(&engine).1, ProblemKind::Plug);
    bench.world().cuts = vec![("flash detach", Cut::Power)];
    assert_eq!(code(power_cycle(&engine)), "E_LINK");
    assert_eq!(bench.journal().phase, Phase::Cleanup);
    let later = bench.journal().later;
    finish(&engine);
    assert_eq!(bench.journal().later, later + 1);
    bench.is_factory();
}

fn leave_a_job(bench: &Bench) {
    let job = bench.base.join("root/run/od1/job");
    fs::create_dir_all(&job).unwrap();
    fs::write(job.join("exit"), "0\n").unwrap();
    fs::write(job.join("log"), "done\n").unwrap();
}

fn reaped(bench: &Bench) -> bool {
    bench
        .sent()
        .trim_end()
        .lines()
        .any(|line| line.ends_with(" reap"))
}

#[test]
fn a_finished_job_is_collected_before_a_dump() {
    let bench = Bench::at(Phase::SystemA);
    bench.edit_journal(|state| state.nand_start = true);
    leave_a_job(&bench);
    let engine = bench.engine();
    let _ = go(&engine, Go::Retry);
    assert!(reaped(&bench));
    assert_eq!(bench.journal().later, 1);
    assert_ne!(
        view(&engine).problem.map(|problem| problem.code),
        Some("E_BUSY".to_owned())
    );
}

#[test]
fn a_finished_job_is_collected_before_the_power_is_asked_for() {
    let bench = Bench::at(Phase::Cycle2);
    leave_a_job(&bench);
    let engine = bench.engine();
    bench.clock.closing.store(true, Ordering::SeqCst);
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    assert_eq!(bench.world().bl2_calls, 0);
    assert!(reaped(&bench));
}

#[test]
fn a_collected_acceptance_is_not_lost() {
    let bench = Bench::at(Phase::Accept);
    bench.world().cuts = vec![("flash rollback factory", Cut::Drop)];
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    assert!(bench.journal().acceptance.is_none());
    let _ = go(&engine, Go::Retry);
    assert!(bench.journal().acceptance.is_some());
    assert_eq!(bench.sent().matches("flash rollback factory").count(), 1);
}

#[test]
fn the_detach_of_the_cleanup_is_sent_even_when_nothing_looks_attached() {
    let bench = Bench::at(Phase::Cleanup);
    bench.edit_journal(|state| state.nand_start = false);
    let running = fs::read_to_string(bench.base.join("generation")).unwrap_or_default();
    bench.world().running = Some(running);
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    assert_eq!(bench.world().bl2_calls, 0);
    assert_eq!(view(&engine).screen, Screen::Restored);
    assert_eq!(bench.sent().matches("flash detach").count(), 1);
}

#[test]
fn a_recovery_journal_is_seen_by_the_observer() {
    let bench = Bench::at(Phase::Second);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut setup = bench.setup();
    let inner = setup.observer.take().unwrap();
    let roots = seen.clone();
    setup.observer = Some(Arc::new(move |store: &Store, phase| {
        roots.lock().unwrap().push(store.root().to_path_buf());
        inner(store, phase);
    }));
    let engine = Arc::new(SimpleEngine::open(setup).unwrap());
    *bench.clock.person.lock().unwrap() = Arc::downgrade(&engine);
    go(
        &engine,
        Go::Second {
            disk: "stick".into(),
        },
    )
    .unwrap();
    let _ = install_form(&engine);
    let disk = bench.echo.disk.clone();
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|root| root.starts_with(&disk))
    );
}

#[test]
fn saves_that_differ_only_in_which_start_is_meant_are_two_saves() {
    let bench = Bench::at(Phase::Access);
    let record = bench.session.join(journal::NAME);
    let before = signature(&record);
    bench.edit_journal(|state| state.revision += 5);
    assert_eq!(signature(&record), before);
    bench.edit_journal(|state| state.accepting = Some(state.cold_starts[1].clone()));
    assert_ne!(signature(&record), before);
}

#[test]
fn any_leftover_of_a_session_without_its_record_is_refused() {
    for kept in ["dump-2", "later-1", "release.sig", "release.json.new"] {
        let bench = Bench::new();
        fs::create_dir_all(&bench.session).unwrap();
        fs::set_permissions(&bench.session, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(bench.session.join(kept)).unwrap();
        let refused = SimpleEngine::open(bench.setup()).err();
        assert_eq!(
            refused.map(|stop| stop.code),
            Some("E_SESSION".into()),
            "{kept}"
        );
    }
}

#[test]
fn a_second_copy_of_a_release_with_a_large_file_is_whole() {
    let mut bench = Bench::at(Phase::Second);
    let image = bench.base.join("flasher.itb");
    let mut large = fs::read(&image).unwrap();
    large.resize(33 << 20, 0);
    fs::write(&image, &large).unwrap();
    let mut plan = (*bench.plan).clone();
    plan.flasher_fits.push(sha(&large));
    plan.limits.max_fit = plan.limits.max_fit.max(40 << 20);
    bench.plan = Arc::new(plan);
    *bench.server.files.lock().unwrap() = release_files(&bench.base, 3, 5);
    let store = Store::open_session(&bench.session).unwrap();
    let release =
        release::fetch_release(&bench.plan, &store, bench.server.as_ref(), &mut |_, _| {}).unwrap();
    drop(store);
    bench.edit_journal(|state| state.release.as_mut().unwrap().digest = release.digest.clone());
    let engine = bench.engine();
    go(
        &engine,
        Go::Second {
            disk: "stick".into(),
        },
    )
    .unwrap();
    let outcome = install_form(&engine);
    assert_ne!(outcome.map_err(|stop| stop.code), Err("E_COPY".to_owned()));
    assert_eq!(format!("{:?}", view(&engine).copied), "Done");
}

#[test]
fn a_different_first_backup_does_not_replace_the_saved_one() {
    let bench = Bench::at(Phase::Done);
    let kept = bench.session.join("unit/first.tar");
    fs::write(&kept, "kept").unwrap();
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(bench.base.join("userdata/opendot.before.tar"), [0; 2048]).unwrap();
    let engine = bench.engine();
    assert_eq!(code(restore(&engine)), "E_FLASHSTATE");
    assert_eq!(fs::read(&kept).unwrap(), b"kept");
}

#[test]
fn the_settings_are_sent_and_written_only_after_a_check_that_only_reads() {
    let bench = Bench::at(Phase::Access);
    let own = fs::read(bench.session.join("unit/access/wlan-mac")).unwrap();
    let engine = bench.engine();
    let _ = go(&engine, Go::Retry);
    let sent = bench.sent();
    let check = sent.find("flash access check").unwrap();
    let upload = sent.find("put access/").unwrap();
    let write = sent.find("flash access /").unwrap();
    assert!(check < upload && upload < write);
    assert!(!sent.contains("flash access undo"));
    let address = format!("put access/wlan-mac 0 {} {}", own.len(), sha(&own));
    let count = sent.matches("put access/wlan-mac").count();
    assert!(count > 0);
    assert_eq!(sent.matches(&address).count(), count);
}

fn nothing_sent_after_the_check(bench: &Bench) {
    let sent = bench.sent();
    let check = sent.find("flash access check").unwrap();
    assert!(!sent[check..].contains("put "));
    for refused in ["put access/", "put stage/", "flash access undo"] {
        assert!(!sent.contains(refused), "{refused}");
    }
    bench.nothing_written_since(Phase::Access);
}

#[test]
fn an_unknown_answer_to_the_check_of_the_settings_sends_and_writes_nothing() {
    for answer in [
        "echo 'opendot-flash: REFUSED: check is not a directory'; exit 1",
        "echo 'opendot-flash: VERIFIED something else'; exit 0",
        "exit 0",
    ] {
        let mut bench = Bench::at(Phase::Access);
        bench.before("access check", answer);
        let engine = bench.engine();
        assert_eq!(code(go(&engine, Go::Retry)), "E_FLASH", "{answer}");
        nothing_sent_after_the_check(&bench);
    }
}

#[test]
fn a_refused_check_of_the_settings_sends_and_writes_nothing() {
    for name in ["opendot", "techo5-linux", "techo5-linux.new"] {
        let bench = Bench::at(Phase::Access);
        let held = bench.base.join("userdata").join(name);
        fs::create_dir(&held).unwrap();
        fs::write(held.join("left"), b"left by another program").unwrap();
        let engine = bench.engine();
        assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE", "{name}");
        assert_eq!(view(&engine).problem.unwrap().checks, ["userdata"]);
        nothing_sent_after_the_check(&bench);
        let left = fs::read(held.join("left")).unwrap();
        assert_eq!(left, b"left by another program");
    }
}

#[test]
fn a_trial_failure_on_the_same_start_is_not_believed() {
    let bench = Bench::at(Phase::Cycle4);
    {
        let mut world = bench.world();
        world.late_try = 100_000;
        world.tamper = Some(("reason", word("trial-failed")));
        world.tamper_from = 1;
    }
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_FLASHSTATE");
    assert!(!bench.journal().trial.unwrap().seen_a);
}

#[test]
fn an_echo_that_comes_back_during_the_countdown_is_asked_to_be_unplugged_again() {
    let bench = Bench::at(Phase::Done);
    bench.world().presence = [
        Some(LinkKind::Serial),
        Some(LinkKind::None),
        Some(LinkKind::Serial),
        Some(LinkKind::Serial),
    ]
    .into();
    let engine = bench.engine();
    restore(&engine).unwrap();
    assert_eq!(view(&engine).screen, Screen::Restored);
    let plugs = bench.clock.plugs.lock().unwrap();
    let wait = plugs.iter().position(|phase| *phase == PlugPhase::Wait);
    assert!(
        plugs[wait.unwrap()..].contains(&PlugPhase::Unplug),
        "{plugs:?}"
    );
}

#[test]
fn a_second_without_a_device_list_does_not_count_as_off() {
    let bench = Bench::at(Phase::Done);
    let mut presence = vec![Some(LinkKind::Serial), Some(LinkKind::None)];
    presence.extend([None; 6]);
    bench.world().presence = presence.into();
    let engine = bench.engine();
    restore(&engine).unwrap();
    let plugs = bench.clock.plugs.lock().unwrap();
    let waited = plugs
        .iter()
        .filter(|phase| **phase == PlugPhase::Wait)
        .count();
    assert!(waited >= 16, "{waited}");
}
