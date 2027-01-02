use super::Core;
use super::backup::SAVED;
use super::journal::{API_KEY, FILES, ORDER, Open, Phase, Proof, Restart, SecondState, Sum};
use crate::api::{Outcome, Part, PlugWhy, Stop};
use crate::core::access::Access;
use crate::core::backup::{identity_check, read_manifest};
use crate::core::bytes::sha;
use crate::core::engine::{hide, passed};
use crate::core::keys::{api_key_file, noise_key, normal_mac};
use crate::core::od1::{Hello, JobResult};
use crate::core::package::{FIT, SYSTEM};
use crate::core::plan::Slot;
use crate::core::record::{NO_BUILD, SlotRecord, build_id, record_image};
use crate::core::stop::link_lost;
use crate::core::store::{BytesSource, Source, digest_source};
use crate::core::ubi::IdmeCheck;
use std::time::Duration;

const FLASH_LINE: &str = "opendot-flash: ";
const MTD_LINE: &str = "MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard";
const NO_RECORD: &str = "cache: no valid record, U-Boot starts slot a";
const FACTORY: &str = "VERIFIED userdata has no opendot and no techo5-linux";
const RAM_LIMIT: Duration = Duration::from_secs(60);

pub const ACCESS_FILES: [(&str, &str); 4] = [
    ("wpa_supplicant.conf", "wpa_supplicant.conf"),
    ("authorized_keys", "authorized_keys"),
    (
        "dropbear_ed25519_host_key",
        "dropbear/dropbear_ed25519_host_key",
    ),
    ("wlan-mac", "wlan-mac"),
];

pub fn proof(volume: &str, bytes: u64, sum: &str) -> String {
    format!("VERIFIED {volume} {bytes} bytes {sum}, upd_marker 0, corrupted 0")
}

pub fn says(outcome: &JobResult, text: &str) -> bool {
    outcome.lines.iter().any(|line| line.contains(text))
}

fn another() -> Stop {
    Stop::new(
        "E_DEVICE",
        "This is not the Echo that the installation began with.",
    )
}

struct Loaded {
    file: String,
    bytes: u64,
    sum: String,
}

fn accepted(outcome: &JobResult) -> Option<String> {
    let line = format!("{FLASH_LINE}{ORDER}");
    (outcome.code == Some(0)
        && outcome.lines.iter().filter(|found| **found == line).count() == 1
        && !says(outcome, "neither uboot_a nor uboot_b"))
    .then(|| ORDER.to_owned())
}

fn wanted_after(phase: Phase, step: Phase) -> bool {
    phase < Phase::Restore && phase > step
}

impl Core {
    pub(super) fn flash(&mut self, args: &[&str], part: Part) -> Outcome<JobResult> {
        let args: Vec<String> = args.iter().map(|word| (*word).to_owned()).collect();
        self.work(part, 0, 0);
        let mut od = self.link.take().ok_or_else(link_lost)?;
        let result = od.flash(&args, &mut |_| self.work(part, 0, 0));
        self.link = Some(od);
        result
    }

    pub(super) fn must(
        &mut self,
        args: &[&str],
        wanted: &[String],
        part: Part,
    ) -> Outcome<JobResult> {
        passed(self.flash(args, part)?, wanted)
    }

    pub(super) fn settle(&mut self) -> Outcome<(Hello, Option<JobResult>)> {
        let od = self.od()?;
        let hello = od.hello()?;
        if hello.job == "none" {
            return Ok((hello, None));
        }
        let result = od.drain(&mut |_| {})?;
        if let Some(result) = &result {
            self.settled = Some((hello.boot, result.clone()));
        }
        Ok((self.od()?.hello()?, result))
    }

    pub(super) fn attach(&mut self) -> Outcome<bool> {
        if !self.flasher()? {
            return Ok(false);
        }
        self.still_newest()?;
        let (hello, _) = self.settle()?;
        if self.confirmed.as_ref() == Some(&hello.boot) && hello.attached {
            return Ok(true);
        }
        let unit = self
            .journal
            .unit
            .clone()
            .ok_or_else(|| Stop::new("E_STATE", "The Echo was not identified yet."))?;
        self.verify_saved()?;
        let compared = self.compared.as_ref() == Some(&hello.boot);
        if !hello.attached && !compared && !self.identity_in_place()? {
            self.later_dump()?;
        }
        if !self.journal.attached {
            self.journal.attached = true;
            self.persist()?;
        }
        let outcome = self.flash(&["attach", &unit], Part::Preparing)?;
        if says(&outcome, "this is another unit") {
            return Err(another());
        }
        passed(outcome, &[MTD_LINE.to_owned(), format!("unit {unit}")])?;
        if self.reconcile && self.journal.phase < Phase::Restore {
            self.verify_expected()?;
        }
        self.reconcile = false;
        self.recheck_settings()?;
        self.confirmed = Some(hello.boot);
        Ok(true)
    }

