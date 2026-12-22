use opendot_flasher::api::{Backend, Hardware, Outcome, Port, Stop, UsbPipe};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::engine::Engine;
use opendot_flasher::core::od1::Tuning;
use opendot_flasher::core::plan::Plan;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

struct NoHardware;

impl Hardware for NoHardware {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        Err(Stop::new("E_LINK", "no hardware in this test"))
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        Err(Stop::new("E_LINK", "no hardware in this test"))
    }
}

#[test]
#[ignore = "needs OPENDOT_TS_SESSION, a session folder made by the TypeScript engine"]
fn a_session_made_by_the_typescript_engine_opens_here() {
    let source = PathBuf::from(
        std::env::var("OPENDOT_TS_SESSION").expect("set OPENDOT_TS_SESSION to the session folder"),
    );
    let plan = match std::env::var_os("OPENDOT_TS_PLAN") {
        Some(path) => Plan::parse(&fs::read_to_string(path).unwrap()).unwrap(),
        None => Plan::shipped(),
    };
    let copy = std::env::temp_dir().join(format!("opendot-r1-interop-{}", std::process::id()));
    let _ = fs::remove_dir_all(&copy);
    let status = Command::new("cp")
        .arg("-a")
        .arg(&source)
        .arg(&copy)
        .status()
        .unwrap();
    assert!(status.success());
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(copy.join("session.json")).unwrap()).unwrap();
    let nonce = json["nonce"].as_str().unwrap().to_owned();
    let position = json["position"].as_u64().unwrap() as usize;
    let files = json["files"].as_object().unwrap();
    let records = json["records"].as_object().unwrap();
    println!(
        "TS session: position {position}, nonce {} chars, {} files, {} records",
        nonce.len(),
        files.len(),
        records.len()
    );
    for (name, entry) in files {
        let path = copy.join(entry["path"].as_str().unwrap());
        let data = fs::read(&path).unwrap_or_else(|_| panic!("{name}: {path:?} is missing"));
        assert_eq!(
            data.len() as u64,
            entry["bytes"].as_u64().unwrap(),
            "{name}"
        );
        if entry["full"] == entry["sha256"] {
            assert_eq!(sha(&data), entry["sha256"].as_str().unwrap(), "{name}");
        }
    }
    for (name, record) in records {
        for key in ["seq", "active", "flags", "maxFail", "buildA", "buildB"] {
            assert!(record.get(key).is_some(), "{name}: {key}");
        }
    }
    let engine = Engine::open(
        copy.clone(),
        None,
        Arc::new(NoHardware),
        Arc::new(plan),
        Tuning::default(),
    )
    .expect("the Rust engine accepts the session");
    let snap = engine.snapshot();
    assert_eq!(snap.nonce, nonce);
    assert_eq!(snap.position, position);
    println!(
        "Rust engine opened it at {} with {} verified steps",
        snap.at,
        snap.verified.len()
    );
    drop(engine);
    let _ = fs::remove_dir_all(&copy);
}
