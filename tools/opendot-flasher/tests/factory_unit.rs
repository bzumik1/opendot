use opendot_flasher::core::backup::part_path;
use opendot_flasher::core::bytes::{nonce, sha};
use opendot_flasher::core::identify::{Identity, identify};
use opendot_flasher::core::journal::{Manifest, MtdInfo, Part};
use opendot_flasher::core::plan::Plan;
use opendot_flasher::core::store::Store;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const DEVICE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../web-flasher/testkit/device.py"
);

fn temporary() -> PathBuf {
    let path = std::env::temp_dir().join(format!("factory-unit-{}", nonce()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn dump(plan: &Plan, base: &Path, store: &Store) {
    let chunk = plan.limits.nand_chunk;
    let (page, oob) = (plan.limits.page, plan.limits.oob);
    let mut manifest = Manifest {
        version: 1,
        mtds: Vec::new(),
        parts: Vec::new(),
        complete: true,
    };
    for mtd in 0..plan.device.mtd_count as u32 {
        let value = |name: &str| {
            fs::read_to_string(base.join(format!("root/sys/class/mtd/mtd{mtd}/{name}")))
                .unwrap()
                .trim()
                .to_owned()
        };
        let number = |name: &str| value(name).parse::<u64>().unwrap();
        manifest.mtds.push(MtdInfo {
            index: mtd,
            size: number("size"),
            erase: number("erasesize"),
            write: number("writesize"),
            oob: number("oobsize"),
            name: value("name"),
        });
        let raw = fs::read(base.join(format!("root/dev/mtd{mtd}"))).unwrap();
        for (index, data) in raw.chunks(chunk / page * (page + oob)).enumerate() {
            store.save(&part_path(mtd, index as u32), data).unwrap();
            manifest.parts.push(Part {
                mtd,
                index: index as u32,
                offset: (index * chunk) as u64,
                length: (data.len() / (page + oob) * page) as u64,
                bytes: data.len() as u64,
                sha256: sha(data),
                ecc: Vec::new(),
                boot: "boot".to_owned(),
            });
        }
    }
    store
        .save(
            "backup/manifest.json",
            &serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
}

fn identified(fault: Option<&str>) -> (Identity, String) {
    let root = temporary();
    let base = root.join("device");
    let status = Command::new("python3")
        .args(["-I", "-B", DEVICE, "factory"])
        .arg(&base)
        .args(fault)
        .status()
        .expect("python3 runs");
    assert!(status.success());
    let plan = Plan::parse(&fs::read_to_string(base.join("plan.json")).unwrap()).unwrap();
    let store = Store::open_session(&root.join("session")).unwrap();
    dump(&plan, &base, &store);
    let identity = identify(&plan, &store, &mut |_, _| {}).unwrap();
    let unit = sha(&fs::read(base.join("vol/idme_nand")).unwrap());
    fs::remove_dir_all(root).unwrap();
    (identity, unit)
}

fn failed(identity: &Identity) -> Vec<&str> {
    identity
        .checks
        .iter()
        .filter(|check| !check.ok)
        .map(|check| check.id.as_str())
        .collect()
}

#[test]
fn a_factory_unit_passes_every_check() {
    for fault in [None, Some("has-techo5"), Some("has-record")] {
        let (identity, unit) = identified(fault);
        assert!(identity.known(), "{fault:?}: {:?}", identity.checks);
        assert_eq!(identity.fingerprint, Some(unit));
    }
}

#[test]
fn each_fault_fails_its_checks_only() {
    for (fault, wanted) in [
        ("other-bl2", &["bl2-build"][..]),
        ("other-tee", &["tee-version"]),
        ("rollback-3", &["rollback-uboot_a", "rollback-uboot_b"]),
        ("misc-b", &["misc"]),
        ("misc-not-successful", &["misc"]),
        ("upd-marker", &["volume-table"]),
    ] {
        assert_eq!(failed(&identified(Some(fault)).0), wanted, "{fault}");
    }
    let one = identified(Some("one-table")).0;
    assert!(!one.known());
    assert_eq!(failed(&one)[0], "volume-table");
}
