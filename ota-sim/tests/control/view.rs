use super::*;

use bootctl::control::{Controller, Order};
use otactl::journal::{Done, Entries, Job, Op};

fn noted(s: &DeviceStatus, text: &str) -> bool {
    s.note.as_deref().is_some_and(|n| n.contains(text))
}

fn damaged_fit(b: &Bench, slot: Slot) {
    let path = b.dir.join("one/volumes").join(Part::Fit.volume(slot));
    fs::write(path, b"damaged").unwrap();
}

fn finished(op: Op, version: &str, error: Option<&str>) -> Done {
    Done {
        device: "one".to_owned(),
        request: id(),
        op,
        version: version.to_owned(),
        error: error.map(str::to_owned),
    }
}

fn open_job(b: &Bench, op: Op, version: &str, attempts_before: usize) -> Job {
    let registry = Registry::load(&b.dir.join("registry")).unwrap();
    Job {
        device: "one".to_owned(),
        key: registry.device("one").unwrap().key,
        request: id(),
        op,
        version: version.to_owned(),
        build: b.package(version).identity,
        attempts_before,
        from: None,
        sent: false,
    }
}

fn idle_service(b: &mut Bench, failed: &[&str], journal: impl FnOnce(&mut Entries)) -> Service {
    b.stop();
    let registry = Registry::load(&b.dir.join("registry")).unwrap();
    let device = registry.device("one").unwrap().key;
    let mut control = Controller::new(
        SigningKey::from_bytes(&[7; 32]),
        Ledger::open(&b.dir.join("ledger")).unwrap(),
    );
    for version in failed {
        let order = Order {
            device,
            from_boot: [5; 16],
            slot: Slot::A,
            seq: 1,
            build: b.package(version).identity,
        };
        control.begin(&order).unwrap();
        control.abandon(&device).unwrap();
    }
    drop(control);
    Journal::open(&b.dir.join("journal"))
        .unwrap()
        .update(journal)
        .unwrap();
    let key = SigningKey::from_bytes(&[7; 32]);
    Service::open(&b.dir, registry, key, Settings::default()).unwrap()
}

fn only(service: &Service) -> DeviceStatus {
    let mut all = service.status();
    assert_eq!(all.len(), 1);
    all.remove(0)
}

#[test]
fn a_postcommit_fallback_reports_the_update_as_reverted() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    assert!(!b.status("one").reverted);
    b.power_off("one");
    damaged_fit(&b, Slot::B);
    b.power_on("one");
    b.wait("one", "fallback", |s| {
        s.reverted && s.running.as_deref() == Some("1.0")
    });
    let fell = b.status("one");
    assert!(fell.job.is_none() && !fell.trial_open);
    let last = fell.last.unwrap();
    assert_eq!((last.version.as_str(), last.error), ("1.1", None));
    assert_eq!(fell.blocked, ["1.1"]);
    assert_eq!(b.outcomes(), [Outcome::Failed]);
    b.stop();
    b.start();
    b.wait("one", "observed again", |s| s.seen.is_some());
    let restarted = b.status("one");
    assert!(restarted.reverted && restarted.job.is_none());
    assert_eq!(b.outcomes(), [Outcome::Failed]);
}

#[test]
fn a_newer_job_that_owns_the_failed_attempt_leaves_the_last_update_unreverted() {
    let mut b = Bench::new(&["one"]);
    let job = Job {
        sent: true,
        ..open_job(&b, Op::Install, "1.2", 1)
    };
    let service = idle_service(&mut b, &["1.1", "1.2"], |e| {
        e.finish(finished(Op::Install, "1.1", None));
        e.jobs.push(job);
    });
    let s = only(&service);
    assert_eq!(s.blocked, ["1.1", "1.2"]);
    assert_eq!(s.job.unwrap().version, "1.2");
    assert_eq!(s.last.unwrap().version, "1.1");
    assert!(!s.trial_open);
    assert!(!s.reverted);
}

#[test]
fn a_fallback_stays_reverted_while_a_newer_job_has_no_attempt() {
    let mut b = Bench::new(&["one"]);
    let job = open_job(&b, Op::Install, "1.2", 1);
    let service = idle_service(&mut b, &["1.1"], |e| {
        e.finish(finished(Op::Install, "1.1", None));
        e.jobs.push(job);
    });
    let s = only(&service);
    assert_eq!(s.blocked, ["1.1"]);
    assert_eq!(s.job.unwrap().version, "1.2");
    assert!(s.reverted);
}

