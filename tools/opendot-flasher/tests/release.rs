use ed25519_dalek::{Signer, SigningKey};
use opendot_flasher::api::{Outcome, Stop};
use opendot_flasher::core::bytes::{hex, nonce, sha};
use opendot_flasher::core::package::PACKAGE_FILES;
use opendot_flasher::core::plan::Plan;
use opendot_flasher::core::release::{
    CONTEXT, Fetch, Release, fetch_release, open_release, path_of, recheck,
};
use opendot_flasher::core::store::Store;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;

const NONE: &str = "There is no official OpenDot release for this installer yet, so the simple installation cannot install anything.";

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn trusting(n: u8) -> Plan {
    let mut plan = Plan::shipped();
    plan.release_keys = vec![hex(&key(n).verifying_key().to_bytes())];
    plan
}

fn contents(plan: &Plan) -> BTreeMap<String, Vec<u8>> {
    let mut roles = vec![
        "ram-uboot",
        "flasher",
        "uboot_a",
        "uboot_b",
        "sums",
        "approved",
        "reboot-arg",
    ];
    roles.extend(PACKAGE_FILES);
    let uboot = plan.capacity("uboot_a").unwrap();
    roles
        .into_iter()
        .map(|role| {
            let size = if role.starts_with("uboot_") {
                uboot
            } else {
                100 + role.len()
            };
            (role.to_owned(), vec![role.len() as u8; size])
        })
        .collect()
}

fn document(files: &BTreeMap<String, Vec<u8>>) -> Value {
    let list: Vec<Value> = files
        .iter()
        .map(|(role, data)| {
            json!({"role": role, "name": format!("file-{role}"), "bytes": data.len(), "sha256": sha(data)})
        })
        .collect();
    json!({
        "version": 1,
        "product": "cannoli",
        "name": "1.0",
        "serial": 3,
        "files": list,
        "approver": "a".repeat(64),
        "checked": {
            "uboot_a": sha(&files["uboot_a"]),
            "uboot_b": sha(&files["uboot_b"]),
            "system": sha(&files["system-cannoli-base.sqfs"]),
        },
    })
}

fn sign(n: u8, json: &[u8]) -> Vec<u8> {
    let message = [CONTEXT, json].concat();
    format!("{}\n", hex(&key(n).sign(&message).to_bytes())).into_bytes()
}

fn open(plan: &Plan, value: &Value) -> Outcome<Release> {
    let json = serde_json::to_vec(value).unwrap();
    open_release(plan, &json, &sign(1, &json))
}

fn item<'a>(value: &'a mut Value, role: &str) -> &'a mut Value {
    value["files"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["role"] == role)
        .unwrap()
}

#[test]
fn the_shipped_plan_trusts_nobody() {
    let plan = Plan::shipped();
    assert!(plan.release_keys.is_empty());
    assert_eq!(plan.release_serial, 1);
    let value = document(&contents(&plan));
    for json in [serde_json::to_vec(&value).unwrap(), vec![0; 100_000]] {
        let stop = open_release(&plan, &json, &sign(1, &json)).unwrap_err();
        assert_eq!(
            (stop.code.as_str(), stop.text.as_str()),
            ("E_RELEASE", NONE)
        );
    }
}

#[test]
fn a_signed_release_opens() {
    let plan = trusting(1);
    let value = document(&contents(&plan));
    let release = open(&plan, &value).unwrap();
    assert_eq!(release.tag(), "v1.0");
    assert_eq!(release.files.len(), 13);
    let json = serde_json::to_vec(&value).unwrap();
    assert_eq!(release.digest, sha(&json));
    let mut bare = sign(1, &json);
    bare.pop();
    assert!(open_release(&plan, &json, &bare).is_ok());
}

