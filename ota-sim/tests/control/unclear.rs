use super::*;

const BOOTS_AT_FIRST: u32 = 1;

fn begin(b: &Bench) -> String {
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    r
}

fn note(s: &DeviceStatus, text: &str) -> bool {
    s.note.as_deref().is_some_and(|n| n.contains(text))
}

fn abandoned_and_blocked(b: &Bench, request: &str) {
    let s = b.status("one");
    assert!(!s.trial_open && s.job.is_none(), "{s:?}");
    assert_eq!(s.blocked, ["1.1"]);
    let last = s.last.unwrap();
    assert_eq!(last.request, request);
    assert_eq!(last.version, "1.1");
    assert_eq!(last.error, some("abandoned"));
    assert_eq!(
        b.service().progress(request),
        Some(Progress::Finished(some("abandoned")))
    );
    assert_eq!(b.outcomes(), [Outcome::Failed]);
}

fn fault_text(b: &Bench) -> Option<String> {
    match fs::read_to_string(b.dir.join("one/fault")) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("{e}"),
    }
}

fn replies_left_to_lose(text: &str) -> u32 {
    text.strip_prefix("lose-reply confirm ")
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("{text:?}"))
}

#[test]
fn one_new_copy_is_neither_committed_nor_failed_nor_written_again() {
    let b = Bench::new(&["one"]);
    let kept = b.pair("one", Slot::A);
    b.conditions("one", &[("speed", "20")]);
    b.record_faults("one", "commit 9 4 write-fails\n");
    let r = begin(&b);
    b.wait("one", "undecided", |s| note(s, "commit_undecided"));
    let halves = b.named("one");
    assert!(halves == [Some(Slot::A), Some(Slot::B)] || halves == [Some(Slot::B), Some(Slot::A)]);
    thread::sleep(Duration::from_millis(400));
    let s = b.status("one");
    assert!(!s.seen.unwrap().committed && s.seen.unwrap().undecided);
    assert_eq!(b.named("one"), halves);
    assert_eq!(b.service().progress(&r), Some(Progress::Open));
    assert_eq!(b.outcomes(), [Outcome::Started]);
    assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 1);
    b.conditions("one", &[("speed", "500")]);
    assert_eq!(b.finish(&r), None);
    assert_eq!(
        b.trials("one"),
        ["boot 2 uptime 925.00 fed 895.00 committed no"]
    );
    b.runs("one", "1.1");
    assert_eq!(b.named("one"), [Some(Slot::B); 2]);
    assert_eq!(b.record_faults_left("one"), "commit 8 4 write-fails\n");
    assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 2);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
    assert_eq!(b.pair("one", Slot::A), kept);
}

#[test]
fn an_abandoned_trial_with_one_new_copy_is_still_repaired_to_the_new_build() {
    for lost in [false, true] {
        let mut b = Bench::new(&["one"]);
        let kept = b.pair("one", Slot::A);
        b.conditions("one", &[("speed", "20")]);
        b.record_faults("one", "commit 9 4 write-fails\n");
        if lost {
            b.fault("one", "lose-reply confirm 1000");
        }
        let r = begin(&b);
        b.wait("one", "undecided", |s| note(s, "commit_undecided"));
        let halves = b.named("one");
        assert!(
            matches!(
                halves,
                [Some(Slot::A), Some(Slot::B)] | [Some(Slot::B), Some(Slot::A)]
            ),
            "{lost} {halves:?}"
        );
        let sent = b.pair("one", Slot::B);
        let newest = b.record("one");
        let seen = b.status("one").seen.unwrap();
        assert!(seen.undecided && !seen.committed, "{lost}");
        assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 1, "{lost}");
        assert_eq!(b.outcomes(), [Outcome::Started], "{lost}");

        assert_eq!(b.service().abandon(&id(), "one", &r), Ok(()), "{lost}");
        assert_eq!(b.finish(&r), some("abandoned"), "{lost}");
        abandoned_and_blocked(&b, &r);
        let dropped = fault_text(&b);
        if lost {
            let left = replies_left_to_lose(dropped.as_deref().unwrap_or_default());
            assert!((1..1000).contains(&left), "{dropped:?}");
        } else {
            assert_eq!(dropped, None);
        }
        assert_eq!(b.named("one"), halves, "{lost}");
        assert_eq!(b.pair("one", Slot::B), sent, "{lost}");
        assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 1, "{lost}");

        b.conditions("one", &[("speed", "500")]);
        b.wait("one", "repaired", |s| {
            s.running.as_deref() == Some("1.1") && s.seen.is_some_and(|s| s.committed)
        });
        b.runs("one", "1.1");
        assert_eq!(b.named("one"), [Some(Slot::B); 2], "{lost}");
        assert_eq!(b.record("one").seq, newest.seq, "{lost}");
        assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 2, "{lost}");
        assert_eq!(
            b.trials("one"),
            ["boot 2 uptime 925.00 fed 895.00 committed no"],
            "{lost}"
        );
        assert_eq!(
            b.record_faults_left("one"),
            "commit 8 4 write-fails\n",
            "{lost}"
        );
        assert_eq!(b.pair("one", Slot::A), kept, "{lost}");
        assert_eq!(b.pair("one", Slot::B), sent, "{lost}");
        abandoned_and_blocked(&b, &r);

        b.stop();
        b.start();
        b.wait("one", "observed again", |s| {
            s.running.as_deref() == Some("1.1") && s.seen.is_some_and(|s| s.committed)
        });
        b.runs("one", "1.1");
        abandoned_and_blocked(&b, &r);
        assert_eq!(
            b.service().install(&id(), "one", "1.1"),
            Err(Denied::BuildFailed),
            "{lost}"
        );
        assert_eq!(b.named("one"), [Some(Slot::B); 2], "{lost}");
        assert_eq!(b.pair("one", Slot::A), kept, "{lost}");
        assert_eq!(b.pair("one", Slot::B), sent, "{lost}");
        assert_eq!(fault_text(&b), dropped, "{lost}");
        assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 2, "{lost}");
    }
}