#[test]
fn an_unobserved_device_keeps_the_rollback_offer_of_the_journal() {
    let mut b = Bench::new(&["one"]);
    let service = idle_service(&mut b, &[], |e| {
        e.finish(finished(Op::Install, "1.1", None));
        e.previous.insert("one".to_owned(), "1.0".to_owned());
    });
    let s = only(&service);
    assert!(s.seen.is_none() && !s.reachable);
    assert_eq!(s.previous.as_deref(), Some("1.0"));
    assert_eq!(service.rollback(&id(), "one"), Ok(()));
    let job = only(&service).job.unwrap();
    assert_eq!((job.op, job.version.as_str()), (Op::Rollback, "1.0"));
}

#[test]
fn an_abandoned_rollback_that_lands_does_not_offer_the_running_build() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
    assert_eq!(b.status("one").previous.as_deref(), Some("1.0"));
    let retained = b.pair("one", Slot::A);
    let running = b.pair("one", Slot::B);
    b.conditions("one", &[("speed", "20")]);
    b.record_faults("one", "commit 9 4 write-fails\n");
    let r = id();
    b.service().rollback(&r, "one").unwrap();
    b.wait("one", "undecided", |s| noted(s, "commit_undecided"));
    assert!(b.status("one").seen.unwrap().undecided);
    assert!(matches!(
        b.named("one"),
        [Some(Slot::A), Some(Slot::B)] | [Some(Slot::B), Some(Slot::A)]
    ));
    assert_eq!(b.service().abandon(&id(), "one", &r), Ok(()));
    assert_eq!(b.finish(&r), some("abandoned"));
    let abandoned = b.status("one");
    assert_eq!(abandoned.running.as_deref(), Some("1.0"));
    assert_eq!(abandoned.blocked, ["1.0"]);
    assert_eq!(abandoned.previous, None);
    b.conditions("one", &[("speed", "500")]);
    let repaired = b.wait("one", "repaired to the rollback target", |s| {
        s.running.as_deref() == Some("1.0") && s.seen.is_some_and(|x| x.committed)
    });
    assert_eq!(repaired.previous, None);
    assert_eq!(b.named("one"), [Some(Slot::A); 2]);
    assert_eq!(b.pair("one", Slot::A), retained);
    assert_eq!(b.pair("one", Slot::B), running);
    assert_eq!(b.record_faults_left("one"), "commit 8 4 write-fails\n");
    assert_eq!(b.outcomes(), [Outcome::Committed, Outcome::Failed]);
    b.stop();
    let journal = Journal::open(&b.dir.join("journal")).unwrap();
    assert_eq!(
        journal.entries().previous.get("one").map(String::as_str),
        Some("1.0")
    );
    drop(journal);
    b.start();
    let restarted = b.wait("one", "observed again", |s| {
        s.running.as_deref() == Some("1.0") && s.seen.is_some_and(|x| x.committed)
    });
    assert_eq!(restarted.previous, None);
    assert_eq!(
        b.service().rollback(&id(), "one"),
        Err(Denied::NothingToRollBackTo)
    );
    b.service().allow_retry(&id(), "one", "1.0").unwrap();
    assert_eq!(b.status("one").previous, None);
    assert_eq!(
        b.service().rollback(&id(), "one"),
        Err(Denied::NothingToRollBackTo)
    );
    assert_eq!(b.pair("one", Slot::A), retained);
    assert_eq!(b.pair("one", Slot::B), running);
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
    assert_eq!(b.status("one").previous.as_deref(), Some("1.0"));
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
}

#[test]
fn a_postcommit_fallback_does_not_offer_the_build_it_fell_back_to() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    assert_eq!(b.status("one").previous.as_deref(), Some("1.0"));
    b.power_off("one");
    damaged_fit(&b, Slot::B);
    b.power_on("one");
    let fell = b.wait("one", "fallback", |s| {
        s.reverted && s.running.as_deref() == Some("1.0")
    });
    assert_eq!(fell.previous, None);
    assert_eq!(
        b.service().rollback(&id(), "one"),
        Err(Denied::NothingToRollBackTo)
    );
    b.power_off("one");
    let silent = b.wait("one", "silent", |s| !s.reachable);
    assert_eq!(silent.running.as_deref(), Some("1.0"));
    assert_eq!(silent.previous, None);
    assert_eq!(
        b.service().rollback(&id(), "one"),
        Err(Denied::NothingToRollBackTo)
    );
}
