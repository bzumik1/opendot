mod common;
use common::*;
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::engine::Engine;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::OnceLock;

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES
        .get_or_init(|| Stages::build_pair(&["package", "attach-4", "fit-1", "attach-5", "adopt"]))
}

fn is_pair(bench: &Bench) {
    for (name, image) in bench.uboots() {
        assert!(!bench.torn(name));
        assert!(bench.volume(name).starts_with(&image), "{name}");
    }
}

fn untouched(bench: &Bench) {
    for name in ["uboot_a", "uboot_b"] {
        assert!(!bench.torn(name));
        assert!(bench.volume(name) == bench.original(name), "{name}");
    }
}

fn first_of_way_back(engine: &Engine) -> String {
    let verified = engine.snapshot().verified;
    let line = verified
        .iter()
        .find(|line| line.starts_with("Way back: VERIFIED uboot_"))
        .unwrap();
    line.split(' ').nth(3).unwrap().to_owned()
}

#[test]
fn writes_both_copies_in_one_step_and_checks_them_at_the_end() {
    let bench = stages().from("adopt");
    let engine = bench.engine().unwrap();
    let snap = engine.snapshot();
    assert_eq!(snap.at, "forward/adopt");
    assert!(snap.pair);
    assert_eq!(
        written(&snap.verified),
        [
            "system_b", "boot_b", "cache", "cache", "system_a", "boot_a", "cache", "PAIR", "PAIR"
        ]
    );
    let sums: Vec<String> = bench.uboots().iter().map(|(_, data)| sha(data)).collect();
    assert_eq!(
        snap.verified
            .iter()
            .find(|line| line.starts_with("VERIFIED PAIR"))
            .unwrap(),
        &format!(
            "VERIFIED PAIR uboot_a {} uboot_b {}, one build for both slots",
            sums[0], sums[1]
        )
    );
    is_pair(&bench);
}

#[test]
fn refuses_files_that_are_no_pair_before_anything_is_written() {
    let bench = stages().from("package");
    let engine = bench.engine().unwrap();
    bench.files(&engine).unwrap();
    let versions = bench.versions();
    let sums = bench.uboot_sums();
    let act = |a: Option<String>, b: Option<String>, single: Option<String>| {
        step(
            &engine,
            "forward/package",
            StepInput {
                version_a: Some(versions[0].clone()),
                version_b: Some(versions[1].clone()),
                uboot_sha: single,
                uboot_sha_a: a,
                uboot_sha_b: b,
                ..Default::default()
            },
        )
    };
    let (a, b) = (sums.uboot_sha_a, sums.uboot_sha_b);
    assert_eq!(code(act(a.clone(), None, None)), "E_PACKAGE");
    assert_eq!(code(act(a.clone(), b.clone(), a.clone())), "E_PACKAGE");
    assert_eq!(code(act(b.clone(), a.clone(), None)), "E_PACKAGE");
    let other = fs::read(bench.base.join("uboot_other.fit")).unwrap();
    put(&engine, "uboot_b", &other).unwrap();
    let stop = act(a.clone(), Some(sha(&other)), None).unwrap_err();
    assert!(stop.text.contains("no pair"), "{}", stop.text);
    put(&engine, "uboot", &bench.uboots()[0].1).unwrap();
    let stop = act(None, None, a).unwrap_err();
    assert!(
        stop.text.contains("one half of a stamped pair"),
        "{}",
        stop.text
    );
    assert_eq!(engine.snapshot().at, "forward/package");
    untouched(&bench);
}

#[test]
fn refuses_a_file_that_changed_on_the_disk_after_the_check() {
    let bench = stages().from("attach-4");
    fs::copy(
        bench.base.join("uboot_other.fit"),
        bench.session.join("package/uboot_b"),
    )
    .unwrap();
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_FILE");
    assert_eq!(engine.snapshot().at, "forward/uboot-a");
    untouched(&bench);
}

#[test]
fn a_pair_chosen_before_new_releases_had_to_name_linux_is_still_written() {
    let bench = stages().from("attach-4");
    let path = bench.session.join("session.json");
    let mut session = fs::read_to_string(&path).unwrap();
    let old = ["a", "b"].map(|slot| {
        let old = fs::read(bench.base.join(format!("installed_{slot}.fit"))).unwrap();
        let sum = sha(&fs::read(bench.base.join(format!("uboot_{slot}.fit"))).unwrap());
        assert!(session.contains(&sum));
        session = session.replace(&sum, &sha(&old));
        fs::write(bench.session.join(format!("package/uboot_{slot}")), &old).unwrap();
        old
    });
    fs::write(&path, session).unwrap();
    let engine = bench.engine().unwrap();
    bench.drive(&engine, None).unwrap();
    assert_eq!(engine.snapshot().at, "forward/adopt");
    for (name, old) in ["uboot_a", "uboot_b"].into_iter().zip(old) {
        assert!(bench.volume(name).starts_with(&old), "{name}");
    }
}

