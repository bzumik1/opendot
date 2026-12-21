use std::fs;

use bootctl::control::Outcome;
use otactl::api;
use otactl::journal::{Journal, KEPT_PER_DEVICE};
use otactl::service::{Denied, Progress};

use super::{Bench, id, some};

const FAILING: &str = "crash";

fn bench(devices: &[&str]) -> Bench {
    let b = Bench::new(devices);
    fs::remove_file(&b.files(FAILING)[0]).unwrap();
    b
}

fn fail_installs(b: &Bench, device: &str, count: usize) {
    for _ in 0..count {
        assert_eq!(b.install(device, FAILING), some("build_not_available"));
    }
}

fn kept(b: &Bench, device: &str) -> usize {
    let journal = Journal::open(&b.dir.join("journal")).unwrap();
    let results = &journal.entries().done;
    results.iter().filter(|d| d.device == device).count()
}

fn restart(b: &mut Bench) {
    b.stop();
    b.start();
    b.wait("one", "observed again", |s| s.seen.is_some());
}

fn resend(b: &Bench, line: &str) {
    assert_eq!(api::answer(b.service(), line), "{\"ok\":true}");
}

fn assert_remembered(b: &Bench, request: &str, line: &str, outcomes: &[Outcome]) {
    resend(b, line);
    assert_eq!(
        b.service().progress(request),
        Some(Progress::Finished(None))
    );
    assert!(b.status("one").job.is_none());
    assert_eq!(b.outcomes(), outcomes);
}

#[test]
fn an_install_is_remembered_for_63_later_results_and_runs_again_after_64() {
    let mut b = bench(&["one", "two"]);
    let request = id();
    b.service().install(&request, "one", "1.1").unwrap();
    assert_eq!(b.finish(&request), None);
    assert_eq!(b.install("one", "1.2"), None);
    b.runs("one", "1.2");
    let settled = b.outcomes();
    let line = format!("install {request} one 1.1");

    fail_installs(&b, "two", KEPT_PER_DEVICE + 1);
    assert_eq!(kept(&b, "two"), KEPT_PER_DEVICE);
    assert_eq!(kept(&b, "one"), 2);
    fail_installs(&b, "one", KEPT_PER_DEVICE - 2);
    assert_eq!(kept(&b, "one"), KEPT_PER_DEVICE);
    assert_remembered(&b, &request, &line, &settled);
    assert_eq!(
        b.service().install(&request, "one", "1.2"),
        Err(Denied::RequestReused)
    );
    restart(&mut b);
    assert_remembered(&b, &request, &line, &settled);

    fail_installs(&b, "one", 1);
    assert_eq!(kept(&b, "one"), KEPT_PER_DEVICE);
    assert_eq!(b.service().progress(&request), None);
    restart(&mut b);
    assert_eq!(b.service().progress(&request), None);

    resend(&b, &line);
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.1");
    assert_eq!(b.outcomes(), [Outcome::Committed; 3]);
    assert_eq!(b.status("one").previous.as_deref(), Some("1.2"));
}

#[test]
fn a_rollback_is_remembered_for_63_later_results_and_then_aims_at_the_retained_build() {
    let b = bench(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let request = id();
    b.service().rollback(&request, "one").unwrap();
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.0");
    assert_eq!(b.install("one", "1.2"), None);
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
    assert_eq!(b.status("one").previous.as_deref(), Some("1.2"));
    let settled = b.outcomes();
    let line = format!("rollback {request} one");

    fail_installs(&b, "one", KEPT_PER_DEVICE - 3);
    assert_eq!(kept(&b, "one"), KEPT_PER_DEVICE);
    assert_remembered(&b, &request, &line, &settled);

    fail_installs(&b, "one", 1);
    assert_eq!(b.service().progress(&request), None);
    resend(&b, &line);
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.2");
    assert_eq!(b.outcomes(), [Outcome::Committed; 5]);
    assert_eq!(b.status("one").previous.as_deref(), Some("1.1"));
}

#[test]
fn a_forgotten_rollback_id_with_a_changed_target_is_refused_when_the_version_is_expected() {
    let mut b = bench(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let request = id();
    b.service()
        .rollback_expecting(&request, "one", "1.0")
        .unwrap();
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.0");
    assert_eq!(b.install("one", "1.2"), None);
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
    assert_eq!(b.status("one").previous.as_deref(), Some("1.2"));
    let settled = b.outcomes();
    let line = format!("rollback {request} one 1.0");

    fail_installs(&b, "one", KEPT_PER_DEVICE - 2);
    assert_eq!(kept(&b, "one"), KEPT_PER_DEVICE);
    assert_eq!(b.service().progress(&request), None);
    let stored = b.stored();
    let refused = "{\"ok\":false,\"error\":\"rollback_target_changed\"}";
    assert_eq!(api::answer(b.service(), &line), refused);
    restart(&mut b);
    assert_eq!(api::answer(b.service(), &line), refused);
    assert_eq!(b.service().progress(&request), None);
    assert!(b.status("one").job.is_none());
    assert_eq!(b.stored(), stored);
    assert_eq!(b.outcomes(), settled);
    b.runs("one", "1.1");

    let fresh = id();
    b.service()
        .rollback_expecting(&fresh, "one", "1.2")
        .unwrap();
    assert_eq!(b.finish(&fresh), None);
    b.runs("one", "1.2");
    assert_eq!(b.outcomes(), [Outcome::Committed; 5]);
}
