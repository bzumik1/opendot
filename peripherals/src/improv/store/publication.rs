use super::*;
use std::io::Write;

const BOOT: &str = "/etc/wpa_supplicant";
const RUN: &str = "/run/wifi";
const DATA: &str = "/data/opendot";
const RESTORE: &str = "improv-restore";
const PUBLISH: &str = "improv-publish";

fn country(path: &Path) -> io::Result<Option<[u8; 2]>> {
    let source = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(source) => source,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !source.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    source.take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err(invalid());
    }
    let mut result = None;
    for line in bytes.split(|&b| b == b'\n') {
        let line = line.split(|&b| b == b'#').next().unwrap().trim_ascii();
        if let Some(value) = line.strip_prefix(b"country=") {
            let code: [u8; 2] = value.trim_ascii().try_into().map_err(|_| invalid())?;
            if !code.iter().all(u8::is_ascii_uppercase) || result.replace(code).is_some() {
                return Err(invalid());
            }
        }
    }
    Ok(result)
}

fn publish(profile: &[u8], destination: &Path, region: Option<[u8; 2]>) -> io::Result<()> {
    let dir = destination.symlink_metadata()?;
    if !dir.is_dir() || dir.uid() != unsafe { libc::geteuid() } || dir.mode() & 0o022 != 0 {
        return Err(invalid());
    }
    let active = destination.join("wpa_supplicant.conf");
    let stage = destination.join(".opendot-wifi.new");
    match fs::symlink_metadata(&stage) {
        Ok(meta) => {
            file_ok(&meta)?;
            fs::remove_file(&stage)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let mut output = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&stage)?;
    let result = (|| {
        file_ok(&output.metadata()?)?;
        if let Some(code) = region {
            output.write_all(b"country=")?;
            output.write_all(&code)?;
            output.write_all(b"\n")?;
        }
        output.write_all(profile)?;
        output.sync_all()?;
        fs::rename(&stage, active)
    })();
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result
}

fn marker(run: &Path, current: &str, other: &str) -> io::Result<()> {
    let dir = run.symlink_metadata()?;
    if !dir.is_dir() {
        return Err(invalid());
    }
    private(&dir, 0o700)?;
    let meta = run.join(current).symlink_metadata()?;
    file_ok(&meta)?;
    if meta.len() != 0 {
        return Err(invalid());
    }
    match run.join(other).symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(invalid()),
    }
}

#[cfg(feature = "improv-store")]
fn writable_userdata(id: &str, mounts: &str) -> bool {
    if id.parse::<u64>().is_err() {
        return false;
    }
    let mut matching = mounts
        .lines()
        .filter(|line| line.split_ascii_whitespace().next() == Some(id));
    let Some((head, tail)) = matching.next().and_then(|line| line.split_once(" - ")) else {
        return false;
    };
    let fields: Vec<_> = head.split_ascii_whitespace().collect();
    let options = |s: &str| s.split(',').next() == Some("rw");
    matching.next().is_none()
        && matches!(fields.as_slice(), [_,_,_,"/","/data",flags,..] if options(flags))
        && tail
            .strip_prefix("ubifs ubi0:userdata ")
            .is_some_and(options)
}

impl Store {
    pub fn install(&self, destination: &Path) -> io::Result<()> {
        publish(
            &self.load()?,
            destination,
            country(&destination.join(ACTIVE))?,
        )
    }