    fn identity_in_place(&mut self) -> Outcome<bool> {
        let dump = self.folder(&self.dump_folder())?;
        let manifest = read_manifest(&dump)?;
        let (Some(manifest), Some(peb)) = (manifest, self.journal.idme_peb) else {
            return Err(Stop::new("E_BACKUP", "The backup is not complete."));
        };
        let plan = self.setup.plan.clone();
        Ok(identity_check(&plan, self.od()?, &dump, &manifest, peb)? == IdmeCheck::Same)
    }

    fn recheck_settings(&mut self) -> Outcome<()> {
        let phase = self.journal.phase;
        if !self.journal.recheck || phase >= Phase::Restore || phase <= Phase::Access {
            return Ok(());
        }
        if self.journal.write.is_none() {
            self.begin_write(None)?;
        }
        self.access_run()?;
        if phase > Phase::Provision {
            self.provision_run()?;
            self.discard("stage")?;
            self.discard("backup.tar")?;
        }
        let paired = self.journal.damaged.contains("uboot_a");
        if !paired
            && self
                .journal
                .write
                .as_ref()
                .is_some_and(|open| open.volume.is_none())
        {
            self.journal.write = None;
        }
        self.journal.recheck = false;
        self.persist()
    }

    pub(super) fn upload(&mut self, name: &str, source: &dyn Source) -> Outcome<String> {
        let od = self.od()?;
        od.remove(name)?;
        od.put(name, source, &mut |_| {})?;
        Ok(od.path(name))
    }

    pub(super) fn discard(&mut self, name: &str) -> Outcome<()> {
        self.od()?.remove(name)
    }

    pub(super) fn begin_write(&mut self, volume: Option<&str>) -> Outcome<()> {
        self.journal.write = Some(Open {
            step: self.journal.phase,
            volume: volume.map(str::to_owned),
        });
        if let Some(name) = volume {
            self.journal.damaged.insert(name.to_owned());
            if let Some(slot) = name.strip_prefix("system_") {
                self.journal.damaged.insert(format!("boot_{slot}"));
            }
        }
        self.journal.written = true;
        self.persist()?;
        self.publish();
        Ok(())
    }

    pub(super) fn end_write(&mut self) -> Outcome<()> {
        self.journal.write = None;
        self.persist()
    }

    pub(super) fn commit(&mut self, next: Phase) -> Outcome<()> {
        self.journal.write = None;
        self.advance(next)
    }

    pub(super) fn holds(&mut self, volume: &str, bytes: u64, sum: &str) -> Outcome<bool> {
        let outcome = self.flash(&["verify", volume, &bytes.to_string(), sum], Part::Verify)?;
        let line = format!("{FLASH_LINE}{}", proof(volume, bytes, sum));
        Ok(outcome.code == Some(0) && outcome.lines.contains(&line))
    }

    fn records(&mut self, seq: u32) -> Outcome<Vec<u8>> {
        let system = self.role(SYSTEM)?;
        let build = build_id(&system)?;
        let record = SlotRecord {
            seq,
            active: Slot::B,
            flags: if seq == 1 { 4 | 2 } else { 4 | 2 | 1 },
            max_fail: 3,
            build_a: if seq == 1 {
                NO_BUILD.to_owned()
            } else {
                build.clone()
            },
            build_b: build,
        };
        record_image(&record, self.setup.plan.leb())
    }

    fn full_digest(&self, source: &dyn Source, volume: &str) -> Outcome<(u64, String, String)> {
        let capacity = self.setup.plan.capacity(volume)? as u64;
        let digest = digest_source(source, capacity, &mut |_| {})?;
        Ok((digest.bytes, digest.sha256, digest.full))
    }