#[test]
fn only_a_trusted_signature_over_these_bytes_counts() {
    let plan = trusting(1);
    let json = serde_json::to_vec(&document(&contents(&plan))).unwrap();
    let good = sign(1, &json);
    let mut changed = json.clone();
    changed.push(b' ');
    let unsigned_context = format!("{}\n", hex(&key(1).sign(&json).to_bytes())).into_bytes();
    let upper = good.to_ascii_uppercase();
    let long = [good.clone(), b"\n".to_vec()].concat();
    for (json, signature) in [
        (&json, sign(2, &json)),
        (&changed, good.clone()),
        (&json, unsigned_context),
        (&json, upper),
        (&json, long),
        (&json, Vec::new()),
        (&json, vec![b'z'; 128]),
    ] {
        assert_eq!(
            open_release(&plan, json, &signature).unwrap_err().code,
            "E_RELEASE"
        );
    }
    let mut huge = json.clone();
    huge.resize(16385, b' ');
    assert!(open_release(&plan, &huge, &sign(1, &huge)).is_err());
}

#[test]
fn signed_content_must_be_exact() {
    let plan = trusting(1);
    let base = document(&contents(&plan));
    type Change = Box<dyn Fn(&mut Value)>;
    let top = |key: &'static str, to: Value| -> Change {
        Box::new(move |value: &mut Value| value[key] = to.clone())
    };
    let file = |role: &'static str, key: &'static str, to: Value| -> Change {
        Box::new(move |value: &mut Value| item(value, role)[key] = to.clone())
    };
    let uboot = plan.capacity("uboot_a").unwrap();
    let system = plan.capacity("system_a").unwrap();
    let changes: Vec<Change> = vec![
        top("version", json!(2)),
        top("product", json!("other")),
        top("name", json!("../1")),
        top("name", json!("")),
        top("serial", json!(0)),
        top("serial", json!(4_294_967_296u64)),
        top("approver", json!("a".repeat(63))),
        top("extra", json!(1)),
        file("flasher", "extra", json!(1)),
        file("flasher", "role", json!("other")),
        file("flasher", "role", json!("approved")),
        file("flasher", "name", json!("FILE-APPROVED")),
        file("flasher", "name", json!("a..b")),
        file("flasher", "name", json!(".a")),
        file("flasher", "name", json!("-a")),
        file("flasher", "name", json!("a/b")),
        file("flasher", "name", json!("a".repeat(101))),
        file("flasher", "sha256", json!("A".repeat(64))),
        file("flasher", "bytes", json!(0)),
        file("flasher", "bytes", json!(plan.limits.max_fit + 1)),
        file("ram-uboot", "bytes", json!((2 << 20) + 1)),
        file("uboot_a", "bytes", json!(uboot - 1)),
        file("uboot_b", "bytes", json!(uboot + 1)),
        file("approved", "bytes", json!(16385)),
        file("reboot-arg", "bytes", json!(65537)),
        file("system-cannoli-base.manifest", "bytes", json!(4097)),
        file("system-cannoli-base.sqfs", "bytes", json!(system + 1)),
        file(
            "cannoli-612.itb",
            "bytes",
            json!(plan.limits.max_boot_fit + 1),
        ),
        Box::new(|value| {
            value["files"].as_array_mut().unwrap().pop();
        }),
        Box::new(|value| value["checked"]["uboot_a"] = json!("b".repeat(64))),
        Box::new(|value| value["checked"]["uboot_b"] = json!("b".repeat(64))),
        Box::new(|value| value["checked"]["system"] = json!("b".repeat(64))),
        Box::new(|value| value["checked"]["fit"] = json!("b".repeat(64))),
    ];
    for (index, change) in changes.iter().enumerate() {
        let mut value = base.clone();
        change(&mut value);
        let stop = open(&plan, &value).expect_err(&format!("change {index}"));
        assert_eq!(stop.code, "E_RELEASE", "change {index}");
    }
    let mut later = trusting(1);
    later.release_serial = 4;
    assert!(open(&later, &base).unwrap_err().text.contains("older"));
    later.release_serial = 3;
    assert!(open(&later, &base).is_ok());
}

struct Server {
    files: BTreeMap<String, Vec<u8>>,
    tag: RefCell<Option<String>>,
    asked: RefCell<Vec<(Option<String>, String, u64)>>,
}

impl Server {
    fn new(plan: &Plan) -> Server {
        let contents = contents(plan);
        let json = serde_json::to_vec(&document(&contents)).unwrap();
        let mut files: BTreeMap<String, Vec<u8>> = contents
            .into_iter()
            .map(|(role, data)| (format!("file-{role}"), data))
            .collect();
        files.insert("release.sig".to_owned(), sign(1, &json));
        files.insert("release.json".to_owned(), json);
        Server {
            files,
            tag: RefCell::new(Some("v0".to_owned())),
            asked: RefCell::new(Vec::new()),
        }
    }
}