#[test]
fn a_power_cut_at_any_step_of_the_commit_is_decided_by_both_copies() {
    for (op, cut, committed) in [
        (2, "cut-before", false),
        (2, "cut-torn", false),
        (2, "cut-after", true),
        (3, "cut-before", true),
        (4, "cut-before", true),
        (4, "cut-torn", true),
        (4, "cut-after", true),
        (6, "cut-before", true),
        (7, "cut-before", true),
    ] {
        let mut b = Bench::new(&["one"]);
        let kept = b.pair("one", Slot::A);
        b.record_faults("one", &format!("commit 9 {op} {cut}\n"));
        let r = begin(&b);
        b.lost_power("one");
        b.wait("one", "silence", |s| !s.reachable);
        assert_eq!(b.outcomes(), [Outcome::Started], "{op} {cut}");
        b.stop();
        b.start();
        assert_eq!(b.service().progress(&r), Some(Progress::Open));
        b.power_on("one");
        let (error, version, slot, outcome) = if committed {
            (None, "1.1", Slot::B, Outcome::Committed)
        } else {
            (some("trial_failed"), "1.0", Slot::A, Outcome::Failed)
        };
        assert_eq!(b.finish(&r), error, "{op} {cut}");
        b.runs("one", version);
        assert_eq!(b.named("one"), [Some(slot); 2], "{op} {cut}");
        assert_eq!(b.outcomes(), [outcome], "{op} {cut}");
        assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 2, "{op} {cut}");
        assert_eq!(
            b.record_faults_left("one"),
            format!("commit 8 {op} {cut}\n")
        );
        assert_eq!(b.pair("one", Slot::A), kept, "{op} {cut}");
    }
}

#[test]
fn both_new_copies_without_an_answer_are_found_by_reading_not_by_repeating() {
    for (fault, lost) in [
        ("commit 9 3 read-fails\n", false),
        ("commit 9 4 write-fails-landed\n", false),
        ("commit 9 6 read-fails\n", false),
        ("commit 9 7 read-corrupt\n", false),
        ("commit 9 5 read-fails\n", true),
        ("", true),
    ] {
        let b = Bench::new(&["one"]);
        b.record_faults("one", fault);
        if lost {
            b.fault("one", "lose-reply confirm 1000");
        }
        let seq = b.record("one").seq;
        let r = begin(&b);
        assert_eq!(b.finish(&r), None, "{fault}");
        b.runs("one", "1.1");
        assert_eq!(b.named("one"), [Some(Slot::B); 2], "{fault}");
        assert_eq!(b.record("one").seq, seq + 2, "{fault}");
        assert_eq!(b.record_faults_left("one"), fault.replace('9', "8"));
        assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 1, "{fault}");
        assert_eq!(b.outcomes(), [Outcome::Committed], "{fault}");
    }
}

#[test]
fn a_copy_that_landed_damaged_is_settled_once_by_the_other_copy() {
    for (op, error, slot) in [(2, some("trial_failed"), Slot::A), (4, None, Slot::B)] {
        let b = Bench::new(&["one"]);
        let fault = format!("commit 9 {op} write-lands-corrupt\n");
        b.record_faults("one", &fault);
        assert_eq!(b.install("one", "1.1"), error);
        assert_eq!(b.named("one"), [Some(slot); 2]);
        assert_eq!(b.record_faults_left("one"), fault.replace('9', "8"));
        assert_eq!(
            b.boots("one"),
            BOOTS_AT_FIRST + 1 + u32::from(error.is_some())
        );
    }
}

