use std::fs;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use bootctl::SupervisorSocket;
use bootctl::identity::{BuildIdentity, RunningSystem, hex};
use bootctl::supervisor::{
    Moment, SupervisorCheck, SupervisorError, SupervisorLink, SupervisorReport,
};
use bootctl::txn::{CommitLink, HealthCheck};

use crate::conditions::{self, Conditions};
use crate::faults::{Loss, loss};

const ROUND: u64 = 500;
const HARDWARE_TIMEOUT: u64 = 3000;
const REPORT_PATIENCE: Duration = Duration::from_secs(1);
const CHOSEN: &str = "sys/firmware/devicetree/base/chosen";
const BOOT_ID: &str = "proc/sys/kernel/random/boot_id";
const STATE: &str = "proc/1/root/run/opendot";
const PAUSE: Duration = Duration::from_millis(2);

pub struct Handover<'a> {
    pub chosen: &'a [(&'a str, Vec<u8>)],
    pub boot_id: &'a str,
}

pub struct Supervision {
    dir: PathBuf,
    child: Child,
    commands: Option<ChildStdin>,
    rounds: BufReader<ChildStdout>,
    socket: String,
    epoch: Instant,
    arranged: Conditions,
    clock: u64,
    next: u64,
    moved: Instant,
    reachable: bool,
}

fn round(at: u64, c: &Conditions) -> String {
    format!(
        "{at} {} {} {} 0 0 -\n",
        c.link,
        u8::from(c.address),
        c.keepalive_errno
    )
}

fn moment(at: u64) -> String {
    format!("{}.{:02}", at / 100, at % 100)
}

fn arrange(dir: &Path, c: &Conditions) -> io::Result<()> {
    let process = |runs: bool, name: &str| format!("{}\n", if runs { name } else { "idle" });
    let mut tcp = "  sl  local_address rem_address   st\n".to_owned();
    if c.sshd {
        tcp.push_str("   0: 00000000:0016 00000000:0000 0A\n");
    }
    let mut route = "Iface\tDestination\tGateway\tFlags\n".to_owned();
    if c.address {
        route.push_str("wlan0\t00000000\t00000001\t0003\n");
    }
    for (name, text) in [
        ("proc/20/comm", process(c.wpa_supplicant, "wpa_supplicant")),
        ("proc/21/comm", process(c.udhcpc, "udhcpc")),
        ("proc/net/tcp", tcp),
        ("proc/net/route", route),
    ] {
        fs::write(dir.join(name), text)?;
    }
    Ok(())
}