impl Fetch for Server {
    fn pin(&self, tag: Option<&str>) -> Outcome<()> {
        *self.tag.borrow_mut() = tag.map(str::to_owned);
        Ok(())
    }

    fn get(&self, name: &str, limit: u64, sink: &mut dyn Write) -> Outcome<()> {
        self.asked
            .borrow_mut()
            .push((self.tag.borrow().clone(), name.to_owned(), limit));
        let data = self
            .files
            .get(name)
            .ok_or_else(|| Stop::new("E_RELEASE", "no such file"))?;
        for part in data.chunks(7000) {
            sink.write_all(part)
                .map_err(|_| Stop::new("E_RELEASE", "the sink failed"))?;
        }
        Ok(())
    }
}

struct Untouched;

impl Fetch for Untouched {
    fn pin(&self, _: Option<&str>) -> Outcome<()> {
        panic!("no release key, no download")
    }

    fn get(&self, _: &str, _: u64, _: &mut dyn Write) -> Outcome<()> {
        panic!("no release key, no download")
    }
}

fn store() -> Store {
    let root = std::env::temp_dir().join(format!("release-{}", nonce()));
    Store::open_session(&root).unwrap()
}

#[test]
fn nothing_is_asked_for_without_a_key() {
    let stop = fetch_release(&Plan::shipped(), &store(), &Untouched, &mut |_, _| {}).unwrap_err();
    assert_eq!(stop.text, NONE);
}

#[test]
fn files_come_from_the_pinned_tag_and_are_kept() {
    let plan = trusting(1);
    let server = Server::new(&plan);
    let store = store();
    let mut told = Vec::new();
    let release = fetch_release(&plan, &store, &server, &mut |done, total| {
        told.push((done, total))
    })
    .unwrap();
    let asked = server.asked.borrow().clone();
    assert_eq!(asked[0], (None, "release.json".to_owned(), 16384));
    assert_eq!(asked[1], (None, "release.sig".to_owned(), 129));
    assert_eq!(asked.len(), 15);
    assert!(
        asked[2..]
            .iter()
            .all(|(tag, _, _)| tag.as_deref() == Some("v1.0"))
    );
    assert_eq!(told.len(), 13);
    assert_eq!(told[12].0, told[12].1);
    for item in &release.files {
        let held = store.load(&path_of(&item.role), None).unwrap();
        assert_eq!(held, server.files[&item.name]);
    }
    recheck(&store, &release).unwrap();
    server.asked.borrow_mut().clear();
    fetch_release(&plan, &store, &server, &mut |_, _| {}).unwrap();
    assert_eq!(server.asked.borrow().len(), 2);
    store.save(&path_of("flasher"), b"other").unwrap();
    assert_eq!(recheck(&store, &release).unwrap_err().code, "E_RELEASE");
    server.asked.borrow_mut().clear();
    fetch_release(&plan, &store, &server, &mut |_, _| {}).unwrap();
    assert_eq!(server.asked.borrow().len(), 3);
    recheck(&store, &release).unwrap();
    store.remove(&path_of("sums")).unwrap();
    assert!(recheck(&store, &release).is_err());
}

#[test]
fn a_wrong_download_is_not_kept() {
    let plan = trusting(1);
    for change in ["content", "short", "long", "missing"] {
        let mut server = Server::new(&plan);
        let store = store();
        let data = server.files.get_mut("file-flasher").unwrap();
        match change {
            "content" => data[0] ^= 1,
            "short" => {
                data.pop();
            }
            "long" => data.push(0),
            _ => {
                server.files.remove("file-flasher");
            }
        }
        store.save(&path_of("flasher"), b"old").unwrap();
        let stop = fetch_release(&plan, &store, &server, &mut |_, _| {}).unwrap_err();
        assert_eq!(stop.code, "E_RELEASE", "{change}");
        assert!(store.open(&path_of("flasher")).unwrap().is_none());
        assert!(!store.root().join("release/flasher.part").exists());
    }
}