    fn expected(&mut self, volume: &str) -> Outcome<String> {
        let phase = self.journal.phase;
        let written = match volume {
            "system_b" => wanted_after(phase, Phase::SystemB).then_some(SYSTEM),
            "boot_b" => wanted_after(phase, Phase::BootB).then_some(FIT),
            "system_a" => wanted_after(phase, Phase::SystemA).then_some(SYSTEM),
            "boot_a" => wanted_after(phase, Phase::BootA).then_some(FIT),
            "uboot_a" | "uboot_b" => wanted_after(phase, Phase::Pair).then_some(volume),
            _ => None,
        };
        if let Some(role) = written {
            let source = BytesSource(self.role(role)?);
            return Ok(self.full_digest(&source, volume)?.2);
        }
        if volume == "cache" && wanted_after(phase, Phase::Record1) {
            let data = self.records(if wanted_after(phase, Phase::Record2) {
                2
            } else {
                1
            })?;
            return Ok(self.full_digest(&BytesSource(data), volume)?.2);
        }
        self.journal
            .volumes
            .get(volume)
            .cloned()
            .ok_or_else(|| Stop::new("E_STATE", "The factory volumes were not saved."))
    }

    pub(super) fn verify_expected(&mut self) -> Outcome<()> {
        let restoring = self.journal.phase >= Phase::Restore;
        let mut read = Vec::new();
        for (index, volume) in SAVED.into_iter().enumerate() {
            if !restoring && self.journal.damaged.contains(volume) {
                continue;
            }
            self.work(Part::Verify, index as u64, SAVED.len() as u64);
            let sum = self.expected(volume)?;
            let bytes = self.setup.plan.capacity(volume)? as u64;
            if !self.holds(volume, bytes, &sum)? {
                return Err(Stop::new(
                    "E_FLASHSTATE",
                    format!("{volume} does not hold what this step expects."),
                ));
            }
            read.push(volume);
        }
        let mut changed = false;
        for volume in read {
            changed |= self.journal.damaged.remove(volume);
        }
        if changed {
            self.persist()?;
        }
        Ok(())
    }

