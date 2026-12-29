use opendot_flasher::core::backup::part_path;
use opendot_flasher::core::bytes::{nonce, sha};
use opendot_flasher::core::identify::{Identity, identify};
use opendot_flasher::core::journal::{Manifest, MtdInfo, Part};
use opendot_flasher::core::plan::{Plan, Volume};
use opendot_flasher::core::store::Store;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

const CASES: &str = r#"
import contextlib, hashlib, importlib.util, io, json, os, struct, sys
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("generator", sys.argv[1])
T = importlib.util.module_from_spec(spec)
spec.loader.exec_module(T)
root = sys.argv[2]
TWO = T.TWO

def table(row, changes):
    def change(c):
        for lnum in range(2):
            c.new.block("table", lnum).data[:] = T.table_bytes({row: changes})
    return change

def flip(name, lnum, at=5):
    def change(c):
        c.new.block(name, lnum).data[at] ^= 1
    return change

def low(mtds):
    def change(c):
        for mtd in mtds:
            c.new.low[mtd][9] ^= 1
    return change

def partitions(c):
    T.tool.PARTITIONS = T.tool.PARTITIONS[:7] + (("ubi1", T.tool.PARTITIONS[7][1]),)

def torn(name):
    return lambda c: c.new.block(name).vid.update(copy=1, crc=1)

def ecc(name):
    return lambda c: c.new.ecc.__setitem__(7, [c.new.where(name) * T.PEB + T.PAGE])

def newer(c):
    c.new.add(T.IDS["tee1"], 0, b"\x55" * T.LEB, copy_flag=1, crc=1)

def older(c):
    c.new.add(T.IDS["misc"], 0, b"\x55" * T.LEB, sqnum=1)

def extra_volume(c):
    for lnum in range(2):
        data = bytearray(T.table_bytes())
        row = struct.pack(">3IBBH", 1, 1, 0, 1, 0, 1) + b"x"
        row = row.ljust(168, b"\0")
        data[40 * 172:41 * 172] = row + struct.pack(">I", T.crc(row))
        c.new.block("table", lnum).data[:] = data

def idme(name=b"mac_addr", value=b"020000000001", magic=b"beefdeed2.1"):
    record = name.ljust(16, b"\0") + struct.pack("<I", len(value)) + bytes(8) + value
    return (magic.ljust(16, b"\0") + record).ljust(T.LEB, b"\0")

def identity(data):
    def change(c):
        c.new.block("idme_nand").data[:] = data
    return change

cases = [
    ("good", lambda c: None),
    ("two_configurations", lambda c: c.fill("uboot_b", T.fit(TWO, TWO))),
    ("rollback_three", lambda c: c.fill("uboot_a", T.fit(struct.pack(">I", 3)))),
    ("rollback_one", lambda c: c.fill("tee2", T.fit(struct.pack(">I", 1)))),
    ("rollback_mixed", lambda c: c.fill("uboot_b", T.fit(TWO, struct.pack(">I", 3)))),
    ("rollback_none", lambda c: c.fill("tee1", T.fit())),
    ("rollback_long", lambda c: c.fill("uboot_a", T.fit(b"\0" * 3 + b"\2" + bytes(4)))),
    ("rollback_cut", lambda c: c.fill("uboot_a", T.fit(TWO)[:90])),
    ("rollback_token", lambda c: c.fill("uboot_a", T.fit(TWO, extra=struct.pack(">I", 7)))),
    ("misc_unsuccessful", lambda c: c.choose(0x3F, 0x3E)),
    ("misc_no_record", lambda c: c.choose(0x8F, 0x8E, b"\0ABC")),
    ("misc_unmapped", lambda c: c.new.erase(c.new.where("misc"))),
    ("bl2_one_differs", low([4])),
    ("bl2_unknown", low(T.tool.BL2_MTDS)),
    ("tee_differs", flip("tee2", 1)),
    ("tee_unknown", flip("tee1", 1)),
    ("scp_differs", flip("scp_b", 1)),
    ("scp_unknown", flip("scp_a", 1)),
    ("mcupm_differs", flip("mcupm_b", 1)),
    ("mcupm_unknown", flip("mcupm_a", 1)),
    ("partition_name", partitions),
    ("upd_marker", table(7, dict(marker=1))),
    ("table_name", table(6, dict(name="misd"))),
    ("table_size", table(7, dict(lebs=4))),
    ("table_type", table(7, dict(kind=2))),
    ("table_extra", extra_volume),
    ("table_crc", flip("table", 1, 3)),
    ("table_one_copy", lambda c: c.new.erase(c.new.where("table", 1))),
    ("table_unequal", flip("table", 1, -1)),
    ("uboot_unmapped", lambda c: c.new.erase(c.new.where("uboot_a"))),
    ("torn_uboot", torn("uboot_a")),
    ("torn_newer_copy", newer),
    ("older_copy", older),
    ("uncorrectable_tee", ecc("tee1")),
    ("uncorrectable_elsewhere", ecc("system_a")),
]

