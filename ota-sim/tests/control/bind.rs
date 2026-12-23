use std::fs;
use std::time::Duration;

use bootctl::confirm::SigningKey;
use bootctl::control::Outcome;
use bootctl::identity::{BuildIdentity, hex};
use otactl::journal::{IDLE_HEADER, Journal, OPEN_HEADER};
use otactl::registry::Registry;
use otactl::service::{Service, Settings, StartError};

use super::{Bench, id};

fn open(b: &Bench) -> Result<Service, StartError> {
    let registry = Registry::load(&b.dir.join("registry")).unwrap();
    let settings = Settings {
        idle: Duration::from_millis(60),
        step: Duration::from_millis(15),
        link_timeout: Duration::from_secs(20),
        prepare_limit: Duration::from_secs(5),
        ..Settings::default()
    };
    Service::open(&b.dir, registry, SigningKey::from_bytes(&[7; 32]), settings)
}

pub(super) fn refusal(b: &Bench) -> String {
    match open(b) {
        Err(e) => e.0,
        Ok(_) => panic!("the service opened"),
    }
}

fn device_key(b: &Bench) -> [u8; 32] {
    let registry = Registry::load(&b.dir.join("registry")).unwrap();
    registry.device("one").unwrap().key
}

fn assert_bound(b: &Bench, request: &str, version: &str, build: BuildIdentity) {
    let journal = Journal::open(&b.dir.join("journal")).unwrap();
    let job = journal.entries().job("one").unwrap();
    assert_eq!(
        (job.request.as_str(), job.version.as_str()),
        (request, version)
    );
    assert_eq!(job.key, device_key(b));
    assert_eq!(job.build, build);
    assert!(!job.sent && job.from.is_none());
}

pub(super) fn accepted_install(b: &mut Bench, version: &str) -> String {
    b.stop();
    let service = open(b).unwrap();
    let request = id();
    service.install(&request, "one", version).unwrap();
    assert_bound(b, &request, version, b.package(version).identity);
    request
}

pub(super) fn accepted_rollback(b: &mut Bench, version: &str) -> String {
    b.stop();
    let service = open(b).unwrap();
    let request = id();
    service.rollback(&request, "one").unwrap();
    assert_bound(b, &request, version, b.package(version).identity);
    request
}

fn rewrite(b: &Bench, mut edit: impl FnMut(&[&str]) -> Option<String>) {
    let path = b.dir.join("registry");
    let text = fs::read_to_string(&path).unwrap();
    let mut out = String::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        if let Some(line) = edit(&fields) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    fs::write(path, out).unwrap();
}

fn exchange(b: &Bench, first: &str, second: &str) {
    rewrite(b, |fields| {
        let mut fields = fields.to_vec();
        if fields[0] == "build" {
            if fields[1] == first {
                fields[1] = second;
            } else if fields[1] == second {
                fields[1] = first;
            }
        }
        Some(fields.join(" "))
    });
}

fn forget_version(b: &Bench, version: &str) {
    rewrite(b, |fields| match fields[0] {
        "build" if fields[1] == version => None,
        "device" => {
            let kept: Vec<&str> = fields[5].split(',').filter(|v| *v != version).collect();
            let kept = kept.join(",");
            let mut fields = fields.to_vec();
            fields[5] = &kept;
            Some(fields.join(" "))
        }
        _ => Some(fields.join(" ")),
    });
}

fn unlist_version(b: &Bench, version: &str) {
    rewrite(b, |fields| match fields[0] {
        "device" => {
            let kept: Vec<&str> = fields[5].split(',').filter(|v| *v != version).collect();
            let kept = kept.join(",");
            let mut fields = fields.to_vec();
            fields[5] = &kept;
            Some(fields.join(" "))
        }
        _ => Some(fields.join(" ")),
    });
}

fn forget_device(b: &Bench) {
    rewrite(b, |fields| {
        (fields[0] != "device").then(|| fields.join(" "))
    });
}

fn rekey(b: &Bench) -> (String, String) {
    let new = hex(&SigningKey::from_bytes(&[3; 32]).verifying_key().to_bytes());
    let mut old = String::new();
    rewrite(b, |fields| {
        let mut fields = fields.to_vec();
        if fields[0] == "device" {
            old = fields[2].to_owned();
            fields[2] = &new;
        }
        Some(fields.join(" "))
    });
    (old, new)
}

pub(super) fn state(b: &Bench) -> [Vec<u8>; 2] {
    ["journal", "ledger"].map(|f| fs::read(b.dir.join(f)).unwrap())
}

pub(super) fn untouched(b: &Bench) -> (Vec<Outcome>, Vec<String>, u32) {
    (b.outcomes(), b.trials("one"), b.boots("one"))
}

