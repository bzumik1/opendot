use crate::api::{Outcome, Stop};
use crate::core::bytes::{hex, is_hex, sha, text, unhex};
use crate::core::fdt::{fdt_header, properties};
use crate::core::plan::{Plan, Slot};
use crate::core::record::squashfs_length;
use crate::core::store::{Digest, Store, digest_source, read_all};
use crate::core::uboot::{inspect_new_pair, inspect_single};
use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use std::collections::BTreeMap;

pub const PACKAGE_FILES: [&str; 6] = [
    "ORIGIN",
    "cannoli-612-Image",
    "cannoli-612.itb",
    "mt8519-amazon-cannoli-ro.dtb",
    "system-cannoli-base.manifest",
    "system-cannoli-base.sqfs",
];
pub const FIT: &str = "cannoli-612.itb";
pub const SYSTEM: &str = "system-cannoli-base.sqfs";
pub const UBOOTS: [&str; 3] = ["uboot", "uboot_a", "uboot_b"];
const CONTEXT: &str = "opendot approved builds 1\0";

fn refuse<T>(message: impl Into<String>) -> Outcome<T> {
    Err(Stop::new("E_PACKAGE", message))
}

pub fn version_ok(name: &str) -> bool {
    let raw = name.as_bytes();
    !raw.is_empty()
        && raw.len() <= 64
        && raw[0].is_ascii_alphanumeric()
        && raw
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !name.contains("--")
        && !name.contains("..")
}

pub type Sums = Vec<(String, Vec<(String, String)>)>;

fn split_path(rest: &str) -> Option<(&str, &str)> {
    for candidate in [rest.strip_prefix("./"), Some(rest)].into_iter().flatten() {
        if let Some((version, file)) = candidate.split_once('/')
            && !version.is_empty()
            && !file.is_empty()
            && !file.contains('/')
        {
            return Some((version, file));
        }
    }
    None
}

