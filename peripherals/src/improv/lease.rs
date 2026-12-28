use std::{
    ffi::{c_int, c_long},
    fs::{self, DirBuilder, File},
    io,
    net::Ipv4Addr,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

const PIDFD_OPEN: c_long = 434;
const PIDFD_SEND_SIGNAL: c_long = 424;
const SIGUSR1: c_int = 10;
const SIGUSR2: c_int = 12;
const PATIENCE_TICKS: u64 = 100;

unsafe extern "C" {
    fn syscall(n: c_long, ...) -> c_long;
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn ticks(uptime: &str) -> io::Result<u64> {
    let (seconds, hundredths) = uptime
        .split_once(' ')
        .and_then(|(t, _)| t.split_once('.'))
        .ok_or_else(invalid)?;
    if hundredths.len() != 2 || !hundredths.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    seconds
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(100))
        .and_then(|n| n.checked_add(hundredths.parse().ok()?))
        .ok_or_else(invalid)
}

fn field<'a>(status: &'a str, key: &str) -> io::Result<Option<&'a str>> {
    let mut matches = status.lines().filter_map(|line| line.strip_prefix(key));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(invalid());
    }
    Ok(first)
}

fn associated(status: &str, id: u32) -> io::Result<bool> {
    Ok(field(status, "wpa_state=")? == Some("COMPLETED")
        && field(status, "id=")? == Some(id.to_string().as_str()))
}

