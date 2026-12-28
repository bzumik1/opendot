use crate::api::{Outcome, Stop};
use crate::core::bytes::text;
use crate::core::journal::{Manifest, MtdInfo, Part};
use crate::core::od1::{Mtd, Od1};
use crate::core::plan::Plan;
use crate::core::store::{Store, digest_source};
use crate::core::ubi::{Geometry, IdmeCheck, RawSource, compare_idme};
use std::sync::Mutex;

const MANIFEST: &str = "backup/manifest.json";
const GEOMETRY_LIMIT: u64 = 1 << 32;

pub fn part_path(mtd: u32, index: u32) -> String {
    format!("backup/mtd{mtd}/{index:04}")
}

pub fn read_manifest(store: &Store) -> Outcome<Option<Manifest>> {
    if store.open(MANIFEST)?.is_none() {
        return Ok(None);
    }
    let raw = store.load(MANIFEST, Some(1_048_576))?;
    let manifest: Manifest = serde_json::from_str(&text(&raw)?)
        .map_err(|_| Stop::new("E_SESSION", "The backup list is damaged."))?;
    if manifest.version != 1
        || manifest
            .mtds
            .iter()
            .any(|mtd| mtd.size == 0 || mtd.erase == 0 || mtd.write == 0 || mtd.oob == 0)
        || manifest
            .parts
            .iter()
            .any(|part| !crate::core::bytes::is_hex(&part.sha256, 64))
    {
        return Err(Stop::new("E_SESSION", "The backup list is damaged."));
    }
    Ok(Some(manifest))
}

fn geometry(plan: &Plan, mtds: &[Mtd]) -> Outcome<Vec<MtdInfo>> {
    let limits = &plan.limits;
    if mtds.len() != plan.device.mtd_count {
        return Err(Stop::new(
            "E_DEVICE",
            format!(
                "The Echo shows {} flash partitions instead of {}.",
                mtds.len(),
                plan.device.mtd_count
            ),
        ));
    }
    let mut total = 0u64;
    for (index, mtd) in mtds.iter().enumerate() {
        total = total.saturating_add(mtd.size);
        let flags = if index == plan.device.ubi_mtd {
            "0x400"
        } else {
            "0x0"
        };
        if mtd.index as usize != index
            || mtd.flags != flags
            || mtd.erase != limits.peb as u64
            || mtd.write != limits.page as u64
            || mtd.oob != limits.oob as u64
            || mtd.size == 0
            || mtd.size % limits.peb as u64 != 0
            || total > GEOMETRY_LIMIT
        {
            return Err(Stop::new(
                "E_DEVICE",
                format!(
                    "The flash partition mtd{} is not the one this kit knows.",
                    mtd.index
                ),
            ));
        }
    }
    if mtds[plan.device.ubi_mtd].name != "ubi0" {
        return Err(Stop::new(
            "E_DEVICE",
            "The last flash partition is not ubi0.",
        ));
    }
    Ok(mtds
        .iter()
        .map(|mtd| MtdInfo {
            index: mtd.index,
            size: mtd.size,
            erase: mtd.erase,
            write: mtd.write,
            oob: mtd.oob,
            name: mtd.name.clone(),
        })
        .collect())
}

pub fn backup_size(mtds: &[MtdInfo]) -> u64 {
    mtds.iter()
        .map(|mtd| {
            mtd.size
                .saturating_add((mtd.size / mtd.write).saturating_mul(mtd.oob))
        })
        .fold(0, u64::saturating_add)
}

struct Want {
    mtd: u32,
    index: u32,
    offset: u64,
    length: u64,
}

fn part_count(plan: &Plan, mtds: &[MtdInfo]) -> u64 {
    let chunk = plan.limits.nand_chunk as u64;
    mtds.iter()
        .map(|mtd| mtd.size.div_ceil(chunk))
        .fold(0, u64::saturating_add)
}

fn expected_parts<'a>(plan: &Plan, mtds: &'a [MtdInfo]) -> impl Iterator<Item = Want> + 'a {
    let chunk = plan.limits.nand_chunk as u64;
    mtds.iter().flat_map(move |mtd| {
        (0..mtd.size.div_ceil(chunk)).map(move |index| Want {
            mtd: mtd.index,
            index: index as u32,
            offset: index * chunk,
            length: chunk.min(mtd.size - index * chunk),
        })
    })
}

fn part_good(store: &Store, part: &Part) -> Outcome<bool> {
    let Some(source) = store.open(&part_path(part.mtd, part.index))? else {
        return Ok(false);
    };
    Ok(source.size() == part.bytes
        && digest_source(source.as_ref(), 0, &mut |_| {})?.sha256 == part.sha256)
}