def prepared(c):
    c.setUp()
    identity(idme())(c)
    for lnum in (1, 2):
        c.new.block("tee2", lnum).data[:] = c.new.block("tee1", lnum).data

out = []
for name, change in cases:
    c = T.Identify("test_known_unit")
    prepared(c)
    change(c)
    folder = c.new.write(os.path.join(root, name))
    stdout, stderr = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        code = T.tool.main(["identify", folder])
    lines = [line for line in stdout.getvalue().splitlines() if line.startswith(("FAIL ", "NOTE "))]
    out.append(dict(
        name=name, code=code, ok=[line.startswith("NOTE ") for line in lines],
        partitions=[dict(name=n, bytes=s) for n, s in T.tool.PARTITIONS],
        bl2=T.tool.BL2_PREFIX,
        known=T.tool.KNOWN,
        idme="" if name == "unmapped" else hashlib.sha256(bytes(c.new.block("idme_nand").data)).hexdigest(),
    ))
    c.tearDown()

print(json.dumps(dict(pages=T.PAGES, volumes=T.SMALL, cases=out)))
"#;

const IDS: [&str; 16] = [
    "partitions",
    "bl2-copies",
    "bl2-build",
    "volume-table",
    "tee-equal",
    "tee-version",
    "scp-equal",
    "scp-version",
    "mcupm-equal",
    "mcupm-version",
    "rollback-uboot_a",
    "rollback-uboot_b",
    "rollback-tee1",
    "rollback-tee2",
    "misc",
    "identity",
];

