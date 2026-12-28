use crate::api::{Outcome, Scenario, Stop};
use crate::core::bytes::{crc_raw, hex, sha};
use crate::core::keys::{Seed, public_hex, ssh_public};
use crate::core::package::{Build, approved_text};
use crate::core::plan::{Plan, Slot, Volume};
use crate::core::record::{SlotRecord, record_image};
use crate::core::release;
use crate::core::store::Digest;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::Digest as _;
use std::collections::{BTreeMap, BTreeSet};

pub const LEB: usize = 258_048;
pub const PEB: usize = 262_144;
pub const PAGE: usize = 4096;
pub const OOB: usize = 256;
pub const FLASH_TOOL: &[u8] = b"simulated opendot-flash";
pub const BL2_RECORD: usize = 0x360;
const VERSIONS: [&str; 2] = ["0.9.1-a", "0.9.2-b"];
const LOAD: u32 = 0x44e0_0000;
const STAMP_AT: usize = 4096;
const LOADER_BYTES: usize = 700_004;
const ROLLBACK: &str = "anti-rollback-version";
const SIZES: [(&str, usize); 17] = [
    ("uboot_a", 4),
    ("uboot_b", 4),
    ("tee1", 1),
    ("tee2", 1),
    ("idme_nand", 1),
    ("persist", 2),
    ("misc", 1),
    ("boot_a", 2),
    ("boot_b", 2),
    ("system_a", 3),
    ("system_b", 3),
    ("cache", 3),
    ("userdata", 2),
    ("mcupm_a", 1),
    ("mcupm_b", 1),
    ("scp_a", 1),
    ("scp_b", 1),
];
const PARTS: [(&str, usize); 7] = [
    ("brhgptlk_0", 1),
    ("reserve_0", 1),
    ("brhgptlk_1", 1),
    ("reserve_1", 1),
    ("brhgptlk_2", 1),
    ("reserve_2", 1),
    ("brhgptlk_3", 1),
];

pub struct Partition {
    pub name: String,
    pub raw: Vec<u8>,
}

impl Partition {
    pub fn size(&self) -> usize {
        self.raw.len() / (PAGE + OOB) * PAGE
    }
}