#[test]
fn an_old_slot_started_beside_a_new_copy_is_repaired_and_restarted_once() {
    let mut b = Bench::new(&["one"]);
    b.record_faults("one", "commit 1 4 cut-before\n");
    let r = begin(&b);
    b.lost_power("one");
    let newest = b
        .named("one")
        .iter()
        .position(|n| *n == Some(Slot::B))
        .unwrap();
    b.record_faults(
        "one",
        &format!("boot 1 {newest} read-fails\nrepair 1 2 write-fails\n"),
    );
    b.power_on("one");
    b.wait("one", "undecided", |s| note(s, "commit_undecided"));
    thread::sleep(Duration::from_millis(400));
    assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 2);
    let seen = b.status("one").seen.unwrap();
    assert_eq!(seen.running.boot().slot, Slot::A);
    assert!(!seen.committed);
    assert_eq!(b.outcomes(), [Outcome::Started]);

    b.power_off("one");
    b.record_faults("one", &format!("boot 1 {newest} read-fails\n"));
    b.power_on("one");
    assert_eq!(b.finish(&r), None);
    b.runs("one", "1.1");
    assert_eq!(b.named("one"), [Some(Slot::B); 2]);
    assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 4);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn an_outage_of_reading_delays_a_verdict_but_never_makes_one() {
    let b = Bench::new(&["one"]);
    b.fault("one", "lose-request confirm 100000");
    b.conditions("one", &[("speed", "20")]);
    let r = begin(&b);
    b.wait("one", "a trial", |s| {
        s.seen.is_some() && s.trial_open && b.boots("one") > BOOTS_AT_FIRST
    });
    b.record_faults("one", "statement 100000 1 read-fails\n");
    b.wait("one", "undecided", |s| note(s, "commit_undecided"));
    b.release("one");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(b.outcomes(), [Outcome::Started]);
    assert_eq!(b.named("one"), [Some(Slot::A); 2]);
    b.record_faults("one", "");
    assert_eq!(b.finish(&r), None);
    b.runs("one", "1.1");

    b.record_faults("one", "statement 100000 0 read-fails\n");
    b.wait("one", "an outage after the commit", |s| {
        s.seen.is_some_and(|s| s.undecided)
    });
    assert!(!b.status("one").seen.unwrap().committed);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
    assert_eq!(b.install("one", "1.2"), some("device_undecided"));
    assert_eq!(b.outcomes(), [Outcome::Committed]);
    b.record_faults("one", "");
    b.wait("one", "reading again", |s| {
        s.seen.is_some_and(|s| s.committed)
    });
    assert_eq!(b.install("one", "1.2"), None);
}

#[test]
fn an_unclear_record_around_a_transfer_keeps_the_active_pair_and_starts_no_trial() {
    for fault in [
        "begin 1 2 write-fails\n",
        "begin 1 4 write-fails\n",
        "begin 1 6 read-fails\n",
        "mark 1 2 write-fails\n",
        "mark 1 4 write-fails\n",
        "mark 1 4 write-fails-landed\n",
        "mark 1 6 read-fails\n",
    ] {
        let mut b = Bench::new(&["one"]);
        assert_eq!(b.install("one", "1.1"), None);
        let kept = b.pair("one", Slot::B);
        b.record_faults("one", fault);
        assert_eq!(b.install("one", "1.2"), some("transfer_unknown"), "{fault}");
        assert_eq!(b.pair("one", Slot::B), kept, "{fault}");
        assert_eq!(b.named("one"), [Some(Slot::B); 2], "{fault}");
        assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 2, "{fault}");
        assert_eq!(b.outcomes(), [Outcome::Committed], "{fault}");
        b.power_off("one");
        b.power_on("one");
        b.wait("one", "back", |s| {
            s.seen
                .is_some_and(|s| s.committed && s.running.boot().reason == BootReason::Normal)
        });
        b.runs("one", "1.1");
        assert_eq!(b.install("one", "1.2"), None, "{fault}");
        assert_eq!(b.pair("one", Slot::B), kept, "{fault}");
    }
}