    fn selected(&self) -> io::Result<Option<Vec<u8>>> {
        match self.load() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.path(ACTIVE)?;
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn reconcile(
        &self,
        boot: &Path,
        run: &Path,
        checkpoint: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        marker(run, PUBLISH, RESTORE)?;
        if let Some(profile) = self.selected()? {
            let region = country(&boot.join(ACTIVE))?;
            publish(&profile, boot, region)?;
            checkpoint()?;
            publish(&profile, run, region)?;
        }
        Ok(())
    }

    pub fn recover_wifi() -> io::Result<()> {
        Self::open(Path::new(DATA))?.reconcile(Path::new(BOOT), Path::new(RUN), || Ok(()))
    }

    #[cfg(feature = "improv-store")]
    pub fn check_writable() -> io::Result<()> {
        Self::for_trial().map(drop)
    }

    #[cfg(feature = "improv-store")]
    pub fn prepare_empty() -> io::Result<()> {
        let store = Self::for_trial()?;
        store.empty_runtime(Path::new(BOOT), Path::new(RUN))
    }

    #[cfg(feature = "improv-store")]
    fn empty_runtime(&self, boot: &Path, run: &Path) -> io::Result<()> {
        let meta = boot.symlink_metadata()?;
        if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(invalid());
        }
        let meta = run.symlink_metadata()?;
        if !meta.is_dir() {
            return Err(invalid());
        }
        private(&meta, 0o700)?;
        let _lock = crate::improv::lease::reserve(run)?;
        for path in [
            boot.join(ACTIVE),
            self.path(ACTIVE)?,
            self.path(OLD)?,
            self.path(STAGE)?,
            run.join("improv-renew"),
            run.join("wpa_supplicant.pid"),
            run.join("udhcpc.pid"),
        ] {
            match path.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                _ => return Err(io::ErrorKind::AlreadyExists.into()),
            }
        }
        let mut file = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(run.join(ACTIVE))?;
        file_ok(&file.metadata()?)?;
        file.write_all(b"ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\n")?;
        file.sync_all()
    }

    #[cfg(feature = "improv-store")]
    pub(crate) fn for_trial() -> io::Result<Self> {
        let store = Self::open(Path::new(DATA))?;
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", store.dir.as_raw_fd()))?;
        let id = info
            .lines()
            .find_map(|s| s.strip_prefix("mnt_id:"))
            .ok_or_else(invalid)?
            .trim();
        if !writable_userdata(id, &fs::read_to_string("/proc/self/mountinfo")?) {
            return Err(io::ErrorKind::ReadOnlyFilesystem.into());
        }
        store.selected()?;
        Ok(store)
    }

    #[cfg(feature = "improv-store")]
    fn commit_wifi(
        &self,
        s: Settings<'_>,
        boot: &Path,
        run: &Path,
        mut checkpoint: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        marker(run, RESTORE, PUBLISH)?;
        country(&boot.join(ACTIVE))?;
        fs::rename(run.join(RESTORE), run.join(PUBLISH))?;
        checkpoint()?;
        let expected = self.update(s, |_, _| Ok(()))?;
        checkpoint()?;
        if self.read(ACTIVE)?.as_ref() != Some(&expected) {
            return Err(invalid());
        }
        self.reconcile(boot, run, &mut checkpoint)?;
        checkpoint()?;
        if self.read(ACTIVE)?.as_ref() != Some(&expected) {
            return Err(invalid());
        }
        fs::rename(run.join(PUBLISH), run.join(RESTORE))
    }

    #[cfg(feature = "improv-store")]
    pub(crate) fn save_wifi(&self, s: Settings<'_>) -> io::Result<()> {
        self.commit_wifi(s, Path::new(BOOT), Path::new(RUN), || Ok(()))
    }
}

