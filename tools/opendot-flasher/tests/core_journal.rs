mod common;
use common::*;
use opendot_flasher::core::backup::read_manifest;
use opendot_flasher::core::journal::{new_journal, read_journal, write_journal};
use opendot_flasher::core::plan::Plan;
use opendot_flasher::core::store::Store;
use serde_json::{Value, json};
use std::fs;

fn store_with(name: &str, file: &str, content: Option<&str>) -> (Store, std::path::PathBuf) {
    let root =
        std::env::temp_dir().join(format!("opendot-r1-journal-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let store = Store::open_session(&root).unwrap();
    if let Some(content) = content {
        store.save(file, content.as_bytes()).unwrap();
    }
    (store, root)
}

fn journal_with(change: impl FnOnce(&mut Value)) -> String {
    let mut value = serde_json::to_value(new_journal()).unwrap();
    change(&mut value);
    value.to_string()
}

#[test]
fn a_journal_comes_back_as_it_was_written() {
    let plan = Plan::shipped();
    let (store, root) = store_with("round", "x", None);
    let journal = new_journal();
    write_journal(&store, &journal).unwrap();
    assert_eq!(read_journal(&plan, &store).unwrap().unwrap(), journal);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_damaged_journal_is_refused() {
    let plan = Plan::shipped();
    let cases: Vec<(&str, String)> = vec![
        ("cut in the middle", "{\"version\": 1, \"nonce\"".into()),
        ("null", "null".into()),
        ("a list", "[]".into()),
        ("another version", journal_with(|j| j["version"] = json!(2))),
        (
            "a position outside of the plan",
            journal_with(|j| j["position"] = json!(99)),
        ),
        (
            "a negative position",
            journal_with(|j| j["position"] = json!(-1)),
        ),
        (
            "an unknown mode",
            journal_with(|j| j["mode"] = json!("skip")),
        ),
        (
            "a file without a hash",
            journal_with(|j| j["files"] = json!({"x": {"path": "x", "bytes": 1}})),
        ),
        (
            "a file with a short hash",
            journal_with(|j| {
                j["files"] = json!({"x": {"path": "x", "bytes": 1, "sha256": "ab", "full": "ab"}})
            }),
        ),
        (
            "reports of another shape",
            journal_with(|j| j["reports"] = json!({})),
        ),
        (
            "a provision state of another type",
            journal_with(|j| j["provision"] = json!(true)),
        ),
        (
            "a nonce of another shape",
            journal_with(|j| j["nonce"] = json!("zz")),
        ),
        (
            "verified of another shape",
            journal_with(|j| j["verified"] = json!([1])),
        ),
        (
            "seq of another type",
            journal_with(|j| j["seq"] = json!("1")),
        ),
        (
            "records as a list",
            journal_with(|j| j["records"] = json!([])),
        ),
        (
            "package as a string",
            journal_with(|j| j["package"] = json!("x")),
        ),
        (
            "a negative revision",
            journal_with(|j| j["revision"] = json!(-1)),
        ),
        (
            "a revision with a fraction",
            journal_with(|j| j["revision"] = json!(1.5)),
        ),
        (
            "a revision that is no number",
            journal_with(|j| j["revision"] = json!("1")),
        ),
        (
            "a report step passed without its report",
            journal_with(|j| j["position"] = json!(5)),
        ),
        (
            "an open flash without the identity volume",
            journal_with(|j| {
                j["attached"] = json!(true);
                j["idmePeb"] = json!(3);
            }),
        ),
        (
            "an open flash without the identity block",
            journal_with(|j| {
                j["attached"] = json!(true);
                j["volumes"] = json!({"idme_nand": "a".repeat(64)});
            }),
        ),
    ];
    for (name, content) in cases {
        let (store, root) = store_with("bad", "session.json", Some(&content));
        let result = read_journal(&plan, &store);
        assert_eq!(code(result), "E_SESSION", "{name}");
        let _ = fs::remove_dir_all(root);
    }
}

#[test]
fn a_step_to_go_back_to_stays_inside_the_plan() {
    let plan = Plan::shipped();
    let steps = plan.forward.len();
    for (at, kept) in [(steps - 1, true), (steps, false), (usize::MAX, false)] {
        let content = journal_with(|j| j["resume"] = json!(at));
        let (store, root) = store_with("resume", "session.json", Some(&content));
        let result = read_journal(&plan, &store);
        if kept {
            assert_eq!(result.unwrap().unwrap().resume, Some(at));
        } else {
            let stop = result.unwrap_err();
            assert_eq!(stop.code, "E_SESSION", "{at}");
            assert_eq!(stop.text, "session.json in this folder is damaged.");
        }
        let _ = fs::remove_dir_all(root);
    }
}

fn part() -> Value {
    json!({"mtd": 0, "index": 0, "offset": 0, "length": 4, "bytes": 4,
        "sha256": "0".repeat(64), "ecc": [], "boot": "x"})
}

fn with_part(change: impl FnOnce(&mut Value)) -> String {
    let mut one = part();
    change(&mut one);
    json!({"version": 1, "mtds": [], "parts": [one], "complete": true}).to_string()
}

#[test]
fn a_damaged_backup_list_is_refused() {
    let cases: Vec<(&str, String)> = vec![
        ("cut in the middle", "{\"version\": 1, \"parts\": [".into()),
        ("null", "null".into()),
        (
            "no partitions",
            json!({"version": 1, "parts": [], "complete": true}).to_string(),
        ),
        (
            "a part without a hash",
            with_part(|p| {
                p.as_object_mut().unwrap().remove("sha256");
            }),
        ),
        (
            "a part with a short hash",
            with_part(|p| p["sha256"] = json!("00")),
        ),
        (
            "a part with a negative offset",
            with_part(|p| p["offset"] = json!(-1)),
        ),
        (
            "a part with a text length",
            with_part(|p| p["length"] = json!("4")),
        ),
        (
            "a part with a fraction",
            with_part(|p| p["bytes"] = json!(1.5)),
        ),
        (
            "a partition without pages",
            json!({"version": 1, "parts": [], "complete": true, "mtds": [
                {"index": 0, "size": 4096, "erase": 4096, "write": 0, "oob": 64, "name": "x"}]})
            .to_string(),
        ),
        (
            "another version",
            json!({"version": 2, "mtds": [], "parts": [], "complete": true}).to_string(),
        ),
    ];
    for (name, content) in cases {
        let (store, root) = store_with("manifest", "backup/manifest.json", Some(&content));
        assert_eq!(code(read_manifest(&store)), "E_SESSION", "{name}");
        let _ = fs::remove_dir_all(root);
    }
}

#[test]
fn a_whole_backup_list_is_read() {
    let content = with_part(|_| {});
    let (store, root) = store_with("whole", "backup/manifest.json", Some(&content));
    let manifest = read_manifest(&store).unwrap().unwrap();
    assert_eq!(manifest.parts.len(), 1);
    assert!(manifest.complete);
    let (empty, other) = store_with("none", "x", None);
    assert!(read_manifest(&empty).unwrap().is_none());
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(other);
}

#[test]
fn a_damaged_list_of_sums_does_not_stop_the_session_from_opening() {
    let bench = Bench::new();
    {
        let engine = bench.engine().unwrap();
        bench.drive(&engine, Some("package")).unwrap();
        bench.files(&engine).unwrap();
        assert!(!engine.snapshot().versions.is_empty());
    }
    fs::write(bench.session.join("package/SHA256SUMS"), b"garbage").unwrap();
    let engine = bench.engine().unwrap();
    let snap = engine.snapshot();
    assert!(snap.versions.is_empty());
    assert_eq!(snap.at, "forward/package");
    let versions = bench.versions();
    let result = step(
        &engine,
        "forward/package",
        StepInput {
            version_a: Some(versions[0].clone()),
            version_b: Some(versions[1].clone()),
            uboot_sha: Some("a".repeat(64)),
            ..Default::default()
        },
    );
    assert_eq!(code(result), "E_PACKAGE");
}