pub fn parse_sums(list: &str) -> Outcome<Sums> {
    let mut versions: Sums = Vec::new();
    let Some(body) = list.strip_suffix('\n') else {
        return refuse("SHA256SUMS does not end with a newline.");
    };
    for line in body.split('\n') {
        let parsed = (|| {
            if line.len() < 67 || !line.is_char_boundary(66) {
                return None;
            }
            let (sum, rest) = line.split_at(66);
            let sum = sum.strip_suffix("  ")?;
            if !is_hex(sum, 64) {
                return None;
            }
            let (version, file) = split_path(rest)?;
            Some((sum.to_owned(), version.to_owned(), file.to_owned()))
        })();
        let Some((sum, version, file)) = parsed else {
            return refuse("SHA256SUMS holds a line that this release format does not have.");
        };
        if !version_ok(&version) || !PACKAGE_FILES.contains(&file.as_str()) {
            return refuse("SHA256SUMS names an unexpected file.");
        }
        let at = match versions.iter().position(|(name, _)| *name == version) {
            Some(at) => at,
            None => {
                versions.push((version.clone(), Vec::new()));
                versions.len() - 1
            }
        };
        if versions[at].1.iter().any(|(name, _)| *name == file) {
            return refuse("SHA256SUMS names a file twice.");
        }
        versions[at].1.push((file, sum));
    }
    for (version, files) in &versions {
        if files.len() != PACKAGE_FILES.len() {
            return refuse(format!("SHA256SUMS does not list every file of {version}."));
        }
    }
    Ok(versions)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Build {
    pub version: String,
    pub fit: Digest,
    pub system: Digest,
}

pub fn check_version(
    plan: &Plan,
    store: &Store,
    version: &str,
    sums: &Sums,
    slot: Slot,
    progress: &mut dyn FnMut(u64),
) -> Outcome<Build> {
    check_folder(
        plan,
        store,
        &format!("package/{version}"),
        version,
        sums,
        slot,
        progress,
    )
}

pub fn check_folder(
    plan: &Plan,
    store: &Store,
    folder: &str,
    version: &str,
    sums: &Sums,
    slot: Slot,
    progress: &mut dyn FnMut(u64),
) -> Outcome<Build> {
    let Some((_, files)) = sums.iter().find(|(name, _)| name == version) else {
        return refuse(format!("The package has no version {version}."));
    };
    let mut digests: BTreeMap<&str, Digest> = BTreeMap::new();
    let mut done = 0u64;
    let own = plan.capacity(&format!("system_{}", slot.letter()))? as u64;
    for (file, sum) in files {
        let Some(source) = store.open(&format!("{folder}/{file}"))? else {
            return refuse(format!("{version}/{file} is missing."));
        };
        if source.size() > own {
            return refuse(format!("{version}/{file} is larger than its slot."));
        }
        let room = if file == FIT {
            plan.capacity(&format!("boot_{}", slot.letter()))? as u64
        } else if file == SYSTEM {
            own
        } else {
            0
        };
        let before = done;
        let digest = digest_source(source.as_ref(), room, &mut |part| progress(before + part))?;
        done += source.size();
        if digest.sha256 != *sum {
            return refuse(format!(
                "{version}/{file} does not match SHA256SUMS. Download it again."
            ));
        }
        digests.insert(file.as_str(), digest);
    }
    let fit = digests[FIT].clone();
    let system = digests[SYSTEM].clone();
    if fit.bytes > plan.limits.max_boot_fit as u64 {
        return refuse(format!("The boot image of {version} is too large."));
    }
    let image = store.load(&format!("{folder}/{FIT}"), None)?;
    if !boot_fits(plan, &image)? {
        return refuse(format!(
            "The boot image of {version} is damaged or not a FIT."
        ));
    }
    let root = store.open(&format!("{folder}/{SYSTEM}"))?;
    let cut = match root {
        None => true,
        Some(root) => {
            root.size() < 96 || squashfs_length(&root.read(0, 96)?)? as u64 != root.size()
        }
    };
    if cut {
        return refuse(format!(
            "The system image of {version} is cut off or has data behind it."
        ));
    }
    let manifest = text(&store.load(
        &format!("{folder}/system-cannoli-base.manifest"),
        Some(4096),
    )?)?;
    let want = format!(
        "format 1\nslot-policy uboot\nbytes {}\nsha256 {}\n",
        system.bytes, system.sha256
    );
    if manifest != want {
        return refuse(format!(
            "The manifest of {version} describes another system image, or a build that this layout cannot start."
        ));
    }
    let origin = text(&store.load(&format!("{folder}/ORIGIN"), Some(65536))?)?;
    let commits: Vec<&str> = origin
        .split('\n')
        .filter(|line| line.starts_with("commit "))
        .collect();
    if commits.len() != 1
        || !commits[0]
            .strip_prefix("commit ")
            .is_some_and(|h| is_hex(h, 40))
    {
        return refuse(format!("ORIGIN of {version} does not name one commit."));
    }
    Ok(Build {
        version: version.to_owned(),
        fit,
        system,
    })
}

pub fn boot_fits(plan: &Plan, image: &[u8]) -> Outcome<bool> {
    let other = plan.capacity("uboot_a")?;
    Ok(image.len() != other && fdt_header(image).is_ok() && properties(image).is_ok())
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Half {
    pub bytes: u64,
    pub sha256: String,
    pub full: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Halves {
    pub a: Half,
    pub b: Half,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Uboot {
    Single(Digest),
    Pair(Halves),
}

#[derive(Clone, Debug, Default)]
pub struct UbootSums {
    pub single: String,
    pub a: String,
    pub b: String,
}

fn read_uboot(plan: &Plan, store: &Store, role: &str, sum: &str) -> Outcome<(Vec<u8>, Digest)> {
    let name = match role.strip_prefix("uboot_") {
        None => "The U-Boot file".to_owned(),
        Some(slot) => format!("The U-Boot file for copy {}", slot.to_uppercase()),
    };
    let Some(source) = store.open(&format!("package/{role}"))? else {
        return refuse(format!("{name} is missing."));
    };
    let size = plan.capacity("uboot_a")? as u64;
    if source.size() != size {
        return refuse(format!("{name} must have exactly {size} bytes."));
    }
    let digest = digest_source(source.as_ref(), size, &mut |_| {})?;
    if !is_hex(sum, 64) || digest.sha256 != sum {
        return refuse(format!(
            "{name} does not have the SHA-256 that you entered."
        ));
    }
    if plan.known_uboot.contains(&digest.sha256) {
        return refuse("This is the U-Boot that the Echo already has.");
    }
    let data = read_all(source.as_ref(), None)?;
    if sha(&data) != sum {
        return refuse(format!("{name} changed while it was read."));
    }
    Ok((data, digest))
}

pub fn check_uboot(plan: &Plan, store: &Store, sums: &UbootSums) -> Outcome<Uboot> {
    let pair = !sums.a.is_empty() || !sums.b.is_empty();
    if !sums.single.is_empty() && pair {
        return refuse(
            "Give one U-Boot file for both copies or a pair with one file for each copy, not both.",
        );
    }
    if !pair {
        let (data, digest) = read_uboot(plan, store, "uboot", &sums.single)?;
        inspect_single(plan, &data)?;
        return Ok(Uboot::Single(digest));
    }
    if sums.a.is_empty() || sums.b.is_empty() {
        return refuse("A pair needs the SHA-256 of both U-Boot files.");
    }
    let (first, first_digest) = read_uboot(plan, store, "uboot_a", &sums.a)?;
    let (second, second_digest) = read_uboot(plan, store, "uboot_b", &sums.b)?;
    let (a, b) = inspect_new_pair(plan, &first, &second)?;
    let half = |digest: Digest, id: String| Half {
        bytes: digest.bytes,
        sha256: digest.sha256,
        full: digest.full,
        id,
    };
    Ok(Uboot::Pair(Halves {
        a: half(first_digest, a.id),
        b: half(second_digest, b.id),
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub fit_bytes: u64,
    pub fit_sha: String,
    pub system_bytes: u64,
    pub system_sha: String,
}

#[derive(Clone, Debug)]
pub struct Approved {
    pub sequence: String,
    pub builds: BTreeMap<String, Entry>,
}

fn digits(text: &str, max: usize) -> Option<u64> {
    let raw = text.as_bytes();
    if raw.is_empty() || raw.len() > max || raw[0] == b'0' || !raw.iter().all(u8::is_ascii_digit) {
        return None;
    }
    text.parse().ok()
}

fn signed(body: &str) -> Vec<u8> {
    let mut out = CONTEXT.as_bytes().to_vec();
    out.extend_from_slice(body.as_bytes());
    out
}

pub fn open_approved(data: &[u8], approver: &str) -> Outcome<Approved> {
    if data.len() > 16384 {
        return refuse("The list of approved builds is too long.");
    }
    let Ok(list) = text(data) else {
        return refuse("The list of approved builds is not text.");
    };
    let split = list
        .strip_suffix('\n')
        .and_then(|rest| rest.rfind('\n').map(|at| rest.split_at(at + 1)))
        .and_then(|(body, last)| {
            let signature = last.strip_prefix("signature ")?;
            (!body.is_empty() && is_hex(signature, 128)).then_some((body, signature))
        });
    let Some((body, signature)) = split else {
        return refuse("The list of approved builds has no signature.");
    };
    let valid = (|| {
        let key: [u8; 32] = unhex(approver).ok()?.try_into().ok()?;
        let sig: [u8; 64] = unhex(signature).ok()?.try_into().ok()?;
        let key = VerifyingKey::from_bytes(&key).ok()?;
        key.verify_strict(&signed(body), &Signature::from_bytes(&sig))
            .ok()
    })()
    .is_some();
    if !valid {
        return refuse("The list of approved builds is not signed by this approver key.");
    }
    let lines: Vec<&str> = body[..body.len() - 1].split('\n').collect();
    if lines[0] != "opendot-ota-approved 2" {
        return refuse("The list of approved builds has another format.");
    }
    let sequence = lines
        .get(1)
        .and_then(|line| line.strip_prefix("sequence "))
        .filter(|value| digits(value, 19).is_some());
    let Some(sequence) = sequence else {
        return refuse("The list of approved builds has no sequence.");
    };
    let mut builds = BTreeMap::new();
    for line in &lines[2..] {
        let parsed = (|| {
            let parts: Vec<&str> = line.split(' ').collect();
            if parts.len() != 6 || parts[0] != "build" {
                return None;
            }
            if !version_ok(parts[1]) || !is_hex(parts[3], 64) || !is_hex(parts[5], 64) {
                return None;
            }
            Some((
                parts[1].to_owned(),
                Entry {
                    fit_bytes: digits(parts[2], 10)?,
                    fit_sha: parts[3].to_owned(),
                    system_bytes: digits(parts[4], 10)?,
                    system_sha: parts[5].to_owned(),
                },
            ))
        })();
        let Some((version, entry)) = parsed else {
            return refuse("The list of approved builds holds a bad line.");
        };
        if builds.insert(version, entry).is_some() {
            return refuse("The list of approved builds holds a bad line.");
        }
    }
    Ok(Approved {
        sequence: sequence.to_owned(),
        builds,
    })
}

pub fn check_approved(approved: &Approved, builds: &[Build]) -> Outcome<()> {
    for build in builds {
        let good = approved.builds.get(&build.version).is_some_and(|entry| {
            entry.fit_bytes == build.fit.bytes
                && entry.fit_sha == build.fit.sha256
                && entry.system_bytes == build.system.bytes
                && entry.system_sha == build.system.sha256
        });
        if !good {
            return refuse(format!(
                "{} is not in the list of approved builds with exactly these files.",
                build.version
            ));
        }
    }
    Ok(())
}

pub fn approved_text(sequence: u64, builds: &[Build], seed: &[u8; 32]) -> String {
    use ed25519_dalek::Signer;
    let mut body = format!("opendot-ota-approved 2\nsequence {sequence}\n");
    for b in builds {
        body.push_str(&format!(
            "build {} {} {} {} {}\n",
            b.version, b.fit.bytes, b.fit.sha256, b.system.bytes, b.system.sha256
        ));
    }
    let signature = SigningKey::from_bytes(seed).sign(&signed(&body));
    format!("{body}signature {}\n", hex(&signature.to_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sums_text(extra: &str) -> String {
        let mut out = String::new();
        for file in PACKAGE_FILES {
            out.push_str(&format!("{}  v1/{file}\n", "a".repeat(64)));
        }
        out.push_str(extra);
        out
    }

    #[test]
    fn sums_accept_the_release_format_and_refuse_the_rest() {
        let sums = parse_sums(&sums_text("")).unwrap();
        assert_eq!(sums.len(), 1);
        assert_eq!(sums[0].1.len(), 6);
        assert!(parse_sums(&sums_text("").replace("  v1/", "  ./v1/")).is_ok());
        assert!(parse_sums(sums_text("").trim_end()).is_err());
        let line = format!("{}  v1/ORIGIN\n", "b".repeat(64));
        assert!(parse_sums(&sums_text(&line)).is_err());
        let other = format!("{}  v1/evil.sh\n", "b".repeat(64));
        assert!(parse_sums(&sums_text(&other)).is_err());
        let up = format!("{}  ../v1/ORIGIN\n", "b".repeat(64));
        assert!(parse_sums(&sums_text(&up)).is_err());
        let short = format!("{}  v2/ORIGIN\n", "b".repeat(64));
        assert!(parse_sums(&sums_text(&short)).is_err());
        let upper = format!("{}  v2/ORIGIN\n", "B".repeat(64));
        assert!(parse_sums(&sums_text(&upper)).is_err());
    }

    #[test]
    fn version_names_are_strict() {
        assert!(version_ok("2026.12-a_1"));
        for bad in ["", "-a", "a--b", "a..b", ".a", "a/b", "a b"] {
            assert!(!version_ok(bad), "{bad}");
        }
        assert!(!version_ok(&"a".repeat(65)));
    }

    fn build(version: &str) -> Build {
        let digest = |bytes, c: &str| Digest {
            bytes,
            sha256: c.repeat(64),
            full: c.repeat(64),
        };
        Build {
            version: version.to_owned(),
            fit: digest(1000, "1"),
            system: digest(2000, "2"),
        }
    }

    #[test]
    fn approved_lists_need_the_right_signature() {
        let seed = [7u8; 32];
        let public = hex(&SigningKey::from_bytes(&seed).verifying_key().to_bytes());
        let text = approved_text(5, &[build("v1")], &seed);
        let approved = open_approved(text.as_bytes(), &public).unwrap();
        assert_eq!(approved.sequence, "5");
        check_approved(&approved, &[build("v1")]).unwrap();
        let mut other = build("v1");
        other.system.sha256 = "3".repeat(64);
        assert!(check_approved(&approved, &[other]).is_err());
        assert!(check_approved(&approved, &[build("v2")]).is_err());
        let wrong = hex(&SigningKey::from_bytes(&[8u8; 32])
            .verifying_key()
            .to_bytes());
        assert!(open_approved(text.as_bytes(), &wrong).is_err());
        let changed = text.replace("sequence 5", "sequence 6");
        assert!(open_approved(changed.as_bytes(), &public).is_err());
        assert!(open_approved(text.trim_end().as_bytes(), &public).is_err());
        assert!(open_approved(&[0xff, 0xfe], &public).is_err());
        assert!(open_approved(text.as_bytes(), "zz").is_err());
    }

    fn container_bytes(plan: &Plan, body: Vec<u8>) -> Vec<u8> {
        let mut data = body;
        data.resize(plan.capacity("uboot_a").unwrap(), 0);
        data
    }

    fn session(name: &str, data: Option<&[u8]>) -> Store {
        let base = std::env::var_os("OPENDOT_TEST_TMP")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let root = base.join(format!("container-{name}-{}", crate::core::bytes::nonce()));
        let store = Store::open_session(&root).unwrap();
        if let Some(data) = data {
            store.save("package/uboot", data).unwrap();
        }
        store
    }

    fn single(sum: &str) -> UbootSums {
        UbootSums {
            single: sum.to_owned(),
            ..UbootSums::default()
        }
    }

    fn refusal(plan: &Plan, data: Option<Vec<u8>>) -> String {
        let store = session("refuse", data.as_deref());
        let sum = data
            .as_deref()
            .map(crate::core::bytes::sha)
            .unwrap_or_else(|| "a".repeat(64));
        match check_uboot(plan, &store, &single(&sum)) {
            Ok(_) => "accepted".to_owned(),
            Err(stop) => stop.text,
        }
    }

    #[test]
    fn the_uboot_container_must_carry_exactly_the_planned_version() {
        use crate::core::fdt::build_uboot;
        let two: &[u8] = &[0, 0, 0, 2];
        let plan = Plan::shipped();
        let good = container_bytes(&plan, build_uboot(&[Some(two)]));
        let store = session("good", Some(&good));
        let sum = crate::core::bytes::sha(&good);
        let Ok(Uboot::Single(digest)) = check_uboot(&plan, &store, &single(&sum)) else {
            panic!("an unstamped file is taken");
        };
        assert_eq!(digest.sha256, sum);
        assert!(refusal(&plan, None).contains("missing"));
        let (one, three, huge): (&[u8], &[u8], &[u8]) = (&[0, 0, 0, 1], &[0, 0, 0, 3], &[0xff; 4]);
        for versions in [
            &[Some(one)][..],
            &[Some(three)],
            &[Some(huge)],
            &[Some(two), Some(three)],
            &[Some(three), Some(two)],
            &[Some(two), None],
            &[None],
            &[],
        ] {
            let text = refusal(&plan, Some(container_bytes(&plan, build_uboot(versions))));
            assert!(
                text.contains("anti-rollback version 2"),
                "{versions:?}: {text}"
            );
        }
        let wrong_length = build_uboot(&[Some(&[0, 0, 2])]);
        let text = refusal(&plan, Some(container_bytes(&plan, wrong_length)));
        assert!(text.contains("damaged"), "{text}");
        let mut tail = good.clone();
        *tail.last_mut().unwrap() = 0xff;
        assert!(refusal(&plan, Some(tail)).contains("damaged"));
        let mut short = container_bytes(&plan, build_uboot(&[Some(two)]));
        short.pop();
        assert!(refusal(&plan, Some(short)).contains("exactly"));
        let mut grown = container_bytes(&plan, build_uboot(&[Some(two)]));
        grown.push(0);
        assert!(refusal(&plan, Some(grown)).contains("exactly"));
        let plain_data = vec![0x11u8; plan.capacity("uboot_a").unwrap()];
        assert!(refusal(&plan, Some(plain_data)).contains("not a FIT"));
        let store = session("sum", Some(&good));
        let other = "b".repeat(64);
        assert!(
            check_uboot(&plan, &store, &single(&other))
                .unwrap_err()
                .text
                .contains("SHA-256")
        );
        assert!(
            check_uboot(&plan, &store, &single(&sum.to_uppercase()))
                .unwrap_err()
                .text
                .contains("SHA-256")
        );
    }
}