fn refused(b: &Bench, change: impl FnOnce(&Bench)) -> String {
    let original = fs::read(b.dir.join("registry")).unwrap();
    let before = (state(b), untouched(b));
    change(b);
    let message = refusal(b);
    assert_eq!((state(b), untouched(b)), before);
    fs::write(b.dir.join("registry"), original).unwrap();
    message
}

fn running(b: &Bench) -> BuildIdentity {
    let seen = b
        .wait("one", "observed", |s| s.seen.is_some())
        .seen
        .unwrap();
    *seen.running.build()
}

fn without_binding(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let mut fields: Vec<&str> = line.split(' ').collect();
        if fields[0] == "job" {
            fields.truncate(8);
        }
        out.push_str(&fields.join(" "));
        out.push('\n');
    }
    out.replacen(OPEN_HEADER, IDLE_HEADER, 1)
}

#[test]
fn install_with_an_unchanged_registry_installs_the_accepted_build() {
    let mut b = Bench::new(&["one"]);
    let accepted = b.package("1.2").identity;
    let request = accepted_install(&mut b, "1.2");
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), accepted);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn install_is_refused_when_its_name_is_reassigned_to_another_listed_build() {
    let mut b = Bench::new(&["one"]);
    let accepted = b.package("1.2").identity;
    let request = accepted_install(&mut b, "1.2");
    let message = refused(&b, |b| exchange(b, "1.1", "1.2"));
    assert!(
        message.contains("another build for version 1.2 of one"),
        "{message}"
    );
    assert!(message.contains("original registry"), "{message}");
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), accepted);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn install_is_refused_when_its_name_is_reassigned_to_a_build_the_device_does_not_list() {
    let mut b = Bench::knowing(&["one"], &["1.0", "1.1", "1.2"]);
    let accepted = b.package("1.2").identity;
    let request = accepted_install(&mut b, "1.2");
    let message = refused(&b, |b| exchange(b, "1.2", "sick"));
    assert!(
        message.contains("another build for version 1.2 of one"),
        "{message}"
    );
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), accepted);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn install_is_refused_when_its_device_or_version_is_missing() {
    let mut b = Bench::new(&["one"]);
    let accepted = b.package("1.2").identity;
    let request = accepted_install(&mut b, "1.2");
    let changes: [fn(&Bench); 3] = [
        |b| forget_version(b, "1.2"),
        |b| unlist_version(b, "1.2"),
        forget_device,
    ];
    for change in changes {
        let message = refused(&b, change);
        assert!(
            message.contains("registry lacks one or its version 1.2"),
            "{message}"
        );
    }
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), accepted);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn install_is_refused_when_the_device_key_changes_and_no_key_is_printed() {
    let mut b = Bench::new(&["one"]);
    let accepted = b.package("1.2").identity;
    let request = accepted_install(&mut b, "1.2");
    let mut keys = None;
    let message = refused(&b, |b| keys = Some(rekey(b)));
    let (old, new) = keys.unwrap();
    assert!(message.contains("another public key for one"), "{message}");
    assert!(message.contains("original registry"), "{message}");
    for key in [old, new] {
        for part in [&key[..], &key[..16], &key[48..]] {
            assert!(!message.contains(part), "{message}");
            assert!(!format!("{message:?}").contains(part));
        }
    }
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), accepted);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn rollback_with_an_unchanged_registry_returns_to_the_retained_build() {
    let mut b = Bench::new(&["one"]);
    let retained = b.package("1.0").identity;
    assert_eq!(b.install("one", "1.1"), None);
    let request = accepted_rollback(&mut b, "1.0");
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), retained);
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
}

#[test]
fn rollback_is_refused_when_its_name_is_reassigned() {
    let mut b = Bench::new(&["one"]);
    let retained = b.package("1.0").identity;
    assert_eq!(b.install("one", "1.1"), None);
    let request = accepted_rollback(&mut b, "1.0");
    let message = refused(&b, |b| exchange(b, "1.0", "1.2"));
    assert!(
        message.contains("another build for version 1.0 of one"),
        "{message}"
    );
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), retained);
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
}

#[test]
fn rollback_is_refused_when_its_version_or_device_key_changes() {
    let mut b = Bench::new(&["one"]);
    let retained = b.package("1.0").identity;
    assert_eq!(b.install("one", "1.1"), None);
    let request = accepted_rollback(&mut b, "1.0");
    let message = refused(&b, |b| forget_version(b, "1.0"));
    assert!(
        message.contains("registry lacks one or its version 1.0"),
        "{message}"
    );
    let message = refused(&b, |b| {
        rekey(b);
    });
    assert!(message.contains("another public key for one"), "{message}");
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), retained);
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
}

