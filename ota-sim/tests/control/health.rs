use super::*;

fn refusal(b: &Bench, request: &str, want: &str) -> bool {
    let end = Instant::now() + Duration::from_secs(60);
    while b.service().progress(request) == Some(Progress::Open) {
        assert!(Instant::now() < end, "{:?}", b.status("one"));
        if b.status("one").note.is_some_and(|n| n.contains(want)) {
            return true;
        }
        thread::sleep(Duration::from_millis(1));
    }
    false
}

#[test]
fn a_trial_is_committed_only_on_what_the_supervisor_and_the_system_report() {
    let cases: [(&[(&str, &str)], &str); 11] = [
        (&[("reachable", "never")], "NotConfirmed"),
        (&[("reachable", "310")], "NotConfirmed"),
        (&[("link", "absent")], "NotAlive"),
        (&[("link", "down")], "NoNetwork"),
        (&[("address", "no")], "NoNetwork"),
        (&[("wpa_supplicant", "no")], "NotAlive"),
        (&[("udhcpc", "no")], "NotAlive"),
        (&[("sshd", "no")], "NotAlive"),
        (&[("keepalive-errno", "5")], "KeepaliveFailed"),
        (&[("agent", "no")], "Agent"),
        (&[("boot-completed", "no")], "BootCompleted"),
    ];
    let b = Bench::new(&["one"]);
    let kept = b.pair("one", Slot::A);
    for (changes, want) in cases {
        let good: Vec<(&str, &str)> = changes
            .iter()
            .map(|(k, _)| *conditions::DEFAULTS.iter().find(|(d, _)| d == k).unwrap())
            .collect();
        b.conditions("one", changes);
        let r = id();
        b.service().install(&r, "one", "1.1").unwrap();
        assert!(refusal(&b, &r, want), "{changes:?}: no {want}");
        assert_eq!(b.finish(&r), some("trial_failed"), "{changes:?}");
        b.runs("one", "1.0");
        assert_eq!(b.named("one"), [Some(Slot::A); 2]);
        assert_eq!(b.pair("one", Slot::A), kept);
        b.conditions("one", &good);
        b.service().allow_retry(&id(), "one", "1.1").unwrap();
    }
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
    assert!(fs::read_dir(&b.boards).unwrap().next().is_none());
}

#[test]
fn a_late_confirmation_within_the_deadline_is_enough() {
    let b = Bench::new(&["one"]);
    b.conditions("one", &[("reachable", "290")]);
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
}

#[test]
fn a_supervisor_that_stops_reporting_ends_the_trial() {
    let b = Bench::new(&["one"]);
    b.conditions("one", &[("agent", "no")]);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    assert!(refusal(&b, &r, "Agent"));
    b.conditions(
        "one",
        &[("agent", "yes"), ("supervisor", "stalled"), ("speed", "20")],
    );
    let stale = refusal(&b, &r, "Stale");
    let error = b.finish(&r);
    assert!(
        (stale && error == some("trial_failed")) || error.is_none(),
        "{stale} {error:?}"
    );
}

#[test]
fn health_that_returns_after_the_confirmation_is_committed_without_another_trial() {
    let b = Bench::new(&["one"]);
    b.conditions("one", &[("agent", "no")]);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    assert!(refusal(&b, &r, "Agent"));
    for (worse, want, better) in [
        (("link", "down"), "NoNetwork", ("link", "up")),
        (("sshd", "no"), "NotAlive", ("sshd", "yes")),
    ] {
        b.conditions("one", &[worse]);
        assert!(refusal(&b, &r, want));
        b.conditions("one", &[better]);
        assert!(refusal(&b, &r, "Agent"));
    }
    b.conditions("one", &[("agent", "yes")]);
    assert_eq!(b.finish(&r), None);
    assert_eq!(b.boots("one"), 2);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn a_confirmed_trial_that_is_never_committed_ends_at_the_limit_of_the_supervisor() {
    let b = Bench::new(&["one"]);
    for (agent, want) in [("no", "Agent"), ("841", "TooLittleTime")] {
        b.conditions("one", &[("agent", agent), ("speed", "100")]);
        let kept = b.record("one");
        let r = id();
        b.service().install(&r, "one", "1.1").unwrap();
        assert!(refusal(&b, &r, want), "{agent}");
        assert_eq!(b.finish(&r), some("trial_failed"), "{agent}");
        b.runs("one", "1.0");
        assert_eq!(b.named("one"), [Some(Slot::A); 2], "{agent}");
        assert!(b.record("one").seq >= kept.seq);
        let last = b.trials("one").pop().unwrap();
        assert!(
            last.ends_with(" uptime 925.00 fed 895.00 committed no"),
            "{agent}: {last}"
        );
        b.service().allow_retry(&id(), "one", "1.1").unwrap();
    }
    assert!(!b.outcomes().contains(&Outcome::Committed));
}

#[test]
fn a_consent_at_840_s_is_the_last_that_commits() {
    let b = Bench::new(&["one"]);
    b.conditions("one", &[("agent", "836")]);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    b.until_uptime(700.0);
    b.conditions("one", &[("speed", "10")]);
    assert_eq!(b.finish(&r), None);
    b.runs("one", "1.1");
    assert_eq!(b.named("one"), [Some(Slot::B); 2]);
    assert_eq!(
        b.trials("one"),
        ["boot 2 uptime 845.00 fed 845.00 committed yes"]
    );
}