fn save_manifest(store: &Store, manifest: &Manifest) -> Outcome<()> {
    let mut text =
        serde_json::to_string(manifest).map_err(|e| Stop::new("E_UNEXPECTED", e.to_string()))?;
    text.push('\n');
    store.save(MANIFEST, text.as_bytes())
}

pub fn run_backup(
    plan: &Plan,
    od: &mut Od1,
    store: &Store,
    boot: &str,
    progress: &mut dyn FnMut(u64, u64),
    on_replaced: &mut dyn FnMut() -> Outcome<()>,
) -> Outcome<Manifest> {
    let mtds = geometry(plan, &od.mtds()?)?;
    let present = read_manifest(store)?;
    if present.as_ref().is_some_and(|present| present.mtds != mtds) {
        return Err(Stop::new(
            "E_DEVICE",
            "This folder holds the backup of another Echo.",
        ));
    }
    let mut manifest = present.unwrap_or(Manifest {
        version: 1,
        mtds: mtds.clone(),
        parts: Vec::new(),
        complete: false,
    });
    let total = backup_size(&mtds);
    let oob = plan.limits.oob as u64;
    let page = plan.limits.page as u64;
    let mut done = 0u64;
    manifest.complete = false;
    for want in expected_parts(plan, &mtds) {
        let at = manifest
            .parts
            .iter()
            .position(|part| part.mtd == want.mtd && part.index == want.index);
        let old = at.map(|at| manifest.parts[at].clone());
        let good = match &old {
            Some(old) => part_good(store, old)?,
            None => false,
        };
        let stale_boot = old.as_ref().is_some_and(|old| old.boot != boot);
        if !good || stale_boot {
            let read = od.nand(want.mtd, want.offset, want.length)?;
            if !good || old.as_ref().is_none_or(|old| read.sha256 != old.sha256) {
                let base = done;
                let data = od.get("chunk", read.size, &read.sha256, &mut |part| {
                    progress(base + part, total)
                })?;
                on_replaced()?;
                store.save(&part_path(want.mtd, want.index), &data)?;
            }
            let part = Part {
                mtd: want.mtd,
                index: want.index,
                offset: want.offset,
                length: want.length,
                bytes: read.size,
                sha256: read.sha256,
                ecc: read.ecc,
                boot: boot.to_owned(),
            };
            if !part_good(store, &part)? {
                return Err(Stop::new(
                    "E_DISK",
                    "A backup part could not be read back from the disk.",
                ));
            }
            match at {
                Some(at) => manifest.parts[at] = part,
                None => manifest.parts.push(part),
            }
            save_manifest(store, &manifest)?;
            od.remove("chunk")?;
        }
        done += want.length + want.length / page * oob;
        progress(done, total);
    }
    manifest.complete = true;
    let sums: String = manifest
        .parts
        .iter()
        .map(|part| {
            format!(
                "{}  {}\n",
                part.sha256,
                &part_path(part.mtd, part.index)[7..]
            )
        })
        .collect();
    store.save("backup/SHA256SUMS", sums.as_bytes())?;
    save_manifest(store, &manifest)?;
    Ok(manifest)
}

fn incomplete() -> Stop {
    Stop::new(
        "E_BACKUP",
        "The backup is not complete. Nothing is written without it.",
    )
}

pub fn verify_backup(
    plan: &Plan,
    store: &Store,
    progress: &mut dyn FnMut(u64, u64),
) -> Outcome<Manifest> {
    let manifest = read_manifest(store)?
        .filter(|manifest| manifest.complete)
        .ok_or_else(incomplete)?;
    if manifest.mtds.len() != plan.device.mtd_count
        || part_count(plan, &manifest.mtds) != manifest.parts.len() as u64
    {
        return Err(incomplete());
    }
    let total = backup_size(&manifest.mtds);
    let mut done = 0u64;
    for (part, expected) in manifest
        .parts
        .iter()
        .zip(expected_parts(plan, &manifest.mtds))
    {
        let sound = part.mtd == expected.mtd
            && part.index == expected.index
            && part.offset == expected.offset
            && part.length == expected.length
            && part.bytes
                == part.length + part.length / plan.limits.page as u64 * plan.limits.oob as u64
            && part_good(store, part)?;
        if !sound {
            return Err(Stop::new(
                "E_BACKUP",
                format!(
                    "The backup part {} is missing or damaged. Nothing is written without a whole backup.",
                    part_path(part.mtd, part.index)
                ),
            ));
        }
        done += part.bytes;
        progress(done, total);
    }
    Ok(manifest)
}

pub struct BackupUbi<'a> {
    store: &'a Store,
    mtd: u32,
    pebs: usize,
    size: u64,
    cached: Mutex<Option<(u64, Vec<u8>)>>,
}

