mod common;

use common::*;
use opendot_speaker_dsp::Source;
use speaker_cal::seal;
use std::{
    fs,
    os::unix::fs::{MetadataExt, symlink},
};

const LINES: &str = "peak 900.0 -6.0 2.00\nhigh-shelf 8000.0 -2.0 0.50\n";

#[test]
fn a_draft_is_sealed_checked_and_private() {
    let temp = Temp::new("round");
    let draft = temp.join("draft");
    let output = temp.join("profile");
    fs::write(&draft, self::draft(LINES)).unwrap();
    let sealed = seal::seal_file(&draft, &output).unwrap();
    assert_eq!(sealed.source, Source::Measured);
    assert_eq!(sealed.checksum.len(), 64);
    assert_eq!(fs::metadata(&output).unwrap().mode() & 0o7777, 0o600);
    let text = fs::read_to_string(&output).unwrap();
    assert!(text.ends_with(&format!("sha256 {}\n", sealed.checksum)));
    let (accepted, lines) = seal::check_file(&output).unwrap();
    assert!(accepted);
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|line| line.contains(&sealed.checksum)));
    assert!(lines.iter().all(|line| !line.contains("peak")));
}

#[test]
fn an_existing_output_is_never_replaced() {
    let temp = Temp::new("again");
    let draft = temp.join("draft");
    let output = temp.join("profile");
    fs::write(&draft, self::draft(LINES)).unwrap();
    seal::seal_file(&draft, &output).unwrap();
    let before = fs::read(&output).unwrap();
    assert!(seal::seal_file(&draft, &output).is_err());
    assert_eq!(fs::read(&output).unwrap(), before);
    let link = temp.join("link");
    symlink(temp.join("nowhere"), &link).unwrap();
    assert!(seal::seal_file(&draft, &link).is_err());
    assert!(!temp.join("nowhere").exists());
}

#[test]
fn refused_drafts_leave_no_file() {
    let temp = Temp::new("refused");
    let cases = [
        self::draft("peak 900.0 3.0 2.00\n"),
        self::draft("peak 900.0 -3.0 20.00\n"),
        self::draft("flange 900.0 -3.0 2.00\n"),
        format!("{}sha256 {}\n", self::draft(""), "0".repeat(64)),
        "opendot-speaker-profile 1\n".to_owned(),
        "x".repeat(20_000),
        String::new(),
    ];
    for (n, text) in cases.iter().enumerate() {
        let draft = temp.join("draft");
        let output = temp.join(&format!("out{n}"));
        fs::write(&draft, text).unwrap();
        assert!(seal::seal_file(&draft, &output).is_err(), "case {n}");
        assert!(!output.exists(), "case {n}");
    }
    let missing = temp.join("out-missing");
    assert!(seal::seal_file(&temp.join("none"), &missing).is_err());
    assert!(!missing.exists());
}

#[test]
fn a_draft_without_a_final_newline_is_completed() {
    let sealed = seal::seal_text(self::draft(LINES).trim_end()).unwrap();
    assert!(sealed.text.contains("0.50\nsha256 "));
}

#[test]
fn device_local_stays_out_of_a_checkout() {
    let temp = Temp::new("local");
    let text = local(LINES);

    let plain = temp.join("plain");
    fs::create_dir(&plain).unwrap();
    let draft = temp.join("draft");
    fs::write(&draft, &text).unwrap();
    assert!(seal::seal_file(&draft, &plain.join("profile")).is_ok());

    let repo = temp.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(repo.join("deep/er")).unwrap();
    assert!(seal::seal_file(&draft, &repo.join("profile")).is_err());
    assert!(!repo.join("profile").exists());
    assert!(seal::seal_file(&draft, &repo.join("deep/er/profile")).is_err());
    assert!(!repo.join("deep/er/profile").exists());

    let worktree = temp.join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    fs::write(worktree.join(".git"), "gitdir: elsewhere\n").unwrap();
    assert!(seal::seal_file(&draft, &worktree.join("profile")).is_err());
    assert!(!worktree.join("profile").exists());

    let door = temp.join("door");
    symlink(repo.join("deep"), &door).unwrap();
    assert!(seal::seal_file(&draft, &door.join("profile")).is_err());
    assert!(!repo.join("deep/profile").exists());

    let inside = temp.join("inside");
    fs::create_dir(&inside).unwrap();
    symlink(&inside, repo.join("link")).unwrap();
    assert!(seal::seal_file(&draft, &repo.join("link/profile")).is_ok());
}

#[test]
fn measured_may_be_written_in_a_checkout() {
    let temp = Temp::new("measured");
    let repo = temp.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let draft = temp.join("draft");
    fs::write(&draft, self::draft(LINES)).unwrap();
    assert!(seal::seal_file(&draft, &repo.join("profile")).is_ok());
}

#[test]
fn response_is_refused_for_device_local() {
    let sealed = seal::seal_text(&local(LINES)).unwrap();
    assert!(seal::response(sealed.text.as_bytes(), 100).is_err());
    let (accepted, lines) = seal::check_bytes(sealed.text.as_bytes());
    assert!(accepted);
    assert!(lines.iter().all(|line| line.contains("device-local")));
    assert!(lines.iter().all(|line| !line.contains("900")));
}

#[test]
fn response_lists_the_curve() {
    let sealed = seal::seal_text(&draft(LINES)).unwrap();
    let text = seal::response(sealed.text.as_bytes(), 100).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("hz,equaliser_db,with_high_pass_db"));
    let rows: Vec<Vec<f64>> = lines
        .map(|line| {
            line.split(',')
                .map(|field| field.parse().unwrap())
                .collect()
        })
        .collect();
    assert_eq!(rows.len(), 120);
    assert_eq!(rows.first().map(|row| row[0]), Some(20.0));
    assert!(rows.iter().all(|row| row[0] <= 20_000.0));
    let at = |hz: f64| {
        rows.iter()
            .find(|row| (row[0] - hz).abs() < hz * 0.03)
            .unwrap()
    };
    let notch = at(900.0);
    let side = at(300.0);
    assert!(notch[1] < side[1] - 2.0);
    assert!(at(30.0)[2] < at(30.0)[1] - 10.0);
    assert!(at(2_000.0)[2].abs() - at(2_000.0)[1].abs() < 0.5);
}

#[test]
fn a_damaged_profile_is_refused() {
    let sealed = seal::seal_text(&draft(LINES)).unwrap();
    let broken = sealed.text.replace("-6.0", "-9.0");
    let (accepted, lines) = seal::check_bytes(broken.as_bytes());
    assert!(!accepted);
    assert!(lines.iter().all(|line| line.contains("refused")));
    assert!(seal::response(broken.as_bytes(), 100).is_err());
}
