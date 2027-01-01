use super::*;

const PRODUCTION: &str = "supervisor";

fn sockets() -> Vec<String> {
    let text = fs::read_to_string("/proc/net/unix").unwrap();
    text.lines()
        .filter_map(|l| l.split_once("@opendot/").map(|(_, name)| name.to_owned()))
        .collect()
}

impl Bench {
    fn supervisor_fault(&self, text: &str) {
        faults::arm(&self.dir.join("one/supervisor-fault"), text).unwrap();
    }

    fn supervisor_fault_left(&self) -> String {
        fs::read_to_string(self.dir.join("one/supervisor-fault")).unwrap()
    }

    fn settled(&self) -> String {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(line) = self.trials("one").first() {
                return line.clone();
            }
            assert!(Instant::now() < end, "never settled");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn committed_once(&self, boots: u32, seq: u32) {
        self.runs("one", "1.1");
        assert_eq!(self.named("one"), [Some(Slot::B); 2]);
        assert_eq!(self.record("one").seq, seq);
        assert_eq!(self.boots("one"), boots);
        assert_eq!(self.outcomes(), [Outcome::Committed]);
    }
}

#[test]
fn a_lost_message_is_asked_again_and_the_commit_is_not_repeated() {
    for fault in [
        "lose-reply committed",
        "lose-request committed",
        "lose-reply check",
        "lose-request check",
    ] {
        let b = Bench::new(&["one"]);
        b.supervisor_fault(&format!("{fault} 2"));
        let seq = b.record("one").seq + 2;
        assert_eq!(b.install("one", "1.1"), None, "{fault}");
        assert!(b.settled().ends_with(" committed yes"), "{fault}");
        assert_eq!(b.supervisor_fault_left(), format!("{fault} 0"));
        b.committed_once(2, seq);
        assert_eq!(b.install("one", "1.2"), None, "{fault}");
        b.runs("one", "1.2");
    }
}

#[test]
fn an_unclear_commit_is_repaired_and_then_settled_in_the_same_boot() {
    for op in [3, 5, 6] {
        let b = Bench::new(&["one"]);
        b.record_faults("one", &format!("commit 9 {op} read-fails\n"));
        b.supervisor_fault("lose-reply committed 1");
        let seq = b.record("one").seq + 2;
        assert_eq!(b.install("one", "1.1"), None, "{op}");
        assert!(b.settled().ends_with(" committed yes"), "{op}");
        assert_eq!(b.supervisor_fault_left(), "lose-reply committed 0");
        assert_eq!(
            b.record_faults_left("one"),
            format!("commit 8 {op} read-fails\n")
        );
        b.committed_once(2, seq);
    }
}

#[test]
fn a_supervisor_that_never_hears_of_the_commit_restarts_into_the_committed_slot() {
    let b = Bench::new(&["one"]);
    b.supervisor_fault("lose-request committed 1000000");
    let seq = b.record("one").seq + 2;
    assert_eq!(b.install("one", "1.1"), None);
    b.committed_once(2, seq);
    assert!(b.trials("one").is_empty());
    b.conditions("one", &[("speed", "300")]);
    assert!(b.settled().ends_with(" fed 895.00 committed yes"));
    b.wait("one", "a normal boot", |s| {
        s.seen
            .is_some_and(|s| s.committed && s.running.boot().reason == BootReason::Normal)
    });
    b.committed_once(3, seq);
}

#[test]
fn a_supervisor_whose_answers_are_lost_has_lifted_its_limit() {
    let b = Bench::new(&["one"]);
    b.supervisor_fault("lose-reply committed 1000000");
    let seq = b.record("one").seq + 2;
    assert_eq!(b.install("one", "1.1"), None);
    b.conditions("one", &[("speed", "300")]);
    b.until_uptime(1200.0);
    assert!(b.trials("one").is_empty());
    b.committed_once(2, seq);
    b.supervisor_fault("lose-reply committed 0");
    assert!(b.settled().ends_with(" committed yes"));
    b.committed_once(2, seq);
}

#[test]
fn power_lost_before_the_supervisor_is_told_costs_nothing() {
    let mut b = Bench::new(&["one"]);
    b.supervisor_fault("lose-request committed 1000000");
    let seq = b.record("one").seq + 2;
    assert_eq!(b.install("one", "1.1"), None);
    b.power_off("one");
    b.power_on("one");
    b.wait("one", "a normal boot", |s| {
        s.seen
            .is_some_and(|s| s.committed && s.running.boot().reason == BootReason::Normal)
    });
    b.committed_once(3, seq);
    assert!(b.trials("one").is_empty());
    assert_eq!(fs::read_dir(&b.boards).unwrap().count(), 0);
}

#[test]
fn every_trial_has_a_socket_of_its_own() {
    let b = Bench::new(&["one", "two"]);
    for name in ["one", "two"] {
        b.conditions(name, &[("agent", "no"), ("speed", "20")]);
    }
    let requests = ["one", "two"].map(|name| {
        let r = id();
        b.service().install(&r, name, "1.1").unwrap();
        r
    });
    for (name, child) in &b.devices {
        let own = format!("sim/{}/", child.as_ref().unwrap().id());
        let end = Instant::now() + Duration::from_secs(60);
        while sockets().iter().filter(|s| s.starts_with(&own)).count() != 1 {
            assert!(Instant::now() < end, "{name}: {:?}", sockets());
            thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(!sockets().iter().any(|s| s == PRODUCTION));
    for name in ["one", "two"] {
        b.conditions(name, &[("agent", "yes")]);
    }
    for (name, r) in ["one", "two"].into_iter().zip(requests) {
        assert_eq!(b.finish(&r), None);
        b.runs(name, "1.1");
    }
}