impl Supervision {
    pub fn start(
        program: &Path,
        dir: &Path,
        handover: &Handover,
        conditions: &Conditions,
    ) -> io::Result<Supervision> {
        for sub in [
            CHOSEN,
            "proc/sys/kernel/random",
            "proc/net",
            "proc/1/root/run",
            "proc/20",
            "proc/21",
        ] {
            fs::create_dir_all(dir.join(sub))?;
        }
        for (name, value) in handover.chosen {
            fs::write(dir.join(CHOSEN).join(name), value)?;
        }
        for name in ["events", "kmsg", "watchdog"] {
            fs::write(dir.join(name), "")?;
        }
        fs::write(dir.join(BOOT_ID), format!("{}\n", handover.boot_id))?;
        arrange(dir, conditions)?;
        let clock = ROUND;
        let mut unique = [0; 16];
        getrandom::fill(&mut unique).map_err(|_| io::Error::other("no randomness"))?;
        let socket = format!("opendot/sim/{}/{}", std::process::id(), hex(&unique));
        let mut child = Command::new(program)
            .env("OD_BOARD", dir)
            .env("OD_START", round(clock, conditions))
            .env("OD_CLOSED", "")
            .env("OD_SOCKET", &socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let commands = child.stdin.take();
        let rounds = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut started = Supervision {
            dir: dir.to_owned(),
            child,
            commands,
            rounds: BufReader::new(rounds),
            socket,
            epoch: Instant::now(),
            arranged: *conditions,
            clock,
            next: clock,
            moved: Instant::now(),
            reachable: false,
        };
        if !started.child.wait()?.success() {
            return Err(io::Error::other("the supervisor did not start"));
        }
        started.finish_round()?;
        Ok(started)
    }

    fn finish_round(&mut self) -> io::Result<()> {
        let mut line = String::new();
        self.rounds.read_line(&mut line)?;
        self.next = line
            .trim()
            .parse()
            .map_err(|_| io::Error::other("the supervisor ended"))?;
        self.set_uptime()?;
        let checked = format!("\nchecked {}\n", moment(self.clock));
        let end = Instant::now() + REPORT_PATIENCE;
        while !fs::read_to_string(self.report()).is_ok_and(|r| r.contains(&checked))
            && Instant::now() < end
        {
            thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn set_uptime(&self) -> io::Result<()> {
        fs::write(
            self.dir.join("proc/uptime"),
            format!("{} 1.00\n", moment(self.clock)),
        )
    }

    fn report(&self) -> PathBuf {
        self.dir.join(STATE).join("supervisor")
    }

    fn reach(&mut self, c: &Conditions) -> io::Result<()> {
        let due = c
            .reachable
            .is_some_and(|at| self.clock >= u64::from(at) * 100);
        let connected = c.link == 2 && c.address && c.sshd;
        if !self.reachable && due && connected {
            let state = self.dir.join(STATE);
            fs::create_dir_all(&state)?;
            fs::write(state.join("reachable"), "")?;
            self.reachable = true;
        }
        Ok(())
    }

    pub fn advance(&mut self, c: &Conditions) -> io::Result<()> {
        let passed = self.moved.elapsed().as_millis() * u128::from(c.speed) / 10;
        self.moved = Instant::now();
        let passed = u64::try_from(passed).map_or(ROUND, |p| p.min(ROUND));
        let most = if c.supervisor_runs {
            self.next.max(self.clock)
        } else {
            u64::MAX
        };
        self.clock = (self.clock + passed).min(most);
        if self.arranged != *c {
            arrange(&self.dir, c)?;
            self.arranged = *c;
        }
        self.reach(c)?;
        if c.supervisor_runs && self.clock >= self.next {
            let line = round(self.clock, c);
            if let Some(commands) = &mut self.commands {
                commands.write_all(line.as_bytes())?;
            }
            self.finish_round()?;
        }
        self.set_uptime()
    }

    pub fn moment(&self) -> Moment {
        let uptime = Duration::from_millis(self.clock * 10);
        Moment {
            monotonic: self.epoch + uptime,
            uptime,
        }
    }

    pub fn link<'a>(&'a mut self, home: &'a Path) -> Link<'a> {
        Link {
            socket: SupervisorSocket::named(&self.socket),
            supervision: self,
            home,
            loss: Loss::Nothing,
        }
    }

    fn fed(events: &str) -> u64 {
        events
            .lines()
            .filter_map(|l| l.strip_prefix("keepalive ")?.strip_suffix(" 0"))
            .filter_map(|at| at.parse::<u64>().ok())
            .next_back()
            .unwrap_or(0)
    }

    pub fn summary(&self) -> io::Result<String> {
        let events = fs::read_to_string(self.dir.join("events"))?;
        let fed = Supervision::fed(&events);
        Ok(format!("uptime {} fed {}", moment(self.clock), moment(fed)))
    }

    pub fn ended(&self) -> io::Result<bool> {
        let events = fs::read_to_string(self.dir.join("events"))?;
        let reset = self.clock.saturating_sub(Supervision::fed(&events)) >= HARDWARE_TIMEOUT;
        let rebooted = events.lines().any(|l| l.starts_with("reboot "));
        Ok(reset || rebooted)
    }

    pub fn read(&self) -> Result<SupervisorReport, SupervisorError> {
        let path = self.report();
        let report = fs::read_to_string(&path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => SupervisorError::NoReport,
            _ => SupervisorError::Io(path, e),
        })?;
        let uptime = format!("{} 1.00", moment(self.clock));
        SupervisorReport::from_parts(&report, &uptime, self.moment().monotonic)
    }
}

pub struct Link<'a> {
    supervision: &'a mut Supervision,
    socket: SupervisorSocket,
    home: &'a Path,
    loss: Loss,
}

impl Link<'_> {
    fn round(&mut self) -> Option<bool> {
        let conditions = conditions::load(self.home).ok()?;
        let due = self.supervision.next;
        self.supervision.advance(&conditions).ok()?;
        Some(self.supervision.next != due)
    }
}