pub fn ubi_source<'a>(
    plan: &Plan,
    store: &'a Store,
    manifest: &Manifest,
) -> Outcome<BackupUbi<'a>> {
    let mtd = manifest
        .mtds
        .get(plan.device.ubi_mtd)
        .ok_or_else(incomplete)?;
    let geo = Geometry::of(plan);
    Ok(BackupUbi {
        store,
        mtd: mtd.index,
        pebs: mtd.size as usize / geo.peb,
        size: (plan.limits.nand_chunk / geo.peb * geo.raw_peb()) as u64,
        cached: Mutex::new(None),
    })
}

impl RawSource for BackupUbi<'_> {
    fn pebs(&self) -> usize {
        self.pebs
    }

    fn read(&self, offset: u64, length: usize) -> Outcome<Vec<u8>> {
        let index = offset / self.size;
        let mut cache = self.cached.lock().expect("cache lock");
        if cache.as_ref().is_none_or(|(have, _)| *have != index) {
            let data = self.store.load(&part_path(self.mtd, index as u32), None)?;
            *cache = Some((index, data));
        }
        let (_, data) = cache.as_ref().expect("cache is filled");
        let start = (offset - index * self.size) as usize;
        if start + length > data.len() {
            return Err(Stop::new("E_BACKUP", "The backup is cut off."));
        }
        Ok(data[start..start + length].to_vec())
    }
}

pub fn identity_check(
    plan: &Plan,
    od: &mut Od1,
    store: &Store,
    manifest: &Manifest,
    peb: u32,
) -> Outcome<IdmeCheck> {
    let peb = u64::from(peb);
    let read = od.nand(
        plan.device.ubi_mtd as u32,
        peb * plan.limits.peb as u64,
        plan.limits.peb as u64,
    )?;
    let now = od.get("chunk", read.size, &read.sha256, &mut |_| {})?;
    od.remove("chunk")?;
    let raw = Geometry::of(plan).raw_peb();
    let dump = ubi_source(plan, store, manifest)?.read(peb * raw as u64, raw)?;
    compare_idme(plan, &dump, &now)
}

pub fn ecc_offsets(plan: &Plan, manifest: &Manifest) -> Vec<u64> {
    manifest
        .parts
        .iter()
        .filter(|part| part.mtd as usize == plan.device.ubi_mtd)
        .flat_map(|part| part.ecc.iter().copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::bytes::nonce;

    fn store() -> Store {
        let base = std::env::var_os("OPENDOT_TEST_TMP")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let path = base.join(format!("backup-{}", nonce()));
        std::fs::create_dir_all(&path).unwrap();
        Store::open_session(&path.join("s")).unwrap()
    }

    fn list(count: usize, size: u64, write: u64, oob: u64) -> Manifest {
        let mtd = |index| MtdInfo {
            index,
            size,
            erase: 262_144,
            write,
            oob,
            name: format!("mtd{index}"),
        };
        Manifest {
            version: 1,
            mtds: (0..count as u32).map(mtd).collect(),
            parts: Vec::new(),
            complete: true,
        }
    }

    #[test]
    fn a_backup_list_of_an_impossible_size_is_refused_before_it_is_walked() {
        let plan = Plan::shipped();
        let count = plan.device.mtd_count;
        for (size, write, oob) in [
            (u64::MAX, 4096, 256),
            (1 << 62, 1, u64::MAX),
            (1 << 40, 4096, 256),
        ] {
            let store = store();
            let list = list(count, size, write, oob);
            store
                .save(MANIFEST, &serde_json::to_vec(&list).unwrap())
                .unwrap();
            assert!(backup_size(&list.mtds) >= size);
            let stop = verify_backup(&plan, &store, &mut |_, _| {}).unwrap_err();
            assert_eq!(stop.code, "E_BACKUP");
        }
    }

    #[test]
    fn the_expected_parts_cover_every_partition_in_order() {
        let plan = Plan::shipped();
        let chunk = plan.limits.nand_chunk as u64;
        let list = list(2, chunk * 2 + 1, 4096, 256);
        let parts: Vec<_> = expected_parts(&plan, &list.mtds)
            .map(|want| (want.mtd, want.index, want.offset, want.length))
            .collect();
        assert_eq!(parts.len() as u64, part_count(&plan, &list.mtds));
        assert_eq!(
            parts,
            [
                (0, 0, 0, chunk),
                (0, 1, chunk, chunk),
                (0, 2, chunk * 2, 1),
                (1, 0, 0, chunk),
                (1, 1, chunk, chunk),
                (1, 2, chunk * 2, 1),
            ]
        );
    }
}