#[cfg(all(test, feature = "improv-store"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn first() -> Settings<'static> {
        Settings {
            ssid: b"before",
            passphrase: b"abcdefgh",
        }
    }
    fn second() -> Settings<'static> {
        Settings {
            ssid: b"after",
            passphrase: b"ijklmnop",
        }
    }

    fn arm(run: &Path) {
        File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(run.join(RESTORE))
            .unwrap();
    }

    fn fixture(check: impl FnOnce(&Store, &Path, &Path)) {
        let _no_fork = crate::improv::FORK.read().unwrap();
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let temp = std::env::temp_dir().join(format!(
            "opendot-publication-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let boot = temp.join("boot");
        let run = temp.join("run");
        let data = temp.join("data");
        for dir in [&temp, &boot, &run, &data] {
            fs::create_dir(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let store = Store::open(&data).unwrap();
        for dir in [&boot, &run] {
            fs::write(dir.join(ACTIVE), b"country=CZ\nlegacy\n").unwrap();
        }
        arm(&run);
        check(&store, &boot, &run);
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn empty_runtime_refuses_existing_profiles_links_and_incomplete_recovery() {
        fixture(|store, boot, run| {
            fs::remove_file(run.join(RESTORE)).unwrap();
            fs::remove_file(run.join(ACTIVE)).unwrap();
            assert!(store.empty_runtime(boot, run).is_err());
            fs::remove_file(boot.join(ACTIVE)).unwrap();
            for path in [
                boot.join(ACTIVE),
                store.path(ACTIVE).unwrap(),
                store.path(OLD).unwrap(),
                store.path(STAGE).unwrap(),
                run.join(ACTIVE),
                run.join("udhcpc.pid"),
                run.join("wpa_supplicant.pid"),
                run.join("recover-hold"),
                run.join(RESTORE),
                run.join(PUBLISH),
                run.join("improv-renew"),
            ] {
                std::os::unix::fs::symlink("missing", &path).unwrap();
                assert!(store.empty_runtime(boot, run).is_err());
                assert!(path.is_symlink());
                fs::remove_file(&path).unwrap();
                fs::write(&path, b"existing").unwrap();
                assert!(store.empty_runtime(boot, run).is_err());
                assert!(fs::read(&path).unwrap() == b"existing");
                fs::remove_file(path).unwrap();
                assert!(!run.join(ACTIVE).exists());
            }
            let lock = crate::improv::lease::reserve(run).unwrap();
            assert!(store.empty_runtime(boot, run).is_err());
            drop(lock);
            store.empty_runtime(boot, run).unwrap();
            assert!(store.empty_runtime(boot, run).is_err());
            assert!(
                fs::read(run.join(ACTIVE)).unwrap()
                    == b"ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\n"
            );
            assert!(store.selected().unwrap().is_none());
        });
    }

    #[test]
    fn replay_uses_only_the_published_generation() {
        for initial in [false, true] {
            for stop in 1..=4 {
                fixture(|store, boot, run| {
                    if initial {
                        store.save(first()).unwrap()
                    }
                    let mut n = 0;
                    let result = store.commit_wifi(second(), boot, run, || {
                        n += 1;
                        if n == stop {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        Ok(())
                    });
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
                    assert!(run.join(PUBLISH).is_file() && !run.join(RESTORE).exists());
                    let expected = match (initial, stop) {
                        (false, 1) => b"country=CZ\nlegacy\n".to_vec(),
                        (_, 1) => [b"country=CZ\n".as_slice(), &config(first()).unwrap()].concat(),
                        _ => [b"country=CZ\n".as_slice(), &config(second()).unwrap()].concat(),
                    };
                    for _ in 0..2 {
                        store.reconcile(boot, run, || Ok(())).unwrap();
                        for dir in [boot, run] {
                            assert!(fs::read(dir.join(ACTIVE)).unwrap() == expected);
                        }
                    }
                });
            }
        }
    }

    #[test]
    fn fallback_cannot_confirm_a_damaged_commit() {
        for stop in [2, 3, 4] {
            fixture(|store, boot, run| {
                store.save(first()).unwrap();
                let mut n = 0;
                let result = store.commit_wifi(second(), boot, run, || {
                    n += 1;
                    if n == stop {
                        fs::write(store.path(ACTIVE)?, b"partial")?
                    }
                    Ok(())
                });
                assert!(result.is_err());
                store.reconcile(boot, run, || Ok(())).unwrap();
                for dir in [boot, run] {
                    assert!(
                        fs::read(dir.join(ACTIVE))
                            .unwrap()
                            .ends_with(&config(first()).unwrap())
                    );
                }
            });
        }
    }

    #[test]
    fn failed_ram_copy_remains_recoverable() {
        fixture(|store, boot, run| {
            let stale = run.join(".opendot-wifi.new");
            std::os::unix::fs::symlink(run.join(ACTIVE), &stale).unwrap();
            assert!(store.commit_wifi(second(), boot, run, || Ok(())).is_err());
            assert!(run.join(PUBLISH).exists());
            assert!(fs::read(run.join(ACTIVE)).unwrap() == b"country=CZ\nlegacy\n");
            fs::remove_file(&stale).unwrap();
            File::options()
                .create_new(true)
                .mode(0o600)
                .write(true)
                .open(&stale)
                .unwrap()
                .write_all(b"partial")
                .unwrap();
            store.reconcile(boot, run, || Ok(())).unwrap();
            assert!(!stale.exists());
            assert!(fs::read(boot.join(ACTIVE)).unwrap() == fs::read(run.join(ACTIVE)).unwrap());
        });
    }

    #[test]
    fn invalid_markers_do_not_publish() {
        fixture(|store, boot, run| {
            fs::write(run.join(RESTORE), b"x").unwrap();
            assert!(store.commit_wifi(first(), boot, run, || Ok(())).is_err());
            assert_eq!(store.load().unwrap_err().kind(), io::ErrorKind::NotFound);
            fs::write(run.join(RESTORE), []).unwrap();
            fs::hard_link(run.join(RESTORE), run.join(PUBLISH)).unwrap();
            assert!(store.reconcile(boot, run, || Ok(())).is_err());
            assert!(store.commit_wifi(first(), boot, run, || Ok(())).is_err());
        });
    }

    #[test]
    #[ignore = "isolated supplicant and RAM filesystems only"]
    fn interruption() {
        assert!(fs::read("/lab-marker").unwrap() == b"improv\n");
        assert!(Store::for_trial().is_err());
        let store = Store::open(Path::new(DATA)).unwrap();
        let boot = Path::new(BOOT);
        let run = Path::new(RUN);
        let stop = std::env::var("POINT").unwrap().parse::<usize>().unwrap();
        if std::env::var("EMPTY_PUBLICATION").as_deref() == Ok("1") {
            assert!(store.selected().unwrap().is_none());
            store.empty_runtime(boot, run).unwrap();
        } else {
            store.save(first()).unwrap();
            store.install(boot).unwrap();
            store.install(run).unwrap();
        }
        arm(run);
        if stop == 0 {
            store.save_wifi(second()).unwrap();
            assert!(run.join(RESTORE).exists() && !run.join(PUBLISH).exists());
            return;
        }
        let mut n = 0;
        store
            .commit_wifi(second(), boot, run, || {
                n += 1;
                if n == stop {
                    std::process::exit(76)
                }
                Ok(())
            })
            .unwrap();
        panic!("missing interruption");
    }
    #[test]
    fn only_a_writable_userdata_mount_allows_trials() {
        let line = "39 23 0:27 / /data rw,nosuid,nodev - ubifs ubi0:userdata rw,noatime";
        assert!(writable_userdata("39", line));
        for other in [
            line.replace("39 ", "40 "),
            line.replace("/data ", "/data/opendot "),
            line.replace(" / /", " /sub /"),
            line.replace("rw,nosuid", "ro,nosuid"),
            line.replace("rw,noatime", "ro,noatime"),
            line.replace("ubifs", "tmpfs"),
            line.replace("userdata", "userdata2"),
            format!("{line}\n{line}"),
        ] {
            assert!(!writable_userdata("39", &other));
        }
    }

    #[test]
    #[ignore = "isolated ARM64 mtdram guest only"]
    fn ubifs_save() {
        assert_eq!(
            fs::read_to_string("/sys/class/mtd/mtd0/name").unwrap(),
            "mtdram test device\n"
        );
        assert!(Path::new("/improv-lab").is_file());
        assert!(
            fs::read_to_string("/proc/cmdline")
                .unwrap()
                .split_whitespace()
                .any(|a| a == "opendot.improv=1")
        );
        if std::env::var_os("CHECK_RO").is_some() {
            let store = Store::open(Path::new(DATA)).unwrap();
            assert!(
                store.load().unwrap()
                    == config(Settings {
                        ssid: "lab\"\\é".as_bytes(),
                        passphrase: b"special\"#phrase"
                    })
                    .unwrap()
            );
            drop(store);
            assert!(
                matches!(Store::for_trial(),Err(e) if e.kind()==io::ErrorKind::ReadOnlyFilesystem)
            );
            return;
        }
        let store = Store::for_trial().unwrap();
        let run = Path::new(RUN);
        arm(run);
        store.save_wifi(first()).unwrap();
        fs::remove_file(run.join(RESTORE)).unwrap();
        arm(run);
        store
            .save_wifi(Settings {
                ssid: "lab\"\\é".as_bytes(),
                passphrase: b"special\"#phrase",
            })
            .unwrap();
        assert!(store.read(OLD).unwrap().unwrap() == config(first()).unwrap());
        assert!(
            fs::read(Path::new(BOOT).join(ACTIVE)).unwrap() == fs::read(run.join(ACTIVE)).unwrap()
        );
        fs::remove_file(run.join(RESTORE)).unwrap();
    }
}
