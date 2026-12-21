use std::fs;
use std::path::{Path, PathBuf};

use bootctl::control::Outcome;

use super::bind::{accepted_install, accepted_rollback, refusal, state, untouched};
use super::{Bench, id, some};

const MISMATCH: &str = "trial ledger does not match the open job of one";

fn file(b: &Bench, name: &str) -> Vec<u8> {
    fs::read(b.dir.join(name)).unwrap()
}

fn put(b: &Bench, name: &str, bytes: &[u8]) {
    fs::write(b.dir.join(name), bytes).unwrap();
}

fn held(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap().to_owned();
    name.push(".held");
    path.with_file_name(name)
}

fn withhold(b: &Bench, version: &str) -> [PathBuf; 2] {
    let files = b.files(version);
    for path in &files {
        fs::rename(path, held(path)).unwrap();
    }
    files
}

fn return_files(files: &[PathBuf; 2]) {
    for path in files {
        fs::rename(held(path), path).unwrap();
    }
}

fn job_fields(b: &Bench) -> Vec<String> {
    let text = fs::read_to_string(b.dir.join("journal")).unwrap();
    let line = text.lines().find(|l| l.starts_with("job one ")).unwrap();
    line.split(' ').map(str::to_owned).collect()
}

fn sent(b: &Bench) -> bool {
    job_fields(b)[7] == "sent"
}

fn edit_job(b: &Bench, mut change: impl FnMut(&mut Vec<String>)) {
    let path = b.dir.join("journal");
    let text = fs::read_to_string(&path).unwrap();
    let mut out = String::new();
    for line in text.lines() {
        let mut fields: Vec<String> = line.split(' ').map(str::to_owned).collect();
        if fields[0] == "job" {
            change(&mut fields);
        }
        out.push_str(&fields.join(" "));
        out.push('\n');
    }
    fs::write(path, out).unwrap();
}

fn refused_with(b: &Bench, why: &str) {
    let before = (state(b), untouched(b));
    let message = refusal(b);
    assert_eq!((state(b), untouched(b)), before);
    assert!(message.contains(MISMATCH), "{message}");
    assert!(message.contains(why), "{message}");
}

fn failed_before_its_order(b: &mut Bench, request: &str, version: &str) {
    let files = withhold(b, version);
    b.start();
    assert_eq!(b.finish(request), some("build_not_available"));
    return_files(&files);
}

#[test]
fn a_stale_open_journal_is_refused_after_another_build_took_its_ledger_index() {
    let mut b = Bench::new(&["one"]);
    let request = accepted_install(&mut b, "1.2");
    let stale = file(&b, "journal");
    failed_before_its_order(&mut b, &request, "1.2");
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
    b.stop();
    assert_eq!(b.outcomes(), [Outcome::Committed]);
    put(&b, "journal", &stale);
    refused_with(&b, "another build");
}

#[test]
fn a_stale_unsent_install_is_refused_after_a_later_request_installed_the_same_build() {
    let mut b = Bench::new(&["one"]);
    let request = accepted_install(&mut b, "1.2");
    let stale = file(&b, "journal");
    assert!(!sent(&b));
    failed_before_its_order(&mut b, &request, "1.2");
    assert_eq!(b.install("one", "1.2"), None);
    b.runs("one", "1.2");
    b.stop();
    assert_eq!(b.outcomes(), [Outcome::Committed]);
    put(&b, "journal", &stale);
    refused_with(&b, "never sent");
}