#[test]
fn a_power_cut_around_a_transfer_is_repaired_at_boot_and_nothing_goes_on_by_itself() {
    for stage in ["begin", "mark"] {
        for (op, cut) in [
            (2, "cut-before"),
            (2, "cut-torn"),
            (2, "cut-after"),
            (3, "cut-before"),
            (4, "cut-before"),
            (4, "cut-torn"),
            (4, "cut-after"),
            (6, "cut-before"),
            (7, "cut-before"),
        ] {
            let at = format!("{stage} {op} {cut}");
            let mut b = Bench::new(&["one"]);
            assert_eq!(b.install("one", "1.1"), None);
            let kept = b.pair("one", Slot::B);
            b.record_faults("one", &format!("{stage} 1 {op} {cut}\n"));
            let r = id();
            b.service().install(&r, "one", "1.2").unwrap();
            b.lost_power("one");
            assert_eq!(b.finish(&r), some("transfer_unknown"), "{at}");
            b.stop();
            b.start();
            let target = b.pair("one", Slot::A);
            b.power_on("one");
            b.wait("one", "back", |s| {
                s.seen
                    .is_some_and(|s| s.committed && s.running.boot().reason == BootReason::Normal)
            });
            thread::sleep(Duration::from_millis(200));
            b.runs("one", "1.1");
            assert_eq!(b.named("one"), [Some(Slot::B); 2], "{at}");
            assert_eq!(b.pair("one", Slot::A), target, "{at}");
            assert_eq!(b.pair("one", Slot::B), kept, "{at}");
            assert_eq!(b.outcomes(), [Outcome::Committed], "{at}");
            assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 3, "{at}");
            assert_eq!(b.install("one", "1.2"), None, "{at}");
            b.runs("one", "1.2");
            assert_eq!(b.pair("one", Slot::B), kept, "{at}");
            assert_eq!(b.outcomes(), [Outcome::Committed; 2], "{at}");
        }
    }
}

#[test]
fn a_request_on_copies_that_could_not_be_repaired_sends_nothing() {
    for stage in ["begin", "mark"] {
        let mut b = Bench::new(&["one"]);
        assert_eq!(b.install("one", "1.1"), None);
        let kept = b.pair("one", Slot::B);
        b.record_faults(
            "one",
            &format!("{stage} 1 2 cut-after\nrepair 1 2 write-fails\n"),
        );
        let r = id();
        b.service().install(&r, "one", "1.2").unwrap();
        b.lost_power("one");
        assert_eq!(b.finish(&r), some("transfer_unknown"), "{stage}");
        let target = b.pair("one", Slot::A);
        b.power_on("one");
        b.wait("one", "undecided", |s| {
            s.reachable && s.seen.is_some_and(|s| s.undecided)
        });
        assert_eq!(b.install("one", "1.2"), some("device_undecided"), "{stage}");
        assert_eq!(b.pair("one", Slot::A), target, "{stage}");
        assert_eq!(b.pair("one", Slot::B), kept, "{stage}");
        assert_eq!(b.outcomes(), [Outcome::Committed], "{stage}");
        assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 3, "{stage}");
        b.power_off("one");
        b.power_on("one");
        b.wait("one", "repaired", |s| {
            s.seen.is_some_and(|s| s.committed && !s.undecided)
        });
        assert_eq!(b.install("one", "1.2"), None, "{stage}");
        assert_eq!(b.pair("one", Slot::B), kept, "{stage}");
    }
}

#[test]
fn a_bad_lease_read_stops_before_touching_the_next_volume() {
    for stage in ["clear-fit", "write-system", "write-fit"] {
        for (copy, fault) in [(0, "read-fails"), (1, "read-corrupt")] {
            let b = Bench::new(&["one"]);
            assert_eq!(b.install("one", "1.1"), None);
            let kept = b.pair("one", Slot::B);
            let [old_system, old_fit] = b.pair("one", Slot::A);
            let new_system = fs::read(&b.files("1.2")[0]).unwrap();
            assert_ne!(old_system, new_system);
            assert!(!old_fit.is_empty());
            b.record_faults("one", &format!("{stage} 1 {copy} {fault}\n"));
            let error = b.install("one", "1.2").unwrap();
            assert!(
                error.starts_with("device_refused:") || error == "transfer_unknown",
                "{error}"
            );
            assert_eq!(
                b.record_faults_left("one"),
                format!("{stage} 0 {copy} {fault}\n")
            );
            let [system, fit] = b.pair("one", Slot::A);
            assert_eq!(
                system,
                if stage == "write-fit" {
                    new_system
                } else {
                    old_system
                }
            );
            assert_eq!(
                fit,
                if stage == "clear-fit" {
                    old_fit
                } else {
                    Vec::new()
                }
            );
            assert_eq!(b.pair("one", Slot::B), kept);
            assert!(b.snapshot("one").consistent());
            assert!(!b.record("one").is_bootable(Slot::A));
            assert_eq!(b.named("one"), [Some(Slot::B); 2]);
            assert_eq!(b.boots("one"), BOOTS_AT_FIRST + 2);
            assert_eq!(b.outcomes(), [Outcome::Committed]);
            assert_eq!(b.install("one", "1.2"), None);
            b.runs("one", "1.2");
            assert_eq!(b.pair("one", Slot::B), kept);
        }
    }
}
