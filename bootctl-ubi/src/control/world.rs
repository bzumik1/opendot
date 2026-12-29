use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use bootctl::approved::Package;
use bootctl::confirm::DeviceKey;
use bootctl::identity::BootId;
use bootctl::supervisor::parse_uptime;
use bootctl::txn::{CommitLink, HealthCheck, LocalHealth};
use bootctl::uboot_ota::Flash;
use bootctl::{DeviceLink, Order, RunningSystem, Seen, Slot, TrialRequest};

use super::daemon::{Disk, World};
use crate::maintenance::Approvals;
use crate::uboot::{self, Loaders};
use crate::{UbiError, UbiStore, reach, sys};

pub const RESTART: &str = "/usr/sbin/opendot-ota-restart";

impl Disk for UbiStore {
    fn verify(&self, slot: Slot, package: &Package, approvals: Approvals<'_>) -> io::Result<()> {
        self.verify_slot(slot, package, approvals)
    }

    fn authorize(
        &mut self,
        device: &DeviceKey,
        running: &RunningSystem,
        order: &Order,
        approvals: Approvals<'_>,
        rollback: bool,
    ) -> io::Result<TrialRequest> {
        if rollback {
            self.authorize_rollback(device, running, order, approvals)
        } else {
            self.authorize_trial(device, running, order, approvals)
        }
    }

    fn loaders<'a>(
        &'a mut self,
        running: &'a RunningSystem,
    ) -> io::Result<Option<impl Flash + 'a>> {
        Ok(uboot::supported()?.then(|| Loaders::new(self, running)))
    }
}

#[derive(Default)]
pub struct Device {
    link: DeviceLink,
    helper: Option<Child>,
}

impl World for Device {
    type Disk = UbiStore;

    fn open(&mut self, seen: &Seen) -> Result<UbiStore, UbiError> {
        UbiStore::open_noting(seen)
    }

    fn health(&mut self, running: &RunningSystem) -> Result<LocalHealth, HealthCheck> {
        self.link.health(running)
    }

    fn link(&mut self) -> &mut dyn CommitLink {
        &mut self.link
    }

    fn now(&mut self) -> Instant {
        Instant::now()
    }

    fn uptime(&mut self) -> Duration {
        std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|text| parse_uptime(&text))
            .unwrap_or(Duration::MAX)
    }

    fn restart(&mut self, argument: &'static str) -> io::Result<()> {
        let mut command = Command::new(Path::new(RESTART));
        command
            .arg(argument)
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        sys::detach(&mut command);
        self.helper = Some(command.spawn()?);
        sys::ignore_hangup_and_terminate();
        Ok(())
    }

    fn reach(&mut self, id: &BootId) -> io::Result<()> {
        reach::reach(*id)
    }
}
