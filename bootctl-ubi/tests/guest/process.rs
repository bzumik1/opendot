use std::io;
use std::process::{Child, Command};

use bootctl::slot::Slot;
use bootctl_ubi::{UbiError, UbiStore};

use crate::common::steps::{STEPS, apply, case};
use crate::common::updater::idx;

pub const BUSY: i32 = 3;
pub const REFUSED: i32 = 4;

pub const IOCTL: u64 = libc::SYS_ioctl as u64;
pub const PREAD: u64 = libc::SYS_pread64 as u64;
pub const WRITE: u64 = libc::SYS_write as u64;

pub fn child(args: &[String]) -> i32 {
    let step = STEPS[args[0].parse::<usize>().unwrap()];
    let seq = args[1].parse().unwrap();
    let slot = Slot::ALL[args[2].parse::<usize>().unwrap()];
    let c = case(step, seq, slot);
    if args.get(3).is_some_and(|a| a == "traced") {
        ptrace(libc::PTRACE_TRACEME as i32, 0, 0, 0);
        assert_eq!(unsafe { libc::raise(libc::SIGSTOP) }, 0);
    }
    let mut store = match UbiStore::open() {
        Ok(store) => store,
        Err(UbiError::Busy) => return BUSY,
        Err(e) => panic!("{e}"),
    };
    match apply(step, &mut store, &c) {
        Ok(()) => 0,
        Err(_) => REFUSED,
    }
}

fn command(step: usize, seq: u32, slot: Slot) -> Command {
    let mut c = Command::new("/proc/self/exe");
    c.arg("txn")
        .arg(step.to_string())
        .arg(seq.to_string())
        .arg(idx(slot).to_string());
    c
}

pub fn spawn(step: usize, seq: u32, slot: Slot) -> Child {
    command(step, seq, slot).spawn().unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub entry: bool,
    pub nr: u64,
}

#[repr(C)]
struct SyscallInfo {
    op: u8,
    pad: [u8; 3],
    arch: u32,
    ip: u64,
    sp: u64,
    data: [u64; 8],
}

fn ptrace(request: i32, pid: i32, addr: usize, data: usize) -> i64 {
    let r = unsafe { libc::ptrace(request as _, pid, addr, data) } as i64;
    assert!(r >= 0, "ptrace {request}: {}", io::Error::last_os_error());
    r
}

fn wait(pid: i32) -> i32 {
    let mut status = 0;
    let r = unsafe { libc::waitpid(pid, &raw mut status, libc::__WALL) };
    assert_eq!(r, pid, "{}", io::Error::last_os_error());
    status
}

fn pid_of(child: Child) -> i32 {
    child.id() as i32
}

pub enum Traced {
    Finished(i32, Vec<Stop>),
    Killed(Vec<Stop>),
}

pub fn trace(step: usize, seq: u32, slot: Slot, kill_at: Option<usize>) -> Traced {
    let pid = pid_of(command(step, seq, slot).arg("traced").spawn().unwrap());
    let status = wait(pid);
    assert!(libc::WIFSTOPPED(status) && libc::WSTOPSIG(status) == libc::SIGSTOP);
    ptrace(0x4200, pid, 0, 1);
    let mut stops = Vec::new();
    let mut nr = 0;
    loop {
        ptrace(libc::PTRACE_SYSCALL as i32, pid, 0, 0);
        let status = wait(pid);
        if libc::WIFEXITED(status) {
            return Traced::Finished(libc::WEXITSTATUS(status), stops);
        }
        assert!(libc::WIFSTOPPED(status), "wait status {status:#x}");
        if libc::WSTOPSIG(status) != libc::SIGTRAP | 0x80 {
            panic!("the child got signal {}", libc::WSTOPSIG(status));
        }
        let mut info = SyscallInfo {
            op: 0,
            pad: [0; 3],
            arch: 0,
            ip: 0,
            sp: 0,
            data: [0; 8],
        };
        ptrace(
            0x420e,
            pid,
            size_of::<SyscallInfo>(),
            (&raw mut info).addr(),
        );
        assert!(info.op == 1 || info.op == 2, "syscall stop {}", info.op);
        if info.op == 1 {
            nr = info.data[0];
        }
        stops.push(Stop {
            entry: info.op == 1,
            nr,
        });
        if kill_at == Some(stops.len() - 1) {
            kill(pid);
            let status = wait(pid);
            assert!(libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGKILL);
            return Traced::Killed(stops);
        }
    }
}

pub fn kill(pid: i32) {
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
}