    pub(super) fn verify_step(&mut self, next: Phase) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        self.verify_expected()?;
        self.advance(next)
    }

    pub(super) fn detach(&mut self) -> Outcome<()> {
        self.confirmed = None;
        self.must(&["detach"], &[], Part::Closing).map(|_| ())
    }

    fn accept_proof(&mut self, boot: String, order: String) -> Outcome<()> {
        self.journal.acceptance = Some(Proof {
            boot_id: boot,
            order,
        });
        self.advance(Phase::Cycle2)?;
        self.detach()
    }

    pub(super) fn accept(&mut self) -> Outcome<()> {
        if !self.flasher()? {
            return Ok(());
        }
        let boot = self.boot.clone().unwrap_or_default();
        self.settle()?;
        if self.journal.accepting.as_ref() == Some(&boot)
            && let Some((of, result)) = &self.settled
            && *of == boot
            && let Some(order) = accepted(result)
        {
            return self.accept_proof(boot, order);
        }
        if !self.attach()? {
            return Ok(());
        }
        let status = self.flash(&["status"], Part::WayBack)?;
        let clean = says(&status, ", ro_mode 0")
            && status
                .lines
                .iter()
                .any(|line| *line == format!("{FLASH_LINE}{NO_RECORD}"))
            && self.setup.plan.volumes.iter().all(|volume| {
                status.lines.contains(&format!(
                    "{FLASH_LINE}volume {} {} upd_marker 0 corrupted 0",
                    volume.id, volume.name
                ))
            });
        if status.code != Some(0) || !clean {
            return Err(Stop::new(
                "E_FLASHSTATE",
                "The flash of the Echo is not in its factory state.",
            ));
        }
        if self.od()?.hello()?.rolling.is_some() {
            return Err(Stop::new(
                "E_POWER",
                "An earlier check is still open. Cut the power.",
            ));
        }
        self.verify_expected()?;
        let list = self.upload_way_back()?;
        let sum = self.journal.factory_list.clone().unwrap_or_default();
        self.journal.accepting = Some(boot.clone());
        self.persist()?;
        let outcome = self.flash(&["rollback", "factory", &list, &sum], Part::WayBack)?;
        let Some(order) = accepted(&outcome) else {
            let reason = outcome.lines.last().map_or("no answer", String::as_str);
            return Err(Stop::new(
                "E_FLASH",
                format!(
                    "The way back was not accepted by the Echo, so nothing is written: {}",
                    hide(reason)
                ),
            ));
        };
        self.accept_proof(boot, order)
    }

    fn started_cold(&self) -> Option<String> {
        let proof = self.journal.acceptance.as_ref()?;
        self.boot
            .clone()
            .filter(|boot| *boot != proof.boot_id)
            .filter(|boot| self.journal.cold_starts.last() == Some(boot))
    }

    pub(super) fn cycle2(&mut self) -> Outcome<()> {
        let linked = self.link.as_mut().is_some_and(|od| od.hello().is_ok());
        if (linked || self.join().is_ok()) && self.settle()?.0.attached {
            self.detach()?;
        }
        self.planned = false;
        if self.started_cold().is_some() {
            self.unsure = false;
        } else {
            if self.boot.as_ref() != self.journal.cold_starts.last() {
                self.journal.nand_start = true;
                self.persist()?;
            }
            self.plug_cycle(PlugWhy::BackedUp)?;
        }
        if !self.after_start()? {
            return Ok(());
        }
        if self.started_cold().is_none() {
            return Err(Stop::new("E_POWER", "The Echo was not started anew."));
        }
        if self.od()?.hello()?.rolling.is_some() {
            return Err(Stop::new("E_POWER", "The power of the Echo was not cut."));
        }
        self.journal.nand_start = false;
        self.advance(Phase::Open)
    }

    pub(super) fn form(&mut self, ssid: &str, password: &str) -> Outcome<()> {
        self.verify_saved()?;
        let access = Access::make(ssid, password)?;
        let store = self.store();
        access.save(&store, "unit")?;
        let mac = access.wlan_mac.trim().to_owned();
        let file = api_key_file(&normal_mac(&mac)?, &noise_key()?);
        store.save(API_KEY, &file)?;
        for path in FILES {
            let sum = sha(&store.load(path, Some(65536))?);
            self.journal.files.insert(path.to_owned(), sum);
        }
        self.journal.mac = Some(mac);
        if !self.recovery_copy()? {
            self.journal.second.state = SecondState::Lost;
            self.journal.second.folder = None;
            self.advance(Phase::Second)?;
            return Err(Stop::new(
                "E_COPY",
                "The second copy is not whole any more.",
            ));
        }
        self.advance(Phase::Accept)
    }

    pub(super) fn upload_way_back(&mut self) -> Outcome<String> {
        let list = self.saved_list()?;
        let list = self.upload("factory/sums", &BytesSource(list))?;
        for name in ["uboot_a", "uboot_b"] {
            let data = self.saved(name)?;
            self.upload(&format!("factory/{name}.bin"), &BytesSource(data))?;
        }
        Ok(list)
    }

    pub(super) fn open_unit(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        self.advance(Phase::VerifyFactory)
    }

    fn may_write(&self) -> bool {
        let Some(proof) = &self.journal.acceptance else {
            return false;
        };
        let mut starts = self.journal.cold_starts.clone();
        starts.sort();
        starts.dedup();
        starts.len() >= 2 && starts.iter().any(|boot| *boot != proof.boot_id)
    }

    pub(super) fn upload_access(&mut self) -> Outcome<String> {
        self.discard("access")?;
        for (name, _) in ACCESS_FILES {
            let data = self.own(&format!("unit/access/{name}"))?;
            self.upload(&format!("access/{name}"), &BytesSource(data))?;
        }
        Ok(self.od()?.path("access"))
    }

    fn factory_userdata(&mut self) -> Outcome<()> {
        let outcome = self.flash(&["access", "check"], Part::Preparing)?;
        if says(&outcome, "REFUSED: userdata already holds ") {
            return Err(self.differs(vec!["userdata".to_owned()]));
        }
        if says(&outcome, "REFUSED: userdata ") {
            return Err(self.differs(vec!["userdata-state".to_owned()]));
        }
        passed(outcome, &[FACTORY.to_owned()]).map(|_| ())
    }

    fn access_run(&mut self) -> Outcome<()> {
        let folder = self.upload_access()?;
        let mut wanted: Vec<String> = ACCESS_FILES
            .iter()
            .map(|(_, path)| format!("VERIFIED userdata/techo5-linux/{path}"))
            .collect();
        wanted.push("VERIFIED the rest of userdata unchanged".to_owned());
        self.must(&["access", &folder], &wanted, Part::Settings)?;
        Ok(())
    }

    pub(super) fn access(&mut self) -> Outcome<()> {
        if !self.journal.written && !self.may_write() {
            return self.advance(Phase::Cycle2);
        }
        if !self.attach()? {
            return Ok(());
        }
        if !self.journal.written {
            self.verify_saved()?;
            self.factory_userdata()?;
        }
        self.begin_write(None)?;
        self.access_run()?;
        self.commit(Phase::Provision)
    }

    pub(super) fn provision_run(&mut self) -> Outcome<()> {
        self.discard("stage")?;
        self.discard("backup.tar")?;
        let key = self.own(API_KEY)?;
        self.upload("stage/api.key", &BytesSource(key))?;
        let stage = self.od()?.path("stage");
        let backup = self.od()?.path("backup.tar");
        let wanted = [
            "VERIFIED userdata/opendot/api.key".to_owned(),
            "VERIFIED techo5-linux unchanged".to_owned(),
        ];
        self.must(&["provision", &stage, &backup], &wanted, Part::Settings)?;
        Ok(())
    }

    pub(super) fn provision(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        self.begin_write(None)?;
        self.provision_run()?;
        self.commit(Phase::Baseline)?;
        self.discard("stage")?;
        self.discard("backup.tar")
    }

    pub(super) fn first_backup(&mut self) -> Outcome<(String, Sum)> {
        self.discard("first.tar")?;
        let path = self.od()?.path("first.tar");
        let outcome = self.flash(&["baseline", &path], Part::Settings)?;
        passed(outcome, &[])?;
        let od = self.od()?;
        let (bytes, sum) = od
            .stat("first.tar", None)?
            .ok_or_else(|| Stop::new("E_FILE", "The first backup of the settings is missing."))?;
        let data = od.get("first.tar", bytes, &sum, &mut |_| {})?;
        if sha(&data) != sum {
            return Err(Stop::new("E_HASH", "Data from the Echo was damaged."));
        }
        let found = Sum { bytes, sha256: sum };
        if self
            .journal
            .baseline
            .as_ref()
            .is_some_and(|first| *first != found)
        {
            return Err(Stop::new(
                "E_FLASHSTATE",
                "The first backup of the settings on the Echo is not the one of this installation.",
            ));
        }
        self.store().save("unit/first.tar", &data)?;
        Ok((path, found))
    }

    pub(super) fn baseline(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        let (_, sum) = self.first_backup()?;
        self.journal.baseline = Some(sum);
        self.advance(Phase::SystemB)?;
        self.discard("first.tar")
    }

    fn write_volume(&mut self, volume: &str, source: &dyn Source, part: Part) -> Outcome<()> {
        let (bytes, sum, full) = self.full_digest(source, volume)?;
        let capacity = self.setup.plan.capacity(volume)? as u64;
        let next = self.journal.phase.next();
        if self.journal.write.is_some() && self.holds(volume, capacity, &full)? {
            self.journal.damaged.remove(volume);
            return self.commit(next);
        }
        let file = self.upload("image", source)?;
        self.begin_write(Some(volume))?;
        self.must(
            &["write", volume, &file, &sum],
            &[proof(volume, bytes, &sum)],
            part,
        )?;
        self.journal.damaged.remove(volume);
        self.commit(next)?;
        self.discard("image")
    }

    pub(super) fn write_image(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        let (volume, role) = match self.journal.phase {
            Phase::SystemB => ("system_b", SYSTEM),
            Phase::BootB => ("boot_b", FIT),
            Phase::SystemA => ("system_a", SYSTEM),
            _ => ("boot_a", FIT),
        };
        let source = BytesSource(self.role(role)?);
        self.write_volume(volume, &source, Part::System)
    }

    pub(super) fn write_record(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        let seq = if self.journal.phase == Phase::Record1 {
            1
        } else {
            2
        };
        let data = self.records(seq)?;
        self.write_volume("cache", &BytesSource(data), Part::BootFiles)
    }

    pub(super) fn ram_uboot(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        self.detach()?;
        self.journal.restart = Some(Restart::Ram);
        self.persist()?;
        self.work(Part::Loader, 0, 0);
        let mut od = self.link.take().ok_or_else(link_lost)?;
        let hardware = self.setup.outside.hardware.clone();
        let stop = self.stop.clone();
        let watch = hardware.watch();
        let port = std::thread::scope(|scope| {
            let waiter = scope.spawn(|| hardware.bl2(RAM_LIMIT, &stop));
            let asked = od.reboot();
            let port = waiter
                .join()
                .unwrap_or_else(|_| Err(Stop::new("E_BL2", "The wait for the Echo failed.")));
            drop(od);
            port.or_else(|stop| asked.and(Err(stop)))
        });
        self.drop_link();
        let pipe = port.and_then(|port| self.ram_uboot_on(port));
        self.journal.restart = None;
        match pipe {
            Ok(pipe) => {
                self.pipe = Some(pipe);
                self.count_windows(watch.as_ref())?;
                self.advance(Phase::DryRun)
            }
            Err(_) => {
                self.journal.nand_start = true;
                self.persist()?;
                self.planned = true;
                Err(Stop::new(
                    "E_BL2",
                    "The Echo did not come back after the restart.",
                ))
            }
        }
    }

    pub(super) fn dry_run(&mut self) -> Outcome<()> {
        let Some(mut pipe) = self.pipe.take() else {
            self.planned = true;
            return self.advance(Phase::RamUboot);
        };
        self.work(Part::DryRun, 0, 0);
        let outcome = pipe.dry_run(2);
        drop(pipe);
        self.planned = true;
        match outcome {
            Ok(_) => self.advance(Phase::Cycle3),
            Err(stop) => {
                if stop.code != "E_DRYRUN" {
                    self.journal.phase = Phase::RamUboot;
                    self.persist()?;
                }
                Err(stop)
            }
        }
    }

    pub(super) fn cycle3(&mut self) -> Outcome<()> {
        self.plug_cycle(PlugWhy::Checked)?;
        if !self.after_start()? {
            return Ok(());
        }
        self.advance(Phase::Reopen)
    }

    pub(super) fn reopen(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        if self.od()?.hello()?.rolling.is_some() {
            return Err(Stop::new(
                "E_STATE",
                "A way back is in progress on the Echo.",
            ));
        }
        self.advance(Phase::VerifyAgain)
    }

    fn pair_file(&mut self, volume: &str, source: &dyn Source) -> Outcome<Loaded> {
        let (bytes, sum, _) = self.full_digest(source, volume)?;
        let file = self.upload(&format!("{volume}.fit"), source)?;
        Ok(Loaded { file, bytes, sum })
    }

    fn pair_job(&mut self, command: &str, writes: bool) -> Outcome<JobResult> {
        let first = BytesSource(self.role("uboot_a")?);
        let second = BytesSource(self.role("uboot_b")?);
        let a = self.pair_file("uboot_a", &first)?;
        let b = self.pair_file("uboot_b", &second)?;
        let mut wanted = vec![format!(
            "VERIFIED PAIR uboot_a {} uboot_b {}, one build for both slots",
            a.sum, b.sum
        )];
        if writes {
            wanted.push(proof("uboot_a", a.bytes, &a.sum));
            wanted.push(proof("uboot_b", b.bytes, &b.sum));
            self.journal
                .damaged
                .extend(["uboot_a", "uboot_b"].map(str::to_owned));
            self.begin_write(None)?;
        }
        let args = [command, &a.file, &a.sum, &b.file, &b.sum];
        self.must(&args, &wanted, Part::BootFiles)
    }

    pub(super) fn pair(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        self.role("uboot_a")?;
        self.role("uboot_b")?;
        let written = self
            .journal
            .write
            .is_some()
            .then(|| self.pair_job("verify-pair", false));
        match written {
            Some(Err(stop)) if stop.code == "E_TIMEOUT" => return Err(stop),
            Some(Ok(_)) => {}
            _ => {
                self.pair_job("write-pair", true)?;
            }
        }
        self.journal.damaged.remove("uboot_a");
        self.journal.damaged.remove("uboot_b");
        self.commit(Phase::VerifyPair)
    }

    pub(super) fn verify_pair(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        self.pair_job("verify-pair", false)?;
        self.advance(Phase::Close)
    }

    pub(super) fn close(&mut self) -> Outcome<()> {
        if !self.attach()? {
            return Ok(());
        }
        self.detach()?;
        self.drop_link();
        self.advance(Phase::Cycle4)
    }
}