fn answer_after_the_cold_start(later: bool) {
    let bench = stages().from("fit-1");
    let engine = bench.engine().unwrap();
    let right = bench.report(&engine, None).trim_end().to_owned();
    let journal = bench.session_json();
    let coded = |side: &str| -> String {
        let id = journal["package"]["pair"][side]["id"].as_str().unwrap();
        let hex: String = id.bytes().map(|byte| format!("{byte:02x}")).collect();
        format!("{hex}00")
    };
    assert!(right.contains(&format!(" uboot={} ", coded("a"))));
    let forged = |uboot: &str| -> String {
        let body = right.strip_prefix("OPENDOT-REPORT 1 ").unwrap();
        let body = body.split(" sum=").next().unwrap();
        let body = body.replace(&coded("a"), uboot);
        format!("OPENDOT-REPORT 1 {body} sum={}", &sha(body.as_bytes())[..8])
    };
    let act = |report: String| {
        step(
            &engine,
            "forward/fit-1",
            StepInput {
                report: Some(report),
                cut: true,
                ..Default::default()
            },
        )
    };
    let stop = act(forged("none")).unwrap_err();
    assert!(stop.text.contains("another U-Boot"));
    assert!(!engine.snapshot().barred);
    if !later {
        act(right.clone()).unwrap();
        assert_eq!(engine.snapshot().at, "forward/fit-2");
        return;
    }
    let writable = |yes: bool| {
        let mode = if yes { 0o700 } else { 0o500 };
        fs::set_permissions(&bench.session, fs::Permissions::from_mode(mode)).unwrap();
    };
    writable(false);
    for report in [forged(&coded("b")), right.clone()] {
        let stop = act(report).unwrap_err();
        assert_eq!(stop.code, "E_COPY_B");
        assert!(stop.text.contains("could not be saved"), "{stop}");
        assert!(engine.snapshot().barred);
    }
    assert_eq!(bench.session_json()["barred"], false);
    writable(true);
    let stop = act(right.clone()).unwrap_err();
    assert_eq!(stop.code, "E_COPY_B");
    assert!(stop.text.ends_with("Use the way back."), "{stop}");
    assert_eq!(bench.session_json()["barred"], true);
    drop(engine);
    let again = bench.engine().unwrap();
    let now = again.snapshot();
    assert_eq!(now.at, "forward/fit-1");
    assert!(now.barred && now.can_rollback);
    let input = StepInput {
        report: Some(right),
        cut: true,
        ..Default::default()
    };
    assert_eq!(code(step(&again, "forward/fit-1", input)), "E_COPY_B");
    bench.go_back(&again).unwrap();
    assert_eq!(again.snapshot().rollback, Some(Back::Done));
    bench.is_old();
}

#[test]
fn the_answer_after_the_cold_start_must_name_copy_a() {
    answer_after_the_cold_start(false);
}

#[test]
fn an_answer_that_names_copy_b_leaves_only_the_way_back() {
    answer_after_the_cold_start(true);
}

fn cut(volume: &str) -> Bench {
    let bench = stages().from("attach-4");
    bench.faults(&format!("{{\"tear\":{{\"volume\":\"{volume}\"}}}}"));
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_LINK");
    let snap = engine.snapshot();
    assert_eq!(snap.at, "forward/uboot-a");
    assert!(snap.started);
    assert!(bench.torn(volume));
    drop(engine);
    bench
}

fn repeat(volume: &str) {
    let bench = cut(volume);
    let again = bench.engine().unwrap();
    assert!(again.snapshot().started);
    bench.drive(&again, None).unwrap();
    assert_eq!(again.snapshot().at, "forward/adopt");
    is_pair(&bench);
}

fn back(volume: &str) {
    let bench = cut(volume);
    let again = bench.engine().unwrap();
    bench.go_back(&again).unwrap();
    assert_eq!(again.snapshot().rollback, Some(Back::Done));
    assert_eq!(first_of_way_back(&again), volume);
    bench.is_old();
}

#[test]
fn a_power_cut_during_uboot_a_and_the_step_is_repeated() {
    repeat("uboot_a");
}

#[test]
fn a_power_cut_during_uboot_b_and_the_step_is_repeated() {
    repeat("uboot_b");
}

#[test]
fn a_power_cut_during_uboot_a_and_the_way_back_begins_with_it() {
    back("uboot_a");
}

#[test]
fn a_power_cut_during_uboot_b_and_the_way_back_begins_with_it() {
    back("uboot_b");
}

#[test]
fn between_the_two_copies_both_ways_are_open() {
    for back in [false, true] {
        let bench = stages().from("attach-4");
        let engine = bench.engine().unwrap();
        bench.drive(&engine, Some("uboot-a")).unwrap();
        drop(engine);
        let mut volume = bench.uboots()[0].1.clone();
        volume.resize(bench.volume("uboot_a").len(), 0xff);
        fs::write(bench.base.join("vol/uboot_a"), volume).unwrap();
        let mut journal = bench.session_json();
        journal["started"] = true.into();
        fs::write(
            bench.session.join("session.json"),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        let again = bench.engine().unwrap();
        if back {
            bench.go_back(&again).unwrap();
            bench.is_old();
        } else {
            bench.drive(&again, None).unwrap();
            is_pair(&bench);
        }
    }
}

#[test]
fn the_way_back_from_a_pair_brings_the_whole_old_state_back() {
    for start in ["fit-1", "attach-5", "adopt"] {
        let bench = stages().from(start);
        bench.power();
        let engine = bench.engine().unwrap();
        bench.go_back(&engine).unwrap();
        assert_eq!(engine.snapshot().rollback, Some(Back::Done));
        assert_eq!(first_of_way_back(&engine), "uboot_a");
        bench.is_old();
        assert_eq!(bench.userdata(), Bench::new().userdata());
    }
}

#[test]
fn a_pair_that_was_changed_on_the_echo_is_refused_at_the_last_check() {
    let bench = stages().from("attach-5");
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("uboot-b")).unwrap();
    let file = bench.base.join("vol/uboot_b");
    let mut data = fs::read(&file).unwrap();
    data[5000] ^= 1;
    fs::write(&file, data).unwrap();
    let stop = step(&engine, "forward/uboot-b", StepInput::default()).unwrap_err();
    assert_eq!(stop.code, "E_FLASH", "{}", stop.text);
    assert_eq!(engine.snapshot().at, "forward/uboot-b");
}
