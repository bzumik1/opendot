use super::*;

const OK: &str = "{\"ok\":true}";

fn refused(code: &str) -> String {
    format!("{{\"ok\":false,\"error\":\"{code}\"}}")
}

fn answer(b: &Bench, line: &str) -> String {
    api::answer(b.service(), line)
}

fn restart(b: &mut Bench) {
    b.stop();
    b.start();
    b.wait("one", "observed again", |s| s.seen.is_some());
}

#[test]
fn a_matching_expected_version_starts_the_rollback() {
    let b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    assert_eq!(b.status("one").previous.as_deref(), Some("1.0"));
    let request = id();
    b.service()
        .rollback_expecting(&request, "one", "1.0")
        .unwrap();
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.0");
    assert_eq!(b.status("one").previous.as_deref(), Some("1.1"));
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
}

#[test]
fn a_different_expected_version_is_refused_and_changes_nothing() {
    let b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    assert_eq!(b.install("one", "1.2"), None);
    assert_eq!(b.status("one").previous.as_deref(), Some("1.1"));
    let stored = b.stored();
    let outcomes = b.outcomes();
    for expected in ["1.0", "1.2", "sick", "unregistered"] {
        assert_eq!(
            b.service().rollback_expecting(&id(), "one", expected),
            Err(Denied::RollbackTargetChanged),
            "{expected}"
        );
    }
    let line = format!("rollback {} one 1.0", id());
    assert_eq!(answer(&b, &line), refused("rollback_target_changed"));
    assert_eq!(b.stored(), stored);
    assert_eq!(b.outcomes(), outcomes);
    assert!(b.status("one").job.is_none());
    b.runs("one", "1.2");

    let request = id();
    b.service()
        .rollback_expecting(&request, "one", "1.1")
        .unwrap();
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.1");
}

#[test]
fn an_open_job_is_busy_before_the_target_is_compared() {
    let b = Bench::new(&["one"]);
    b.fault("one", "stall system 3000");
    let first = id();
    b.service().install(&first, "one", "1.1").unwrap();
    b.stalled("one");
    assert_eq!(b.status("one").previous, None);
    let stored = b.stored();
    assert_eq!(
        b.service().rollback_expecting(&id(), "one", "1.0"),
        Err(Denied::Busy)
    );
    assert_eq!(b.stored(), stored);
    b.release("one");
    assert_eq!(b.finish(&first), None);

    b.fault("one", "stall system 3000");
    let second = id();
    b.service().install(&second, "one", "1.2").unwrap();
    b.stalled("one");
    let stored = b.stored();
    for expected in ["1.0", "1.1"] {
        assert_eq!(
            b.service().rollback_expecting(&id(), "one", expected),
            Err(Denied::Busy),
            "{expected}"
        );
    }
    assert_eq!(b.stored(), stored);
    b.release("one");
    assert_eq!(b.finish(&second), None);
    b.runs("one", "1.2");
}

#[test]
fn an_absent_retained_build_is_refused_whatever_is_expected() {
    let b = Bench::new(&["one"]);
    let stored = b.stored();
    for expected in ["1.0", "1.1", "unregistered"] {
        assert_eq!(
            b.service().rollback_expecting(&id(), "one", expected),
            Err(Denied::NothingToRollBackTo),
            "{expected}"
        );
    }
    let line = format!("rollback {} one 1.1", id());
    assert_eq!(answer(&b, &line), refused("nothing_to_roll_back_to"));
    assert_eq!(b.stored(), stored);
    assert!(b.outcomes().is_empty());
}

#[test]
fn an_expected_version_that_is_not_a_name_is_malformed() {
    let b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let stored = b.stored();
    let long = "a".repeat(65);
    for expected in ["", "-1.0", ".1.0", "1.0 ", "1 0", "1.0\n", "1.0é", &long] {
        assert_eq!(
            b.service().rollback_expecting(&id(), "one", expected),
            Err(Denied::Malformed),
            "{expected:?}"
        );
    }
    let request = id();
    for line in [
        format!("rollback {request} one "),
        format!("rollback {request} one -1.0"),
        format!("rollback {request} one 1.0 "),
        format!("rollback {request} one 1.0 1.0"),
        "rollback 1 one 1.0".to_owned(),
    ] {
        assert_eq!(answer(&b, &line), refused("malformed"), "{line:?}");
    }
    assert_eq!(
        b.service().rollback_expecting(&id(), "nobody", "1.0"),
        Err(Denied::UnknownDevice)
    );
    assert_eq!(b.stored(), stored);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn a_repeated_guarded_request_is_one_job_before_and_after_a_restart() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let request = id();
    let line = format!("rollback {request} one 1.0");
    assert_eq!(answer(&b, &line), OK);
    assert_eq!(answer(&b, &line), OK);
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.0");
    assert_eq!(b.status("one").previous.as_deref(), Some("1.1"));
    let outcomes = b.outcomes();
    assert_eq!(outcomes, [Outcome::Committed; 2]);

    assert_eq!(answer(&b, &line), OK);
    assert_eq!(
        b.service().rollback_expecting(&request, "one", "1.1"),
        Err(Denied::RequestReused)
    );
    assert_eq!(
        b.service().install(&request, "one", "1.0"),
        Err(Denied::RequestReused)
    );
    assert_eq!(b.outcomes(), outcomes);

    restart(&mut b);
    b.runs("one", "1.0");
    assert_eq!(answer(&b, &line), OK);
    assert_eq!(
        b.service().progress(&request),
        Some(Progress::Finished(None))
    );
    assert!(b.status("one").job.is_none());
    assert_eq!(b.outcomes(), outcomes);
}

#[test]
fn the_three_field_rollback_keeps_following_the_retained_build() {
    let b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let request = id();
    assert_eq!(answer(&b, &format!("rollback {request} one")), OK);
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.0");
    assert_eq!(b.install("one", "1.2"), None);
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
    assert_eq!(b.outcomes(), [Outcome::Committed; 4]);
}
