#![cfg(target_os = "linux")]
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::MetadataExt,
    process::{Command, Stdio},
};

fn agent() -> Command {
    Command::new(env!("CARGO_BIN_EXE_opendot-agent"))
}

#[test]
fn a_running_agent_can_leave_no_core_dump() {
    let mut child = agent()
        .args(["serve", "--listen", "127.0.0.1:0"])
        .args(["--mac", "02:00:00:00:00:01"])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = BufReader::new(child.stderr.take().unwrap())
        .lines()
        .any(|line| line.unwrap().contains("serving"));
    let limits = fs::read_to_string(format!("/proc/{}/limits", child.id())).unwrap();
    let owner = fs::metadata(format!("/proc/{}/fd", child.id()))
        .unwrap()
        .uid();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(started);
    let core = limits
        .lines()
        .find_map(|line| line.strip_prefix("Max core file size"));
    let core: Vec<_> = core.unwrap().split_whitespace().collect();
    assert_eq!(core, ["0", "0", "bytes"]);
    let own = fs::metadata("/proc/self/fd").unwrap().uid();
    assert!(own == 0 || owner != own);
}

#[cfg(target_arch = "x86_64")]
fn refusing(call: libc::c_long, argument: usize, value: libc::c_int) -> Command {
    use std::{io, mem::offset_of, os::unix::process::CommandExt};

    let word = |offset: usize| unsafe {
        libc::BPF_STMT(
            (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
            offset as u32,
        )
    };
    let unless = |value: u32, skip: u8| unsafe {
        libc::BPF_JUMP(
            (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
            value,
            0,
            skip,
        )
    };
    let end = |action: u32| unsafe { libc::BPF_STMT((libc::BPF_RET | libc::BPF_K) as u16, action) };
    let mut filter = [
        word(offset_of!(libc::seccomp_data, nr)),
        unless(call as u32, 3),
        word(offset_of!(libc::seccomp_data, args) + 8 * argument),
        unless(value as u32, 1),
        end(libc::SECCOMP_RET_ERRNO | libc::EPERM as u32),
        end(libc::SECCOMP_RET_ALLOW),
    ];
    let mut command = agent();
    unsafe {
        command.pre_exec(move || {
            let program = libc::sock_fprog {
                len: filter.len() as u16,
                filter: filter.as_mut_ptr(),
            };
            let (on, unused): (libc::c_ulong, libc::c_ulong) = (1, 0);
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, on, unused, unused, unused) != 0
                || libc::prctl(
                    libc::PR_SET_SECCOMP,
                    libc::c_ulong::from(libc::SECCOMP_MODE_FILTER),
                    &raw const program,
                ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

#[cfg(target_arch = "x86_64")]
#[test]
fn an_agent_that_cannot_refuse_core_dumps_does_not_start() {
    let core = libc::RLIMIT_CORE as libc::c_int;
    for (call, argument, value) in [
        (libc::SYS_prlimit64, 1, core),
        (libc::SYS_prctl, 0, libc::PR_SET_DUMPABLE),
    ] {
        let output = refusing(call, argument, value)
            .arg("--help")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("cannot switch off core dumps: "), "{error}");
        assert_eq!(error.lines().count(), 1);
    }
}