pub struct Samples {
    pub plan: Plan,
    pub volumes: BTreeMap<String, Vec<u8>>,
    pub flash: Vec<Partition>,
    pub helper: Vec<u8>,
    pub mac: String,
    pub flasher: Vec<u8>,
    pub release: Vec<(String, Vec<u8>)>,
    pub uboots: [Vec<u8>; 2],
    pub public: Vec<(&'static str, Vec<u8>)>,
    pub published: BTreeMap<String, Vec<u8>>,
    builds: Vec<Build>,
    approver: Seed,
}

pub fn noise(name: &str, length: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(length + 32);
    let mut counter = 0u32;
    while out.len() < length {
        out.extend_from_slice(&sha2::Sha256::digest(
            format!("demo/{name}/{counter}").as_bytes(),
        ));
        counter += 1;
    }
    out.truncate(length);
    out
}

struct Node {
    name: String,
    fields: Vec<(&'static str, Vec<u8>)>,
    children: Vec<Node>,
}

fn node(name: &str, fields: Vec<(&'static str, Vec<u8>)>, children: Vec<Node>) -> Node {
    Node {
        name: name.to_owned(),
        fields,
        children,
    }
}

fn padded(mut data: Vec<u8>, step: usize, fill: u8) -> Vec<u8> {
    data.resize(data.len().next_multiple_of(step), fill);
    data
}

fn emit(own: &Node, body: &mut Vec<u8>, strings: &mut Vec<u8>) {
    body.extend(1u32.to_be_bytes());
    body.extend(padded(format!("{}\0", own.name).into_bytes(), 4, 0));
    for (key, value) in &own.fields {
        body.extend(3u32.to_be_bytes());
        body.extend((value.len() as u32).to_be_bytes());
        body.extend((strings.len() as u32).to_be_bytes());
        body.extend(padded(value.clone(), 4, 0));
        strings.extend(format!("{key}\0").bytes());
    }
    for child in &own.children {
        emit(child, body, strings);
    }
    body.extend(2u32.to_be_bytes());
}

fn tree(root: &Node) -> Vec<u8> {
    let (mut body, mut strings) = (Vec::new(), Vec::new());
    emit(root, &mut body, &mut strings);
    body.extend(9u32.to_be_bytes());
    let start = 56;
    let whole = (start + body.len() + strings.len()).next_multiple_of(4);
    let words = [
        0xd00d_feed,
        whole,
        start,
        start + body.len(),
        40,
        17,
        16,
        0,
        strings.len(),
        body.len(),
    ];
    let mut out: Vec<u8> = words
        .iter()
        .flat_map(|word| (*word as u32).to_be_bytes())
        .collect();
    out.resize(start, 0);
    out.extend(body);
    out.extend(strings);
    out.resize(whole, 0);
    out
}

fn fit(name: &str, length: usize) -> Vec<u8> {
    tree(&node("", vec![("data", noise(name, length))], Vec::new()))
}

fn uboot(data: Vec<u8>) -> Vec<u8> {
    let mut out = container(data);
    out.resize(4 * LEB, 0);
    out
}

fn container(data: Vec<u8>) -> Vec<u8> {
    let number = LOAD.to_be_bytes().to_vec();
    let sum = sha2::Sha256::digest(&data).to_vec();
    let hash = node(
        "hash-1",
        vec![("value", sum), ("algo", b"sha256\0".to_vec())],
        Vec::new(),
    );
    let kernel = node(
        "kernel-1",
        vec![
            ("description", b"U-Boot\0".to_vec()),
            ("data", data),
            ("type", b"kernel\0".to_vec()),
            ("arch", b"arm64\0".to_vec()),
            ("os", b"u-boot\0".to_vec()),
            ("compression", b"none\0".to_vec()),
            ("load", number.clone()),
            ("entry", number),
        ],
        vec![hash],
    );
    let chosen = node(
        "conf-1",
        vec![
            ("description", b"demo\0".to_vec()),
            ("kernel", b"kernel-1\0".to_vec()),
            (ROLLBACK, 2u32.to_be_bytes().to_vec()),
        ],
        Vec::new(),
    );
    let root = node(
        "",
        vec![
            ("timestamp", vec![0; 4]),
            ("description", b"demo\0".to_vec()),
        ],
        vec![
            node("images", Vec::new(), vec![kernel]),
            node(
                "configurations",
                vec![("default", b"conf-1\0".to_vec())],
                vec![chosen],
            ),
        ],
    );
    tree(&root)
}

fn stamped(name: &str, slot: Slot, sequence: u32, label: &str) -> Vec<u8> {
    let mut data = noise(name, LOADER_BYTES);
    data[..4].copy_from_slice(&0x1400_0400u32.to_le_bytes());
    data[56..60].copy_from_slice(b"ARMd");
    data[64..72].copy_from_slice(&u64::from(LOAD).to_le_bytes());
    let mut stamp = b"OpenDot U-Boot 1".to_vec();
    stamp.extend(sequence.to_le_bytes());
    stamp.extend(slot.letter().bytes());
    stamp.extend(label.bytes());
    stamp.resize(64, 0);
    data[STAMP_AT..STAMP_AT + 64].copy_from_slice(&stamp);
    let id = sha2::Sha256::digest(&data);
    data[STAMP_AT + 32..STAMP_AT + 64].copy_from_slice(&id);
    uboot(data)
}

fn squashfs(name: &str, length: usize) -> Vec<u8> {
    let mut body = noise(name, length);
    body[..4].copy_from_slice(b"hsqs");
    body[40..48].copy_from_slice(&(length as u64).to_le_bytes());
    padded(body, 4096, 0)
}

fn with_sum(mut head: Vec<u8>) -> Vec<u8> {
    head.extend(crc_raw(&head).to_be_bytes());
    head
}

fn ec_header() -> Vec<u8> {
    let mut head = b"UBI#\x01\0\0\0".to_vec();
    head.extend(5u64.to_be_bytes());
    head.extend(2048u32.to_be_bytes());
    head.extend((PAGE as u32).to_be_bytes());
    head.extend(0x51a7_e001u32.to_be_bytes());
    head.resize(60, 0);
    with_sum(head)
}

fn vid_header(volume: u32, lnum: u32, sqnum: u64) -> Vec<u8> {
    let layout = volume == 0x7fff_efff;
    let mut head = b"UBI!".to_vec();
    head.extend([1, 1, 0, if layout { 5 } else { 0 }]);
    head.extend(volume.to_be_bytes());
    head.extend(lnum.to_be_bytes());
    head.resize(40, 0);
    head.extend(sqnum.to_be_bytes());
    head.resize(60, 0);
    with_sum(head)
}

fn raw_peb(ec: &[u8], vid: &[u8], data: &[u8]) -> Vec<u8> {
    let mut whole = vec![0xff; PEB];
    whole[..ec.len()].copy_from_slice(ec);
    whole[2048..2048 + vid.len()].copy_from_slice(vid);
    whole[PAGE..PAGE + data.len()].copy_from_slice(data);
    let mut out = Vec::with_capacity(PEB / PAGE * (PAGE + OOB));
    for page in whole.chunks(PAGE) {
        out.extend_from_slice(page);
        out.resize(out.len() + OOB, 0xff);
    }
    out
}

fn volume_table(volumes: &[Volume], marked: &BTreeSet<String>) -> Vec<u8> {
    let mut out = Vec::new();
    for index in 0..128u32 {
        let own = volumes.iter().find(|volume| volume.id == index);
        let name = own.map_or("", |volume| volume.name.as_str());
        let mut entry = own
            .map_or(0, |volume| volume.lebs as u32)
            .to_be_bytes()
            .to_vec();
        entry.extend(u32::from(own.is_some()).to_be_bytes());
        entry.extend(0u32.to_be_bytes());
        entry.extend([u8::from(own.is_some()), u8::from(marked.contains(name))]);
        entry.extend((name.len() as u16).to_be_bytes());
        entry.extend(name.bytes());
        entry.resize(168, 0);
        out.extend(with_sum(entry));
    }
    out
}

pub fn ubi_image(
    volumes: &[Volume],
    contents: &BTreeMap<String, Vec<u8>>,
    marked: &BTreeSet<String>,
    pebs: usize,
) -> Vec<u8> {
    let ec = ec_header();
    let table = volume_table(volumes, marked);
    let mut out = Vec::new();
    let mut sqnum = 100;
    for lnum in 0..2 {
        out.extend(raw_peb(&ec, &vid_header(0x7fff_efff, lnum, sqnum), &table));
        sqnum += 1;
    }
    for volume in volumes {
        for (lnum, leb) in contents[&volume.name].chunks(LEB).enumerate() {
            if leb.iter().all(|byte| *byte == 0xff) {
                continue;
            }
            out.extend(raw_peb(
                &ec,
                &vid_header(volume.id, lnum as u32, sqnum),
                leb,
            ));
            sqnum += 1;
        }
    }
    out.extend(raw_peb(&ec, &[], &[]));
    while out.len() < pebs * (PEB / PAGE) * (PAGE + OOB) {
        out.extend(raw_peb(&ec, &[], &[]));
    }
    out
}

fn digest(data: &[u8]) -> Digest {
    Digest {
        bytes: data.len() as u64,
        sha256: sha(data),
        full: String::new(),
    }
}

fn boot_record(unit: Scenario) -> [u8; 8] {
    let (a, b) = match unit {
        Scenario::CopyBFirst => (0x8e, 0x8f),
        Scenario::Ready | Scenario::Stamped => (0x8f, 0x8e),
    };
    [0x00, 0x41, 0x42, 0x42, 1, a, b, 0]
}

fn identity_volume() -> Vec<u8> {
    let mut data = b"beefdeed2.1".to_vec();
    data.resize(16, 0);
    for (name, value) in [("serial", "DEMO"), ("mac_addr", "020000000001")] {
        let mut record = name.as_bytes().to_vec();
        record.resize(16, 0);
        record.extend((value.len() as u32).to_le_bytes());
        record.resize(28, 0);
        record.extend(value.as_bytes());
        data.extend(record);
    }
    data.resize(LEB, 0);
    data
}

fn old_volumes(unit: Scenario) -> Outcome<BTreeMap<String, Vec<u8>>> {
    let mut old: BTreeMap<String, Vec<u8>> = SIZES
        .iter()
        .map(|(name, _)| ((*name).to_owned(), noise(name, LEB / 2)))
        .collect();
    let first = uboot(noise("old uboot", LOADER_BYTES));
    let (a, b) = match unit {
        Scenario::Stamped => (
            stamped("present pair", Slot::A, 11, "0.9.0"),
            stamped("present pair", Slot::B, 11, "0.9.0"),
        ),
        Scenario::Ready | Scenario::CopyBFirst => (first.clone(), first),
    };
    old.insert("uboot_a".to_owned(), a);
    old.insert("uboot_b".to_owned(), b);
    let mut misc = noise("misc", LEB / 2);
    misc[BL2_RECORD..BL2_RECORD + 8].copy_from_slice(&boot_record(unit));
    old.insert("misc".to_owned(), misc);
    let mut builds = Vec::new();
    for slot in ["a", "b"] {
        let system = squashfs(&format!("old system {slot}"), 300_000 + slot.len());
        builds.push(sha(&system)[..16].to_owned());
        old.insert(format!("system_{slot}"), system);
        old.insert(
            format!("boot_{slot}"),
            fit(&format!("old boot {slot}"), 200_000),
        );
    }
    let record = SlotRecord {
        seq: 41,
        active: Slot::A,
        flags: 7,
        max_fail: 3,
        build_a: builds[0].clone(),
        build_b: builds[1].clone(),
    };
    old.insert("cache".to_owned(), record_image(&record, LEB)?);
    for (name, lebs) in SIZES {
        if let Some(data) = old.get_mut(name) {
            data.resize(lebs * LEB, 0xff);
        }
    }
    Ok(old)
}

fn flash_of(plan: &Plan, volumes: &BTreeMap<String, Vec<u8>>) -> Vec<Partition> {
    let mut flash: Vec<Partition> = PARTS
        .iter()
        .map(|(name, blocks)| Partition {
            name: (*name).to_owned(),
            raw: (0..*blocks)
                .flat_map(|index| raw_peb(&[], &[], &noise(&format!("{name}{index}"), LEB)))
                .collect(),
        })
        .collect();
    flash.push(Partition {
        name: "ubi0".to_owned(),
        raw: ubi_image(&plan.volumes, volumes, &BTreeSet::new(), 0),
    });
    flash
}

impl Samples {
    pub fn new(unit: Scenario) -> Outcome<Samples> {
        let volumes = old_volumes(unit)?;
        let flasher = fit("flasher", 1_500_000);
        let helper = noise("helper", 1200);
        let mut plan = Plan::shipped();
        plan.limits.nand_chunk = 1 << 20;
        plan.limits.put_chunk = 1 << 16;
        plan.limits.get_chunk = 1 << 18;
        for volume in &mut plan.volumes {
            volume.lebs = SIZES
                .iter()
                .find(|(name, _)| *name == volume.name)
                .map(|(_, lebs)| *lebs)
                .ok_or_else(|| Stop::new("E_UNEXPECTED", "The simulator misses a volume."))?;
        }
        plan.flasher_fits = vec![sha(&flasher)];
        plan.flash_tools = vec![sha(FLASH_TOOL)];
        plan.reboot_tools = vec![sha(&helper)];
        plan.known_uboot = vec![sha(&uboot(noise("old uboot", LOADER_BYTES)))];
        let mut release = Vec::new();
        let mut sums = String::new();
        let mut builds = Vec::new();
        for (index, version) in VERSIONS.iter().enumerate() {
            let system = squashfs(&format!("new system {version}"), 400_000 + index);
            let boot = fit(&format!("new boot {version}"), 250_000 + index * 4);
            let manifest = format!(
                "format 1\nslot-policy uboot\nbytes {}\nsha256 {}\n",
                system.len(),
                sha(&system)
            );
            let origin = format!("commit {}\n", &sha(version.as_bytes())[..40]);
            builds.push(Build {
                version: (*version).to_owned(),
                fit: digest(&boot),
                system: digest(&system),
            });
            for (name, data) in [
                ("ORIGIN", origin.into_bytes()),
                (
                    "cannoli-612-Image",
                    noise(&format!("image {version}"), 5000),
                ),
                ("cannoli-612.itb", boot),
                ("mt8519-amazon-cannoli-ro.dtb", fit("dtb", 100)),
                ("system-cannoli-base.manifest", manifest.into_bytes()),
                ("system-cannoli-base.sqfs", system),
            ] {
                sums.push_str(&format!("{}  {version}/{name}\n", sha(&data)));
                release.push((format!("package/{version}/{name}"), data));
            }
        }
        release.insert(0, ("package/SHA256SUMS".to_owned(), sums.into_bytes()));
        let approver = Seed::generate();
        let public = vec![
            (
                "approver.pub",
                format!("{}\n", public_hex(&approver)).into_bytes(),
            ),
            (
                "controller.pub",
                format!("{}\n", public_hex(&Seed::generate())).into_bytes(),
            ),
            ("install.pub", ssh_public(&Seed::generate()).into_bytes()),
            ("control.pub", ssh_public(&Seed::generate()).into_bytes()),
        ];
        let tail: Vec<String> = noise("unit", 5)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Samples {
            flash: flash_of(&plan, &volumes),
            plan,
            volumes,
            helper,
            mac: format!("02:{}", tail.join(":")),
            flasher,
            release,
            uboots: [
                stamped("new pair", Slot::A, 12, "1.0.0"),
                stamped("new pair", Slot::B, 12, "1.0.0"),
            ],
            public,
            published: BTreeMap::new(),
            builds,
            approver,
        })
    }

    pub fn factory(other_firmware: bool) -> Outcome<Samples> {
        let mut samples = Samples::new(Scenario::Ready)?;
        let plan = &mut samples.plan;
        let firmware = |name: &str, lebs: usize| {
            let mut data = container(noise(name, 100_000));
            data.resize(lebs * LEB, 0xff);
            data
        };
        let tee = firmware("factory tee", 1);
        let loader = uboot(noise("factory uboot", LOADER_BYTES));
        let mut volumes: BTreeMap<String, Vec<u8>> = SIZES
            .iter()
            .map(|(name, lebs)| {
                let mut data = noise(&format!("factory {name}"), LEB / 2);
                data.resize(lebs * LEB, 0xff);
                ((*name).to_owned(), data)
            })
            .collect();
        for name in ["uboot_a", "uboot_b"] {
            volumes.insert(name.to_owned(), loader.clone());
        }
        let held = if other_firmware {
            firmware("another tee", 1)
        } else {
            tee.clone()
        };
        for name in ["tee1", "tee2"] {
            volumes.insert(name.to_owned(), held.clone());
        }
        for (first, second) in [("scp_a", "scp_b"), ("mcupm_a", "mcupm_b")] {
            let twin = volumes[first].clone();
            volumes.insert(second.to_owned(), twin);
        }
        if let Some(misc) = volumes.get_mut("misc") {
            misc[BL2_RECORD..BL2_RECORD + 8].copy_from_slice(&boot_record(Scenario::Ready));
        }
        volumes.insert("cache".to_owned(), vec![0xff; 3 * LEB]);
        volumes.insert("idme_nand".to_owned(), identity_volume());
        let bl2 = noise("bl2", LEB);
        let ubi: usize = SIZES.iter().map(|(_, lebs)| lebs).sum::<usize>() + 6;
        samples.flash = PARTS
            .iter()
            .map(|(name, _)| Partition {
                name: (*name).to_owned(),
                raw: raw_peb(
                    &[],
                    &[],
                    &if name.starts_with("brhgptlk") {
                        bl2.clone()
                    } else {
                        noise(name, LEB)
                    },
                ),
            })
            .collect();
        samples.flash.push(Partition {
            name: "ubi0".to_owned(),
            raw: ubi_image(&plan.volumes, &volumes, &BTreeSet::new(), ubi),
        });
        plan.known.partitions = samples
            .flash
            .iter()
            .map(|part| crate::core::plan::Partition {
                name: part.name.clone(),
                bytes: part.size() as u64,
            })
            .collect();
        let mut first_copy = vec![0xff; PEB];
        first_copy[PAGE..PAGE + bl2.len()].copy_from_slice(&bl2);
        plan.known.bl2_prefix = sha(&first_copy)[..8].to_owned();
        plan.known.firmware.tee = sha(&tee);
        plan.known.firmware.scp = sha(&volumes["scp_a"]);
        plan.known.firmware.mcupm = sha(&volumes["mcupm_a"]);
        plan.known_uboot = vec![sha(&loader)];
        samples.volumes = volumes;
        samples.publish()?;
        Ok(samples)
    }

    fn publish(&mut self) -> Outcome<()> {
        let version = VERSIONS[0];
        let prefix = format!("package/{version}/");
        let mut files: BTreeMap<String, Vec<u8>> = self
            .release
            .iter()
            .filter_map(|(name, data)| Some((name.strip_prefix(&prefix)?.to_owned(), data.clone())))
            .collect();
        let sums: String = files
            .iter()
            .map(|(name, data)| format!("{}  {version}/{name}\n", sha(data)))
            .collect();
        let approved = approved_text(1, &self.builds[..1], self.approver.bytes());
        let [a, b] = &self.uboots;
        for (role, data) in [
            ("ram-uboot", uboot(noise("ram uboot", LOADER_BYTES))),
            ("flasher", self.flasher.clone()),
            ("uboot_a", a.clone()),
            ("uboot_b", b.clone()),
            ("sums", sums.into_bytes()),
            ("approved", approved.into_bytes()),
            ("reboot-arg", self.helper.clone()),
        ] {
            files.insert(role.to_owned(), data);
        }
        let name_of = |role: &str| match role {
            "ram-uboot" | "flasher" | "uboot_a" | "uboot_b" | "sums" | "approved"
            | "reboot-arg" => format!("demo-{role}"),
            _ => role.to_owned(),
        };
        let listed: Vec<Value> = files
            .iter()
            .map(|(role, data)| {
                json!({"role": role, "name": name_of(role), "bytes": data.len(), "sha256": sha(data)})
            })
            .collect();
        let approver = SigningKey::from_bytes(self.approver.bytes());
        let document = json!({
            "version": 1,
            "product": "cannoli",
            "name": "0.0-demo",
            "serial": self.plan.release_serial.max(1),
            "files": listed,
            "approver": hex(&approver.verifying_key().to_bytes()),
            "checked": {
                "uboot_a": sha(&files["uboot_a"]),
                "uboot_b": sha(&files["uboot_b"]),
                "system": sha(&files["system-cannoli-base.sqfs"]),
            },
        });
        let text = serde_json::to_vec(&document)
            .map_err(|_| Stop::new("E_UNEXPECTED", "The demo release cannot be made."))?;
        let key = SigningKey::from_bytes(Seed::generate().bytes());
        let signature = key.sign(&[release::CONTEXT, &text].concat());
        self.plan.release_keys = vec![hex(&key.verifying_key().to_bytes())];
        self.published = files
            .into_iter()
            .map(|(role, data)| (name_of(&role), data))
            .collect();
        self.published.insert(release::JSON_NAME.to_owned(), text);
        self.published.insert(
            release::SIGNATURE_NAME.to_owned(),
            format!("{}\n", hex(&signature.to_bytes())).into_bytes(),
        );
        Ok(())
    }

    pub fn approved(&self, seed: Option<&[u8; 32]>) -> Vec<u8> {
        approved_text(1, &self.builds, seed.unwrap_or(self.approver.bytes())).into_bytes()
    }
}

pub fn word(value: &str) -> String {
    format!("{}00", hex(value.as_bytes()))
}