#[test]
fn a_recorded_attempt_after_a_restart_resumes_for_an_install_and_a_rollback() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.fault("one", "lose-request try 100000");
    let request = id();
    b.service().install(&request, "one", "1.2").unwrap();
    b.lost("one", "try");
    b.stop();
    assert_eq!(b.outcomes(), [Outcome::Committed, Outcome::Started]);
    assert!(sent(&b));
    b.fault("one", "lose-request try 2");
    b.start();
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.2");
    b.fault("one", "lose-request try-retained 100000");
    let request = id();
    b.service().rollback(&request, "one").unwrap();
    b.lost("one", "try-retained");
    b.stop();
    assert_eq!(
        b.outcomes(),
        [Outcome::Committed, Outcome::Committed, Outcome::Started]
    );
    assert!(!sent(&b));
    b.fault("one", "lose-request try-retained 2");
    b.start();
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.1");
    assert_eq!(b.outcomes(), [Outcome::Committed; 3]);
}

#[test]
fn a_sent_install_without_an_attempt_still_resolves_as_transfer_unknown() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.fault("one", "stall fit 0");
    let request = id();
    b.service().install(&request, "one", "1.2").unwrap();
    b.stalled("one");
    assert!(sent(&b));
    assert_eq!(job_fields(&b)[5], "1");
    b.crash_controller("one");
    assert_eq!(b.finish(&request), some("transfer_unknown"));
    b.wait("one", "back", |s| s.seen.is_some());
    b.runs("one", "1.1");
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn attempts_of_other_devices_do_not_move_the_index_of_a_job() {
    let mut b = Bench::new(&["one", "two"]);
    b.fault("one", "stall fit 0");
    let request = id();
    b.service().install(&request, "one", "1.1").unwrap();
    b.stalled("one");
    assert_eq!(b.install("two", "1.2"), None);
    assert_eq!(job_fields(&b)[5], "0");
    b.crash_controller("one");
    assert_eq!(b.finish(&request), some("transfer_unknown"));
    b.runs("two", "1.2");
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
}

#[test]
fn a_ledger_older_than_the_job_is_refused() {
    let mut b = Bench::new(&["one"]);
    let older = file(&b, "ledger");
    assert_eq!(b.install("one", "1.1"), None);
    accepted_install(&mut b, "1.2");
    assert_eq!(job_fields(&b)[5], "1");
    put(&b, "ledger", &older);
    refused_with(&b, "holds only 0");
}

#[test]
fn a_ledger_two_attempts_ahead_of_the_job_is_refused() {
    let mut b = Bench::new(&["one"]);
    let idle = file(&b, "journal");
    accepted_install(&mut b, "1.2");
    let stale = file(&b, "journal");
    put(&b, "journal", &idle);
    b.start();
    assert_eq!(b.install("one", "1.1"), None);
    assert_eq!(b.install("one", "1.2"), None);
    b.stop();
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
    put(&b, "journal", &stale);
    refused_with(&b, "2 attempts");
}

#[test]
fn an_attempt_still_open_before_the_job_is_refused() {
    let mut b = Bench::new(&["one"]);
    b.fault("one", "lose-request try 100000");
    let request = id();
    b.service().install(&request, "one", "1.1").unwrap();
    b.lost("one", "try");
    b.stop();
    assert_eq!(b.outcomes(), [Outcome::Started]);
    let open = file(&b, "ledger");
    b.fault("one", "lose-request try 2");
    b.start();
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.1");
    accepted_install(&mut b, "1.2");
    put(&b, "ledger", &open);
    refused_with(&b, "still open");
}

#[test]
fn a_rollback_that_claims_to_have_sent_a_build_is_refused() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let request = accepted_rollback(&mut b, "1.0");
    let genuine = file(&b, "journal");
    edit_job(&b, |fields| fields[7] = "sent".to_owned());
    refused_with(&b, "rollback never sends");
    put(&b, "journal", &genuine);
    b.start();
    assert_eq!(b.finish(&request), None);
    b.runs("one", "1.0");
}

#[test]
fn an_attempt_index_at_the_integer_limit_is_refused_without_overflow() {
    let mut b = Bench::new(&["one"]);
    accepted_install(&mut b, "1.2");
    edit_job(&b, |fields| fields[5] = usize::MAX.to_string());
    refused_with(&b, "holds only 0");
}
