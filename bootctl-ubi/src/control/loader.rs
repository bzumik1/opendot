use bootctl::Slot;
use bootctl::confirm::{Nonce, SIGNATURE_BYTES};
use bootctl::identity::{BootId, hex};
use bootctl::uboot_bundle::Manifest;
use bootctl::uboot_ota::{self, Flash, Guard, Refusal, Status, TRIAL_LIMIT, Witness};

use super::daemon::{Daemon, Disk, World};
use super::wire::Reply;

pub(super) struct Loader {
    witness: Witness,
    settled: bool,
    trial: bool,
    restart: bool,
}

fn refused(refusal: &Refusal) -> Reply {
    Reply::refused(&refusal.to_string())
}

fn absent() -> Reply {
    Reply::refused("uboot-updates-unsupported")
}

fn guard(flash: &mut impl Flash) -> Option<Guard> {
    let text = flash.guard().ok()?;
    text.strip_suffix('\n').and_then(Guard::parse)
}

impl Loader {
    pub(super) fn new(witness: Witness) -> Loader {
        Loader {
            witness,
            settled: false,
            trial: false,
            restart: false,
        }
    }

    pub(super) fn pending(&self, overdue: bool) -> bool {
        !self.settled || self.restart || (self.trial && overdue)
    }

    pub(super) fn on_trial(&self) -> bool {
        self.trial
    }

    fn settle(&mut self, flash: &mut impl Flash) {
        let done = uboot_ota::settle(flash);
        if let Some(problem) = &done.problem {
            eprintln!("opendot-ota-control: U-Boot: {problem}");
        }
        self.trial = matches!(done.guard, Some(Guard::Trial(_)));
        self.restart = done.restart;
        self.settled = !matches!(
            done.guard,
            None | Some(Guard::Armed(_) | Guard::Failed(_) | Guard::Unproven(_))
        );
    }

    fn disarm(&mut self, flash: &mut impl Flash) {
        if matches!(guard(flash), Some(Guard::Armed(_))) {
            self.settled = uboot_ota::repair(flash).is_ok();
        }
    }

    fn observe(&mut self, flash: &mut impl Flash) {
        if let Some(seen) = guard(flash) {
            self.trial = matches!(seen, Guard::Trial(_));
            self.restart = matches!(seen, Guard::Repaired { .. });
        }
    }

    fn give_up(&mut self, flash: &mut impl Flash) {
        if let Err(problem) = uboot_ota::repair(flash) {
            eprintln!("opendot-ota-control: U-Boot trial: {problem}");
        }
        self.observe(flash);
    }
}

impl<W: World> Daemon<W> {
    pub(super) fn trial_overdue(&mut self) -> bool {
        self.loader.on_trial() && self.world.uptime() >= TRIAL_LIMIT
    }

    pub(super) fn settle_loader(&mut self, store: &mut W::Disk, overdue: bool) {
        if !self.loader.pending(overdue) {
            return;
        }
        let mut flash = match store.loaders(&self.running) {
            Ok(Some(flash)) => flash,
            Ok(None) => {
                self.loader.settled = true;
                return;
            }
            Err(_) => return,
        };
        if !self.loader.settled {
            self.loader.settle(&mut flash);
        }
        if self.loader.trial && overdue {
            self.loader.give_up(&mut flash);
        }
    }

    pub(super) fn loader_restart(&self) -> bool {
        self.loader.restart
    }

    pub(super) fn loader_undecided(&self, store: &mut W::Disk) -> bool {
        match store.loaders(&self.running) {
            Ok(None) => false,
            Ok(Some(mut flash)) => guard(&mut flash).is_none_or(|guard| guard.undecided()),
            Err(_) => true,
        }
    }

    pub(super) fn loader_statement(&mut self, nonce: Nonce) -> Reply {
        let mut store = match self.settled_store() {
            Ok(store) => store,
            Err(reply) => return reply,
        };
        let now = self.world.now();
        let boot = *self.running.boot_id();
        let Ok(Some(mut flash)) = store.loaders(&self.running) else {
            return absent();
        };
        let status = match Status::read(&mut flash) {
            Ok(status) => status,
            Err(e) => return refused(&e),
        };
        match self.loader.witness.statement(boot, nonce, status, now) {
            Ok(statement) => Reply::Ok(hex(&statement)),
            Err(e) => Reply::refused(&e.to_string()),
        }
    }

    pub(super) fn loader_trial(&mut self, from: &BootId, slot: Slot, manifest: &[u8]) -> Reply {
        if let Err(reply) = self.same_boot(from) {
            return reply;
        }
        let manifest = match Manifest::open(&self.approver, manifest) {
            Ok(manifest) => manifest,
            Err(e) => return Reply::refused(&e.to_string()),
        };
        let mut store = match self.settled_store() {
            Ok(store) => store,
            Err(reply) => return reply,
        };
        let armed = match store.loaders(&self.running) {
            Ok(Some(mut flash)) => {
                let armed = uboot_ota::arm(&mut flash, &manifest, slot);
                if armed.is_err() {
                    self.loader.disarm(&mut flash);
                }
                armed
            }
            _ => return absent(),
        };
        if let Err(e) = armed {
            return refused(&e);
        }
        if self.world.restart("normal").is_err() {
            if let Ok(Some(mut flash)) = store.loaders(&self.running) {
                self.loader.disarm(&mut flash);
            }
            return Reply::refused("restart-not-started");
        }
        self.hold(store, "normal");
        Reply::ok()
    }

    pub(super) fn loader_confirm(&mut self, signature: &[u8; SIGNATURE_BYTES]) -> Reply {
        let mut store = match self.settled_store() {
            Ok(store) => store,
            Err(reply) => return reply,
        };
        if let Err(e) = self.world.link().check_local(&self.running) {
            return Reply::refused(&format!("{e:?}"));
        }
        let now = self.world.now();
        let Ok(Some(mut flash)) = store.loaders(&self.running) else {
            return absent();
        };
        let status = match Status::read(&mut flash) {
            Ok(status) => status,
            Err(e) => return refused(&e),
        };
        let seen = match self.loader.witness.accept(signature, &status, now) {
            Ok(seen) => seen,
            Err(e) => return Reply::refused(&e.to_string()),
        };
        match uboot_ota::commit(&mut flash, &seen) {
            Ok(done) => {
                self.loader.trial = false;
                if let Err(problem) = done.cleaned {
                    eprintln!("opendot-ota-control: U-Boot reserves: {problem}");
                }
                Reply::ok()
            }
            Err(e) => {
                self.loader.observe(&mut flash);
                match guard(&mut flash) {
                    Some(Guard::Trial(_)) => refused(&e),
                    _ => Reply::uncertain(&e.to_string()),
                }
            }
        }
    }
}