#[test]
fn a_registry_change_while_no_job_is_open_is_accepted_and_bound_by_the_next_job() {
    let mut b = Bench::new(&["one"]);
    let renamed = b.package("1.1").identity;
    b.stop();
    exchange(&b, "1.1", "1.2");
    let service = open(&b).unwrap();
    let request = id();
    service.install(&request, "one", "1.2").unwrap();
    drop(service);
    assert_bound(&b, &request, "1.2", renamed);
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), renamed);
}

#[test]
fn an_idle_journal_is_version_2_and_keeps_its_previous_and_history_through_the_next_job() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.stop();
    let path = b.dir.join("journal");
    let idle = fs::read_to_string(&path).unwrap();
    assert!(idle.starts_with(&format!("{IDLE_HEADER}\n")));
    assert!(idle.contains("previous one 1.0\n"));
    assert!(idle.contains("done one "));
    assert!(!idle.contains("job "));
    let service = open(&b).unwrap();
    let status = service.status().remove(0);
    assert_eq!(status.previous.as_deref(), Some("1.0"));
    let last = status.last.unwrap();
    assert_eq!((last.version.as_str(), last.error), ("1.1", None));
    assert_eq!(fs::read_to_string(&path).unwrap(), idle);
    let request = id();
    service.rollback(&request, "one").unwrap();
    drop(service);
    let busy = fs::read_to_string(&path).unwrap();
    assert!(busy.starts_with(&format!("{OPEN_HEADER}\n")));
    assert!(busy.contains("previous one 1.0\n"));
    assert!(busy.contains(&idle.lines().last().unwrap().to_owned()));
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.entries().done.len(), 1);
    assert_bound(&b, &request, "1.0", b.package("1.0").identity);
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), b.package("1.0").identity);
    b.stop();
    let after = fs::read_to_string(&path).unwrap();
    assert!(after.starts_with(&format!("{IDLE_HEADER}\n")));
    assert!(!after.contains("job "));
    assert!(after.contains("previous one 1.1\n"));
}

#[test]
fn a_version_2_journal_with_an_open_job_is_refused_and_not_rewritten() {
    let mut b = Bench::new(&["one"]);
    let request = accepted_install(&mut b, "1.2");
    let path = b.dir.join("journal");
    let current = fs::read_to_string(&path).unwrap();
    let old = without_binding(&current);
    assert_ne!(old, current);
    fs::write(&path, &old).unwrap();
    let before = (state(&b), untouched(&b));
    let message = refusal(&b);
    assert!(message.contains("format 2"), "{message}");
    assert!(message.contains("original registry"), "{message}");
    assert_eq!((state(&b), untouched(&b)), before);
    assert_eq!(fs::read_to_string(&path).unwrap(), old);
    fs::write(&path, current).unwrap();
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn version_1_is_still_refused() {
    let mut b = Bench::new(&["one"]);
    b.stop();
    let path = b.dir.join("journal");
    let old = fs::read_to_string(&path)
        .unwrap()
        .replacen(IDLE_HEADER, "opendot-ota-journal 1", 1);
    fs::write(&path, &old).unwrap();
    let before = state(&b);
    let message = refusal(&b);
    assert!(message.contains("damaged"), "{message}");
    assert_eq!(state(&b), before);
    assert_eq!(fs::read_to_string(&path).unwrap(), old);
}

#[test]
fn a_malformed_or_truncated_binding_is_refused_without_a_write() {
    let mut b = Bench::new(&["one"]);
    let request = accepted_install(&mut b, "1.2");
    let path = b.dir.join("journal");
    let current = fs::read_to_string(&path).unwrap();
    let line = current.lines().find(|l| l.starts_with("job ")).unwrap();
    let fields: Vec<&str> = line.split(' ').collect();
    assert_eq!(fields.len(), 12);
    let with = |index: usize, value: &str| {
        let mut changed = fields.clone();
        changed[index] = value;
        current.replace(line, &changed.join(" "))
    };
    let upper = fields[9].to_uppercase();
    assert_ne!(upper, fields[9]);
    let variants = [
        current[..current.len() - 1].to_owned(),
        current.replace(line, &line[..line.len() - 1]),
        current.replace(line, &fields[..11].join(" ")),
        current.replace(line, &fields[..8].join(" ")),
        current.replace(line, &format!("{line} {}", fields[8])),
        with(8, &"g".repeat(64)),
        with(8, &fields[8][2..]),
        with(9, &upper),
        with(10, "08192"),
        with(10, "+8192"),
        with(10, "-1"),
        with(10, "x"),
        with(11, &fields[11][..63]),
    ];
    for variant in variants {
        assert_ne!(variant, current);
        fs::write(&path, &variant).unwrap();
        let before = state(&b);
        let message = refusal(&b);
        assert!(message.contains("damaged"), "{message}");
        assert_eq!(state(&b), before);
        assert_eq!(fs::read_to_string(&path).unwrap(), variant);
    }
    fs::write(&path, current).unwrap();
    b.start();
    assert_eq!(b.finish(&request), None);
}

fn departed_from(b: &Bench, version: &str, build: BuildIdentity) {
    let journal = Journal::open(&b.dir.join("journal")).unwrap();
    let job = journal.entries().job("one").unwrap();
    assert_eq!(job.from, Some((version.to_owned(), build)));
}

#[test]
fn a_started_install_is_refused_when_only_the_names_of_its_source_build_change() {
    let mut b = Bench::new(&["one"]);
    let source = b.package("1.0").identity;
    let accepted = b.package("1.2").identity;
    let request = id();
    b.fault("one", "lose-request try 100000");
    b.service().install(&request, "one", "1.2").unwrap();
    b.lost("one", "try");
    b.stop();
    assert_eq!(b.outcomes(), [Outcome::Started]);
    departed_from(&b, "1.0", source);
    let message = refused(&b, |b| exchange(b, "1.0", "1.1"));
    assert!(
        message.contains("another build for version 1.0 of one"),
        "{message}"
    );
    assert!(message.contains("departed from"), "{message}");
    assert!(message.contains("original registry"), "{message}");
    let message = refused(&b, |b| forget_version(b, "1.0"));
    assert!(
        message.contains("registry lacks version 1.0 of one"),
        "{message}"
    );
    b.release("one");
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), accepted);
    b.runs("one", "1.2");
    assert_eq!(b.status("one").previous.as_deref(), Some("1.0"));
    assert_eq!(b.rollback("one"), None);
    assert_eq!(running(&b), source);
    b.runs("one", "1.0");
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
}