fn routed(routes: &str) -> bool {
    routes.lines().any(|line| {
        let parts: Vec<_> = line.split_ascii_whitespace().collect();
        matches!(parts.as_slice(),["wlan0","00000000",gateway,flags,_,_,_,"00000000",..]
            if gateway.len()==8 && u32::from_str_radix(gateway,16).is_ok_and(|v|v!=0)
            && u32::from_str_radix(flags,16).is_ok_and(|v|v & 0x203==3))
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Dhcp {
    Unasked { addressed: bool },
    Renewing(u64),
    Released,
    Settled,
}

#[derive(Clone, Copy)]
struct Watch {
    network: u32,
    after: u64,
    dhcp: Dhcp,
}

fn due(dhcp: Dhcp, now: u64) -> Option<(c_int, Dhcp)> {
    match dhcp {
        Dhcp::Unasked { addressed: true } => Some((SIGUSR1, Dhcp::Renewing(now))),
        Dhcp::Unasked { addressed: false } => Some((SIGUSR2, Dhcp::Released)),
        Dhcp::Renewing(at) if now >= at + PATIENCE_TICKS => Some((SIGUSR2, Dhcp::Released)),
        Dhcp::Released => Some((SIGUSR1, Dhcp::Settled)),
        _ => None,
    }
}

pub struct Lease {
    _lock: File,
    run: PathBuf,
    pid: u32,
    daemon: OwnedFd,
    watch: Option<Watch>,
}

pub(super) fn reserve(run: &Path) -> io::Result<File> {
    let lock = File::options()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(run.join("recover.lock"))?;
    lock.try_lock()?;
    for marker in [
        "recover-hold",
        "link-restore",
        "improv-restore",
        "improv-publish",
    ] {
        if run.join(marker).is_symlink() || run.join(marker).try_exists()? {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
    }
    Ok(lock)
}

fn client(run: &Path) -> io::Result<u32> {
    let raw = fs::read_to_string(run.join("udhcpc.pid"))?;
    let pid = raw.trim_end().parse::<u32>().map_err(|_| invalid())?;
    if !(2..=i32::MAX as u32).contains(&pid) {
        return Err(invalid());
    }
    Ok(pid)
}

fn evidence(
    data: &str,
    watch: &Watch,
    pid: u32,
    now: u64,
    status: &str,
    routes: &str,
) -> io::Result<bool> {
    let line = data.strip_suffix('\n').ok_or_else(invalid)?;
    let fields: Vec<_> = line.split(' ').collect();
    let [owner, started, ip] = fields.as_slice() else {
        return Err(invalid());
    };
    let started = started.parse::<u64>().map_err(|_| invalid())?;
    let address = ip.parse::<Ipv4Addr>().map_err(|_| invalid())?;
    if *owner != pid.to_string()
        || started > now
        || address.is_unspecified()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_multicast()
        || address.is_broadcast()
    {
        return Err(invalid());
    }
    Ok(started > watch.after
        && associated(status, watch.network)?
        && field(status, "ip_address=")? == Some(*ip)
        && routed(routes))
}

impl Lease {
    pub fn acquire() -> io::Result<Self> {
        let run = PathBuf::from("/run/wifi");
        let lock = reserve(&run)?;
        let pid = client(&run)?;
        let fd = unsafe { syscall(PIDFD_OPEN, pid, 0u32) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let daemon = unsafe { OwnedFd::from_raw_fd(fd as c_int) };
        if fs::read_to_string(format!("/proc/{pid}/comm"))? != "udhcpc\n" || client(&run)? != pid {
            return Err(invalid());
        }
        let dir = run.join("improv-wait");
        if dir.is_symlink() {
            return Err(invalid());
        }
        if dir.try_exists()? {
            match fs::remove_file(dir.join("lease")) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
            fs::remove_dir(&dir)?;
        }
        DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self {
            _lock: lock,
            run,
            pid,
            daemon,
            watch: None,
        })
    }

    fn signal(&self, signal: c_int) -> io::Result<()> {
        if client(&self.run)? != self.pid {
            return Err(invalid());
        }
        let result = unsafe {
            syscall(
                PIDFD_SEND_SIGNAL,
                self.daemon.as_raw_fd(),
                signal,
                std::ptr::null::<u8>(),
                0u32,
            )
        };
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn ask(&mut self, now: u64) -> io::Result<()> {
        let mut watch = self.watch.ok_or_else(invalid)?;
        let Some((signal, next)) = due(watch.dhcp, now) else {
            return Ok(());
        };
        self.signal(signal)?;
        watch.dhcp = next;
        if next == Dhcp::Released {
            watch.after = now;
        }
        self.watch = Some(watch);
        Ok(())
    }

    pub fn renew(&mut self, network: u32, status: &str) -> io::Result<()> {
        self.watch = None;
        if !associated(status, network)? {
            return Err(io::ErrorKind::NotConnected.into());
        }
        match fs::remove_file(self.run.join("improv-wait/lease")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        let after = ticks(&fs::read_to_string("/proc/uptime")?)?;
        let addressed = field(status, "ip_address=")?.is_some();
        self.watch = Some(Watch {
            network,
            after,
            dhcp: Dhcp::Unasked { addressed },
        });
        Ok(())
    }

    pub fn ready(&mut self, status: &str) -> io::Result<bool> {
        let watch = *self.watch.as_ref().ok_or_else(invalid)?;
        if !associated(status, watch.network)? {
            self.watch = None;
            return Err(io::ErrorKind::NotConnected.into());
        }
        if matches!(watch.dhcp, Dhcp::Unasked { .. } | Dhcp::Released) {
            let now = ticks(&fs::read_to_string("/proc/uptime")?)?;
            if now < watch.after {
                return Err(invalid());
            }
            if now > watch.after {
                self.ask(now)?;
            }
            return Ok(false);
        }
        self.signal(0)?;
        let data = match fs::read_to_string(self.run.join("improv-wait/lease")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.ask(ticks(&fs::read_to_string("/proc/uptime")?)?)?;
                return Ok(false);
            }
            other => other?,
        };
        let routes = fs::read_to_string("/proc/net/route")?;
        let now = ticks(&fs::read_to_string("/proc/uptime")?)?;
        let leased = evidence(&data, &watch, self.pid, now, status, &routes)?;
        if leased {
            self.watch.as_mut().ok_or_else(invalid)?.dhcp = Dhcp::Settled;
        }
        Ok(leased)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let dir = self.run.join("improv-wait");
        let _ = fs::remove_file(dir.join("lease"));
        let _ = fs::remove_dir(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ROUTE: &str = "wlan0 00000000 010200C0 0003 0 0 0 00000000 0 0 0\n";
    fn status() -> String {
        format!(
            "id=7\nwpa_state=COMPLETED\nip_address={}\n",
            Ipv4Addr::new(192, 0, 2, 7)
        )
    }
    fn receipt(start: u64) -> String {
        format!("131 {start} {}\n", Ipv4Addr::new(192, 0, 2, 7))
    }
    fn valid(data: &str, status: &str, routes: &str) -> bool {
        evidence(
            data,
            &Watch {
                network: 7,
                after: 400,
                dhcp: Dhcp::Settled,
            },
            131,
            500,
            status,
            routes,
        )
        .unwrap_or(false)
    }

    #[test]
    fn current_lease_requires_a_new_hook_and_matching_route() {
        for n in [399, 400, 401, 500, 501] {
            assert_eq!(
                valid(&receipt(n), &status(), ROUTE),
                (401..=500).contains(&n)
            );
        }
        let data = receipt(410);
        for bad in [
            "",
            "131 410\n",
            &data.replace("131", "132"),
            data.trim_end(),
            &data.repeat(2),
            &data.replace("410", "now"),
        ] {
            assert!(!valid(bad, &status(), ROUTE));
        }
        for bad in [
            "",
            &ROUTE.replace("wlan0", "eth0"),
            &ROUTE.replace("0003", "0002"),
            &ROUTE.replace("0003", "0203"),
            &ROUTE.replace("010200C0", "00000000"),
        ] {
            assert!(!valid(&data, &status(), bad));
        }
    }

    #[test]
    fn an_address_that_no_network_gives_proves_nothing() {
        let usual = Ipv4Addr::new(192, 0, 2, 7).to_string();
        assert!(valid(&receipt(450), &status(), ROUTE));
        for own in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::BROADCAST,
            Ipv4Addr::new(169, 254, 0, 1),
            Ipv4Addr::new(224, 0, 0, 1),
        ] {
            let [receipt, status] =
                [receipt(450), status()].map(|text| text.replace(&usual, &own.to_string()));
            assert!(!valid(&receipt, &status, ROUTE), "{own}");
        }
    }

    #[test]
    fn rejects_other_networks_ambiguous_status_and_stale_ip() {
        for bad in [
            status().replace("id=7", "id=17"),
            status().replace("COMPLETED", "ASSOCIATING"),
            status().replace("ip_address=", "old_ip_address="),
            status().replace("ip_address=", "ip_address=4"),
            status() + "id=7\n",
            status() + "wpa_state=COMPLETED\n",
            status() + "ip_address=\n",
        ] {
            assert!(!valid(&receipt(450), &bad, ROUTE));
        }
    }

    fn asked(mut dhcp: Dhcp, ticks: &[u64]) -> Vec<Option<c_int>> {
        ticks
            .iter()
            .map(|&now| {
                let (signal, next) = due(dhcp, now)?;
                dhcp = next;
                Some(signal)
            })
            .collect()
    }

    #[test]
    fn without_an_address_the_search_starts_over_at_once() {
        assert_eq!(
            asked(Dhcp::Unasked { addressed: false }, &[400, 410, 420, 4000]),
            [Some(SIGUSR2), Some(SIGUSR1), None, None]
        );
    }

    #[test]
    fn an_unanswered_renewal_starts_the_search_over_once() {
        assert_eq!(
            asked(
                Dhcp::Unasked { addressed: true },
                &[400, 499, 500, 510, 520, 4000]
            ),
            [
                Some(SIGUSR1),
                None,
                Some(SIGUSR2),
                Some(SIGUSR1),
                None,
                None
            ]
        );
        assert_eq!(asked(Dhcp::Settled, &[4000]), [None]);
    }

    #[test]
    fn a_receipt_from_before_the_association_is_dropped() {
        let dir = std::env::temp_dir().join(format!("opendot-renew-test-{}", std::process::id()));
        fs::create_dir_all(dir.join("improv-wait")).unwrap();
        let receipt_path = dir.join("improv-wait/lease");
        fs::write(&receipt_path, receipt(1)).unwrap();
        let mut lease = Lease {
            _lock: File::create(dir.join("lock")).unwrap(),
            run: dir.clone(),
            pid: 131,
            daemon: File::open("/dev/null").unwrap().into(),
            watch: None,
        };
        lease.renew(7, &status()).unwrap();
        assert!(!receipt_path.exists());
        drop(lease);
        fs::remove_file(dir.join("lock")).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn parses_kernel_uptime_without_rounding() {
        assert_eq!(ticks("4.01 200.56\n").unwrap(), 401);
        assert_eq!(ticks("123456789.99 1.00\n").unwrap(), 12345678999);
        for bad in [
            "",
            "4.1 0",
            "4.123 0",
            "4.xx 0",
            "18446744073709551615.01 0",
        ] {
            assert!(ticks(bad).is_err());
        }
    }
    #[test]
    fn refuses_held_or_unfinished_recovery() {
        let dir = std::env::temp_dir().join(format!("opendot-lease-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let lock = reserve(&dir).unwrap();
        assert!(reserve(&dir).is_err());
        drop(lock);
        for name in [
            "recover-hold",
            "link-restore",
            "improv-restore",
            "improv-publish",
        ] {
            let path = dir.join(name);
            fs::write(&path, []).unwrap();
            assert!(reserve(&dir).is_err());
            fs::remove_file(path).unwrap();
        }
        drop(reserve(&dir).unwrap());
        fs::remove_file(dir.join("recover.lock")).unwrap();
        std::os::unix::fs::symlink("target", dir.join("recover.lock")).unwrap();
        assert!(reserve(&dir).is_err());
        assert!(!dir.join("target").exists());
        fs::remove_file(dir.join("recover.lock")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
