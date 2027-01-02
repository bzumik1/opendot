use super::Core;
use super::install::{proof, says};
use super::journal::{Back, Phase};
use crate::api::{Outcome, Part, PlugWhy, Stop};
use crate::core::engine::passed;
use crate::core::store::BytesSource;

const ORDER: &str = "factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, ";
const NO_BACKUP: &str = "userdata holds no first backup";
const STILL_HELD: &str = "userdata still holds opendot or its first backup";
const UNDONE: &str = "VERIFIED userdata has no techo5-linux, the rest of userdata unchanged";

fn odd() -> Stop {
    Stop::new(
        "E_FLASHSTATE",
        "The Echo is in a way back that this installation did not begin.",
    )
}

impl Core {
    pub(super) fn begin_restore(&mut self) -> Outcome<()> {
        if self.journal.restore.is_none() {
            if !self.journal.written {
                return Err(Stop::new(
                    "E_STATE",
                    "Nothing was written, so there is nothing to bring back.",
                ));
            }
            self.journal.restore = Some(Back {
                from: self.journal.phase,
                volumes_done: false,
                redone: false,
                verified: false,
            });
            self.journal.phase = Phase::Restore;
            self.bar = (0, 0);
            self.restored = 0;
        }
        self.journal.problem = None;
        self.journal.restart = None;
        self.planned = false;
        self.persist()
    }

    fn done_with_volumes(&mut self) -> Outcome<()> {
        if let Some(back) = &mut self.journal.restore {
            back.volumes_done = true;
        }
        self.persist()
    }

    fn begin_factory(&mut self) -> Outcome<()> {
        let list = self.upload_way_back()?;
        let sum = self.journal.factory_list.clone().unwrap_or_default();
        self.begin_write(None)?;
        let outcome = self.flash(&["rollback", "factory", &list, &sum], Part::Restoring)?;
        let ordered = says(&outcome, ORDER);
        passed(outcome, &[])?;
        if !ordered {
            return Err(odd());
        }
        self.end_write()
    }

    fn restore_volume(&mut self, name: &str) -> Outcome<()> {
        let sum = self.journal.volumes.get(name).cloned().ok_or_else(odd)?;
        let bytes = self.setup.plan.capacity(name)? as u64;
        let file = format!("factory/{name}.bin");
        let data = self.saved(name)?;
        let path = self.upload(&file, &BytesSource(data))?;
        self.begin_write(Some(name))?;
        self.must(
            &["rollback", name, &path, &sum],
            &[proof(name, bytes, &sum)],
            Part::Restoring,
        )?;
        self.journal.damaged.remove(name);
        self.end_write()?;
        self.restored += 1;
        self.discard(&file)
    }

    fn restore_userdata(&mut self) -> Outcome<bool> {
        self.discard("first.tar")?;
        let path = self.od()?.path("first.tar");
        let asked = self.flash(&["baseline", &path], Part::Restoring)?;
        if asked.code != Some(0) && says(&asked, NO_BACKUP) {
            return Ok(false);
        }
        let (path, sum) = self.first_backup()?;
        self.begin_write(None)?;
        self.must(
            &["rollback", "userdata", &path, &sum.sha256],
            &["VERIFIED userdata/opendot restored, techo5-linux unchanged".to_owned()],
            Part::Restoring,
        )?;
        self.end_write()?;
        Ok(true)
    }

    fn remove_access(&mut self) -> Outcome<()> {
        if !self.attach()? || !self.volumes_done() {
            return Ok(());
        }
        if self.od()?.hello()?.rolling.is_some() {
            return Err(odd());
        }
        if self.unwatched && !self.still_restored()? {
            return Ok(());
        }
        let folder = self.upload_access()?;
        self.begin_write(None)?;
        let outcome = self.flash(&["access", "undo", &folder], Part::Restoring)?;
        if says(&outcome, STILL_HELD) {
            self.end_write()?;
            if self.journal.restore.as_ref().is_none_or(|back| back.redone) {
                return Err(Stop::new(
                    "E_DEVICE",
                    "The Echo keeps a folder of OpenDot that the way back cannot remove.",
                ));
            }
            self.begin_write(None)?;
            self.provision_run()?;
            if let Some(back) = &mut self.journal.restore {
                back.redone = true;
                back.volumes_done = false;
                back.verified = false;
            }
            return self.end_write();
        }
        passed(outcome, &[UNDONE.to_owned()])?;
        self.verify_expected()?;
        if let Some(back) = &mut self.journal.restore {
            back.verified = true;
        }
        self.journal.nand_start = false;
        self.commit(Phase::Cleanup)
    }

    fn still_restored(&mut self) -> Outcome<bool> {
        match self.verify_expected() {
            Ok(()) => {
                self.unwatched = false;
                Ok(true)
            }
            Err(stop) if stop.code == "E_FLASHSTATE" => {
                if let Some(back) = &mut self.journal.restore {
                    back.volumes_done = false;
                }
                self.persist()?;
                self.may_have_started()?;
                Ok(false)
            }
            Err(stop) => Err(stop),
        }
    }

    pub(super) fn volumes_done(&self) -> bool {
        self.journal
            .restore
            .as_ref()
            .is_some_and(|back| back.volumes_done)
    }

    pub(super) fn cleanup(&mut self) -> Outcome<()> {
        if !self.flasher()? || !self.volumes_done() {
            return Ok(());
        }
        self.detach()?;
        self.drop_link();
        self.advance(Phase::Restored)
    }

    pub(super) fn restore(&mut self) -> Outcome<()> {
        if !self.flasher()? {
            return Ok(());
        }
        let (hello, _) = self.settle()?;
        if self.volumes_done() {
            if hello.rolling.is_some() {
                self.planned = true;
                self.plug_cycle(PlugWhy::Restore)?;
            }
            return self.remove_access();
        }
        if !self.attach()? {
            return Ok(());
        }
        let mut begun = false;
        loop {
            let Some(step) = self.od()?.hello()?.rolling else {
                if begun {
                    break;
                }
                self.begin_factory()?;
                begun = true;
                continue;
            };
            begun = true;
            let name = step.strip_suffix(" factory").ok_or_else(odd)?.to_owned();
            if name == "userdata" {
                if !self.restore_userdata()? {
                    return self.done_with_volumes();
                }
            } else {
                self.restore_volume(&name)?;
            }
        }
        self.done_with_volumes()?;
        self.remove_access()
    }
}