impl CommitLink for Link<'_> {
    fn check_local(&mut self, running: &RunningSystem) -> Result<(), HealthCheck> {
        let uptime = self.supervision.moment().uptime.as_secs();
        check_local(self.home, running.build(), uptime)
    }
}

fn check_local(home: &Path, build: &BuildIdentity, uptime: u64) -> Result<(), HealthCheck> {
    match crate::device::local_status(home, build, uptime) {
        Ok((true, true)) => Ok(()),
        Ok((false, _)) => Err(HealthCheck::BootCompleted),
        Ok((true, false)) => Err(HealthCheck::Agent),
        Err(_) => Err(HealthCheck::Unavailable),
    }
}

impl SupervisorLink for Link<'_> {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        Ok(self.supervision.moment())
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        let kind = request.split(' ').next().unwrap_or("");
        self.loss = loss(&self.home.join("supervisor-fault"), kind);
        if self.loss == Loss::Request {
            return Ok(());
        }
        self.socket.ask(request)
    }

    fn answer(&mut self, timeout: Duration) -> Result<String, SupervisorCheck> {
        let end = self.supervision.moment().uptime + timeout;
        while self.supervision.moment().uptime < end {
            let checked = self.round().ok_or(SupervisorCheck::Unreachable)?;
            if checked && self.loss == Loss::Nothing {
                return self.socket.answer(REPORT_PATIENCE);
            }
            thread::sleep(PAUSE);
        }
        Err(SupervisorCheck::NoReply)
    }
}

impl Drop for Supervision {
    fn drop(&mut self) {
        self.commands = None;
        let _ended = io::copy(&mut self.rounds, &mut io::sink());
        let _removed = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::identity::SystemId;

    #[test]
    fn the_final_probe_reads_current_conditions_and_the_running_build() {
        let home = std::env::temp_dir().join(format!("ota-probe-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let build = BuildIdentity {
            fit_sha256: [3; 32],
            system: SystemId {
                bytes: 4096,
                sha256: [4; 32],
            },
        };
        let probe = |at| check_local(&home, &build, at);
        let behaviours = home.join("behaviours");
        let set = |state: &str| {
            fs::write(
                &behaviours,
                format!(
                    "{} good\n{} {state}\n",
                    hex(&[2; 32]),
                    hex(&build.fit_sha256)
                ),
            )
            .unwrap();
        };
        conditions::create(&home).unwrap();
        set("good");
        assert_eq!(probe(20), Ok(()));
        conditions::change(&home, &[("boot-completed", "no")]).unwrap();
        assert_eq!(probe(21), Err(HealthCheck::BootCompleted));
        conditions::change(&home, &[("boot-completed", "yes"), ("agent", "25")]).unwrap();
        assert_eq!(probe(24), Err(HealthCheck::Agent));
        assert_eq!(probe(25), Ok(()));
        for state in ["crashing", "unhealthy"] {
            set(state);
            assert_eq!(probe(26), Err(HealthCheck::Agent));
        }
        fs::remove_file(&behaviours).unwrap();
        assert_eq!(probe(27), Err(HealthCheck::Unavailable));
        set("good");
        assert_eq!(probe(28), Ok(()));
        fs::write(conditions::path(&home), "agent yes\n").unwrap();
        assert_eq!(probe(29), Err(HealthCheck::Unavailable));
        fs::remove_dir_all(home).unwrap();
    }
}