fn temporary(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("identify-{name}-{}", nonce()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn generate(root: &Path, script: &str) -> Value {
    let generator = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../nand-checks/test_nand_dump_compare.py"
    );
    let out = Command::new("python3")
        .args(["-I", "-B", "-c", script, generator])
        .arg(root)
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn plan_for(made: &Value, case: &Value) -> Plan {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let mut plan = Plan::shipped();
    plan.limits.peb = made["pages"].as_u64().unwrap() as usize * plan.limits.page;
    plan.limits.leb = plan.limits.peb - plan.limits.page;
    plan.limits.nand_chunk = 1 << 20;
    plan.volumes = made["volumes"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(id, row)| Volume {
            name: text(&row[0]),
            id: id as u32,
            lebs: row[1].as_u64().unwrap() as usize,
        })
        .collect();
    plan.known.partitions = serde_json::from_value(case["partitions"].clone()).unwrap();
    plan.known.bl2_prefix = text(&case["bl2"]);
    plan.known.firmware.tee = text(&case["known"]["tee1"]);
    plan.known.firmware.scp = text(&case["known"]["scp_a"]);
    plan.known.firmware.mcupm = text(&case["known"]["mcupm_a"]);
    plan
}

fn convert(plan: &Plan, dump: &Path) -> Store {
    let store = Store::open_session(&temporary("session")).unwrap();
    let listed: Value =
        serde_json::from_slice(&std::fs::read(dump.join("manifest.json")).unwrap()).unwrap();
    let chunk = plan.limits.nand_chunk;
    let (page, oob) = (plan.limits.page, plan.limits.oob);
    let mut manifest = Manifest {
        version: 1,
        mtds: Vec::new(),
        parts: Vec::new(),
        complete: true,
    };
    for entry in listed["partitions"].as_array().unwrap() {
        let number = |key: &str| entry[key].as_u64().unwrap();
        let mtd = number("mtd") as u32;
        manifest.mtds.push(MtdInfo {
            index: mtd,
            size: number("size"),
            erase: number("erase"),
            write: number("write"),
            oob: number("oob"),
            name: plan_name(mtd),
        });
        let ecc: Vec<u64> =
            serde_json::from_value(listed["pieces"][mtd.to_string()][0]["ecc"].clone()).unwrap();
        let raw = std::fs::read(dump.join(format!("mtd{mtd}.bin"))).unwrap();
        for (index, data) in raw.chunks(chunk / page * (page + oob)).enumerate() {
            store.save(&part_path(mtd, index as u32), data).unwrap();
            manifest.parts.push(Part {
                mtd,
                index: index as u32,
                offset: (index * chunk) as u64,
                length: (data.len() / (page + oob) * page) as u64,
                bytes: data.len() as u64,
                sha256: sha(data),
                ecc: if index == 0 { ecc.clone() } else { Vec::new() },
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
    store
}

fn plan_name(mtd: u32) -> String {
    format!("p{mtd}")
}

fn judged(plan: &Plan, store: &Store) -> Identity {
    identify(plan, store, &mut |_, _| {}).unwrap()
}

#[test]
fn every_check_agrees_with_the_python_tool() {
    let root = temporary("dumps");
    let made = generate(&root, CASES);
    let cases = made["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 35);
    let mut failed = [false; IDS.len()];
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let plan = plan_for(&made, case);
        let store = convert(&plan, &root.join(name));
        let identity = judged(&plan, &store);
        let ids: Vec<&str> = identity.checks.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, IDS, "{name}");
        let ours: Vec<bool> = identity.checks.iter().map(|c| c.ok).collect();
        let theirs: Vec<bool> = serde_json::from_value(case["ok"].clone()).unwrap();
        let readable = !name.starts_with("table_") || case["ok"][3] == true;
        assert_eq!(ours[15], readable, "{name}");
        let ours = ours[..15].to_vec();
        match case["code"].as_u64().unwrap() {
            2 => {
                assert_eq!(ours[..theirs.len()], theirs, "{name}");
                assert!(!identity.known(), "{name}");
            }
            code => {
                assert_eq!(ours, theirs, "{name}: {:?}", identity.checks);
                assert_eq!(identity.known(), code == 0, "{name}");
            }
        }
        for (seen, check) in failed.iter_mut().zip(&identity.checks) {
            *seen |= !check.ok;
        }
        let idme = case["idme"].as_str().unwrap();
        if let Some(fingerprint) = &identity.fingerprint {
            assert_eq!(fingerprint, idme, "{name}");
        }
        if name == "good" {
            assert!(identity.known(), "{:?}", identity.checks);
            assert!(identity.fingerprint.is_some());
        }
        for check in &identity.checks {
            assert!(!check.detail.contains(idme), "{name}");
            assert!(!check.detail.contains("SERIAL"), "{name}");
        }
        std::fs::remove_dir_all(store.root()).unwrap();
    }
    assert_eq!(failed, [true; IDS.len()]);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_loader_a_is_taken() {
    let root = temporary("loader");
    let script = CASES.replace(
        "cases = [\n",
        "cases = [\n    (\"loader_b\", lambda c: c.choose(0x3E, 0x8F)),\n]\nunused = [\n",
    );
    let made = generate(&root, &script);
    let case = &made["cases"][0];
    assert_eq!(case["code"], 0);
    let plan = plan_for(&made, case);
    let identity = judged(&plan, &convert(&plan, &root.join("loader_b")));
    let failed: Vec<&str> = identity
        .checks
        .iter()
        .filter(|check| !check.ok)
        .map(|check| check.id.as_str())
        .collect();
    assert_eq!(failed, ["misc"]);
    std::fs::remove_dir_all(root).unwrap();
}

const UNUSABLE: &str = r#"cases = [
    ("zeros", identity(bytes(T.LEB))),
    ("ones", identity(b"\xff" * T.LEB)),
    ("unmapped", lambda c: c.new.erase(c.new.where("idme_nand"))),
    ("noise", identity(hashlib.shake_128(b"noise").digest(T.LEB))),
    ("no_magic", identity(idme(magic=b"beefdead2.1"))),
    ("no_address", identity(idme(name=b"serial"))),
    ("zero_address", identity(idme(value=b"000000000000"))),
    ("group_address", identity(idme(value=b"010000000001"))),
    ("short_address", identity(idme(value=b"0200"))),
    ("cut_record", identity(idme()[:40].ljust(T.LEB, b"\xff"))),
    ("torn", torn("idme_nand")),
    ("uncorrectable", ecc("idme_nand")),
]
unused = [
"#;

#[test]
fn an_identity_that_cannot_be_used_is_no_fingerprint() {
    let root = temporary("identity");
    let made = generate(&root, &CASES.replace("cases = [\n", UNUSABLE));
    let cases = made["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 12);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let plan = plan_for(&made, case);
        let identity = judged(&plan, &convert(&plan, &root.join(name)));
        let failed: Vec<&str> = identity
            .checks
            .iter()
            .filter(|check| !check.ok)
            .map(|check| check.id.as_str())
            .collect();
        assert!(failed.contains(&"identity"), "{name}: {failed:?}");
        assert_eq!(identity.fingerprint, None, "{name}");
        assert!(!identity.known(), "{name}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_damaged_backup_stops_before_any_check() {
    let root = temporary("damaged");
    let script = CASES.replace(
        "cases = [\n",
        "cases = [\n    (\"good\", lambda c: None),\n]\nunused = [\n",
    );
    let made = generate(&root, &script);
    let plan = plan_for(&made, &made["cases"][0]);
    let store = convert(&plan, &root.join("good"));
    store.save(&part_path(0, 0), b"short").unwrap();
    let stop = identify(&plan, &store, &mut |_, _| {}).unwrap_err();
    assert_eq!(stop.code, "E_BACKUP");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_shipped_values_are_those_of_the_python_tool() {
    let root = temporary("values");
    let script = r#"
import importlib.util, json, sys
sys.dont_write_bytecode = True
import os
path = os.path.join(os.path.dirname(sys.argv[1]), "nand-dump-compare.py")
spec = importlib.util.spec_from_file_location("tool", path)
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)
print(json.dumps(dict(partitions=tool.PARTITIONS, bl2=tool.BL2_PREFIX, known=tool.KNOWN, volumes=tool.VOLUMES,
                      rollback=tool.ROLLBACK_WANTED)))
"#;
    let made = generate(&root, script);
    let plan = Plan::shipped();
    let partitions: Vec<(&str, u64)> = plan
        .known
        .partitions
        .iter()
        .map(|p| (p.name.as_str(), p.bytes))
        .collect();
    let volumes: Vec<(&str, usize)> = plan
        .volumes
        .iter()
        .map(|v| (v.name.as_str(), v.lebs))
        .collect();
    assert_eq!(
        serde_json::to_value(partitions).unwrap(),
        made["partitions"]
    );
    assert_eq!(serde_json::to_value(volumes).unwrap(), made["volumes"]);
    assert_eq!(made["bl2"], plan.known.bl2_prefix.as_str());
    assert_eq!(made["known"]["tee1"], plan.known.firmware.tee.as_str());
    assert_eq!(made["known"]["scp_a"], plan.known.firmware.scp.as_str());
    assert_eq!(made["known"]["mcupm_a"], plan.known.firmware.mcupm.as_str());
    assert_eq!(made["rollback"], plan.anti_rollback_version);
    std::fs::remove_dir_all(root).unwrap();
}