#[test]
fn a_started_rollback_is_refused_when_only_the_names_of_its_source_build_change() {
    let mut b = Bench::new(&["one"]);
    let retained = b.package("1.0").identity;
    let source = b.package("1.1").identity;
    assert_eq!(b.install("one", "1.1"), None);
    let request = id();
    b.fault("one", "lose-request try-retained 100000");
    b.service().rollback(&request, "one").unwrap();
    b.lost("one", "try-retained");
    b.stop();
    assert_eq!(b.outcomes(), [Outcome::Committed, Outcome::Started]);
    departed_from(&b, "1.1", source);
    let message = refused(&b, |b| exchange(b, "1.1", "1.2"));
    assert!(
        message.contains("another build for version 1.1 of one"),
        "{message}"
    );
    assert!(message.contains("departed from"), "{message}");
    b.release("one");
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(running(&b), retained);
    b.runs("one", "1.0");
    assert_eq!(b.status("one").previous.as_deref(), Some("1.1"));
    assert_eq!(b.rollback("one"), None);
    assert_eq!(running(&b), source);
    b.runs("one", "1.1");
    assert_eq!(b.outcomes(), [Outcome::Committed; 3]);
}

#[test]
fn the_journal_stays_version_3_until_the_last_device_finishes_its_job() {
    let b = Bench::new(&["one", "two"]);
    let text = || fs::read_to_string(b.dir.join("journal")).unwrap();
    assert!(text().starts_with(&format!("{IDLE_HEADER}\n")));
    b.fault("one", "stall fit 100");
    let request = id();
    b.service().install(&request, "one", "1.1").unwrap();
    b.stalled("one");
    assert!(text().starts_with(&format!("{OPEN_HEADER}\n")));
    assert_eq!(b.install("two", "1.2"), None);
    let middle = text();
    assert!(middle.starts_with(&format!("{OPEN_HEADER}\n")));
    assert!(middle.contains("\njob one "));
    assert!(!middle.contains("\njob two "));
    assert!(middle.contains("previous two 1.0\n"));
    assert!(middle.contains("\ndone two "));
    b.release("one");
    assert_eq!(b.finish(&request), None);
    let last = text();
    assert!(last.starts_with(&format!("{IDLE_HEADER}\n")));
    assert!(!last.contains("job "));
    assert!(last.contains("previous one 1.0\n"));
    assert!(last.contains("previous two 1.0\n"));
    assert!(last.contains("\ndone one "));
    assert!(last.contains("\ndone two "));
    let journal = Journal::open(&b.dir.join("journal")).unwrap();
    assert_eq!(journal.entries().done.len(), 2);
}
