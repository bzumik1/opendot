#[path = "../../tests/guest/nand.rs"]
#[allow(dead_code)]
mod nand;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::FileExt;
use std::process::{Child, Command, Stdio};

use bootctl::file::VOLUME_LEB_BYTES;
use bootctl::record::Record;
use bootctl::slot::Slot;
use sha2::{Digest, Sha256};

const BOOT_A: u32 = 7;
const CACHE: u32 = 11;
const USERDATA: u32 = 12;
const MAX_FIT: usize = 12_697_600;
const CHUNK: usize = 1024;
const REASONS: [&str; 11] = [
    "normal",
    "trial",
    "key",
    "trial-failed",
    "trial-load-failed",
    "fallback",
    "fallback-load-failed",
    "manual",
    "both-failing",
    "no-record",
    "diagnostics",
];

type Fail = Box<dyn std::error::Error>;

fn mount(kind: &std::ffi::CStr, to: &std::ffi::CStr) {
    unsafe {
        libc::mount(
            kind.as_ptr(),
            to.as_ptr(),
            kind.as_ptr(),
            0,
            std::ptr::null(),
        )
    };
}

fn power_off() -> ! {
    io::stdout().flush().ok();
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
    }
    std::process::exit(1)
}

fn cmdline(key: &str) -> Option<String> {
    let line = fs::read_to_string("/proc/cmdline").ok()?;
    line.split_whitespace()
        .find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
        .map(str::to_owned)
}

fn init() -> ! {
    mount(c"devtmpfs", c"/dev");
    mount(c"proc", c"/proc");
    mount(c"sysfs", c"/sys");
    if let Ok(console) = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/console")
    {
        for fd in 0..3 {
            unsafe { libc::dup2(console.as_raw_fd(), fd) };
        }
    }
    let mode = cmdline("lab.mode").unwrap_or_default();
    let mut script = Command::new("/bin/sh");
    script.arg("/lab/boot.sh").arg(&mode);
    let Ok(mut child) = script.spawn() else {
        println!("LAB FAILED no shell");
        power_off()
    };
    loop {
        let mut status = 0;
        let pid = unsafe { libc::waitpid(-1, &raw mut status, 0) };
        if pid == i32::try_from(child.id()).unwrap_or(-1) {
            child.try_wait().ok();
            break;
        }
        if pid < 0 {
            break;
        }
    }
    power_off()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok())
        .collect()
}

fn le32(b: &[u8]) -> usize {
    u32::from_le_bytes(b[..4].try_into().unwrap()) as usize
}

fn volume(id: u32) -> io::Result<File> {
    File::open(format!("/dev/ubi0_{id}"))
}

struct Fit {
    sha: [u8; 32],
    bytes: usize,
    manifest: Vec<u8>,
}

fn fit_of(id: u32) -> Option<Fit> {
    let file = volume(id).ok()?;
    let mut head = [0u8; 12];
    file.read_exact_at(&mut head, 0).ok()?;
    let (total, mlen) = (le32(&head[4..]), le32(&head[8..]));
    if &head[..4] != b"SFIT" || !(44..=MAX_FIT).contains(&total) || 12 + mlen + 32 > total {
        return None;
    }
    let mut all = vec![0u8; total];
    file.read_exact_at(&mut all, 0).ok()?;
    let (body, tail) = all.split_at(total - 32);
    (Sha256::digest(body).as_slice() == tail).then(|| Fit {
        sha: Sha256::digest(&all).into(),
        bytes: total,
        manifest: all[12..12 + mlen].to_vec(),
    })
}

fn write_leb(lnum: i32, data: &[u8]) -> Result<(), Fail> {
    let file = nand::open_volume(true)?;
    nand::start_change(&file, lnum, i32::try_from(data.len())?)?;
    file.write_all_at(data, lnum as u64 * VOLUME_LEB_BYTES as u64)?;
    Ok(())
}

fn build_id(arg: &str) -> Result<[u8; 8], Fail> {
    unhex(arg)
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| "build id".into())
}

fn record(args: &[String]) -> Result<(), Fail> {
    let active = if args[0] == "a" { Slot::A } else { Slot::B };
    let rec = Record {
        seq: 1,
        active,
        flags: 0x07,
        max_fail: 3,
        commit_time: 1_700_000_000,
        build_id: [build_id(&args[1])?, build_id(&args[2])?],
    };
    let data = rec.encode().map_err(|e| format!("{e:?}"))?;
    (0..2).try_for_each(|lnum| write_leb(lnum, &data))
}

fn unmap_all(id: u32, lebs: i32) -> Result<(), Fail> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/dev/ubi0_{id}"))?;
    for lnum in 0..lebs {
        let r = unsafe { libc::ioctl(file.as_raw_fd(), 0x4004_4f04 as _, &raw const lnum) };
        if r < 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

fn read_copy(lnum: usize) -> String {
    let mut buf = [0u8; 64];
    match volume(CACHE).and_then(|f| f.read_exact_at(&mut buf, (lnum * VOLUME_LEB_BYTES) as u64)) {
        Ok(()) => hex(&buf),
        Err(_) => "-".into(),
    }
}

fn ask_oracle(line: &str) -> Result<String, Fail> {
    let mut child = Command::new("/oracle")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(line.as_bytes())?;
    let out = child.wait_with_output()?;
    Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
}

fn loader(args: &[String]) -> Result<(), Fail> {
    nand::ctl("reg ubi0 2027 1");
    nand::attach();
    let fits = [fit_of(BOOT_A), fit_of(BOOT_A + 1)];
    let mask = u8::from(fits[0].is_some()) | u8::from(fits[1].is_some()) << 1;
    let line = format!(
        "B 2 {} {} {mask} {} {}\n",
        args[0],
        args[1],
        read_copy(0),
        read_copy(1)
    );
    let answer = ask_oracle(&line)?;
    let (copy, rest) = answer.split_once(' ').ok_or("oracle answer")?;
    let f: Vec<u32> = rest.split(' ').map(str::parse).collect::<Result<_, _>>()?;
    if f.len() != 12 {
        return Err(format!("oracle answer {answer}").into());
    }
    let slot = usize::try_from(f[2])?.min(1);
    let sha = fits[slot]
        .as_ref()
        .map_or_else(|| "-".into(), |x| hex(&x.sha));
    println!(
        "LAB loader copy={copy} action={} slot={} reason={} trial={} fail={} seq={} fit={sha} reg={:x}",
        f[0],
        ["a", "b"][slot],
        REASONS.get(f[1] as usize).unwrap_or(&"?"),
        f[4],
        f[9],
        f[10],
        f[11]
    );
    Ok(())
}

fn fit_info(args: &[String]) -> Result<(), Fail> {
    let id: u32 = args[0].parse()?;
    let fit = fit_of(id).ok_or("no valid FIT")?;
    println!("fit {} {}", hex(&fit.sha), fit.bytes);
    io::stdout().write_all(&fit.manifest)?;
    Ok(())
}

fn raw_console() {
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        libc::tcgetattr(0, &raw mut t);
        libc::cfmakeraw(&raw mut t);
        libc::tcsetattr(0, libc::TCSANOW, &raw const t);
    }
}

fn put(frame: &str) {
    let bytes = format!("~{frame}\n");
    let mut at = 0;
    while at < bytes.len() {
        let n = unsafe { libc::write(1, bytes[at..].as_ptr().cast(), bytes.len() - at) };
        if n <= 0 {
            return;
        }
        at += n as usize;
    }
}

struct Conn {
    stream: TcpStream,
    out: Vec<u8>,
    closing: bool,
}

struct Job {
    child: Child,
    tag: String,
    out: Vec<u8>,
    pipe: File,
}

fn nonblock(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
}

fn start_job(tag: &str, command: &str) -> io::Result<Job> {
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("({command}) 2>&1"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let fd = std::os::fd::IntoRawFd::into_raw_fd(child.stdout.take().ok_or(io::ErrorKind::Other)?);
    nonblock(fd);
    Ok(Job {
        child,
        tag: tag.into(),
        out: Vec::new(),
        pipe: unsafe { File::from_raw_fd(fd) },
    })
}

fn host_line(line: &str, conns: &mut BTreeMap<u32, Conn>, jobs: &mut Vec<Job>) {
    let Some(rest) = line.strip_prefix('~') else {
        return;
    };
    if let Some(rest) = rest.strip_prefix('c') {
        let Some((id, what)) = rest.split_once(' ') else {
            return;
        };
        let Ok(id) = id.parse::<u32>() else { return };
        match what {
            "open" => match TcpStream::connect("127.0.0.1:22") {
                Ok(stream) => {
                    nonblock(stream.as_raw_fd());
                    conns.insert(
                        id,
                        Conn {
                            stream,
                            out: Vec::new(),
                            closing: false,
                        },
                    );
                }
                Err(_) => put(&format!("c{id} close")),
            },
            "close" => {
                if let Some(c) = conns.get_mut(&id) {
                    c.closing = true;
                }
            }
            data => {
                if let (Some(c), Some(bytes)) = (conns.get_mut(&id), unhex(data)) {
                    c.out.extend(bytes);
                }
            }
        }
    } else if let Some(rest) = rest.strip_prefix('x')
        && let Some((tag, data)) = rest.split_once(' ')
        && let Some(cmd) = unhex(data).and_then(|b| String::from_utf8(b).ok())
    {
        match start_job(tag, &cmd) {
            Ok(job) => jobs.push(job),
            Err(e) => put(&format!("x{tag} 127 {}", hex(e.to_string().as_bytes()))),
        }
    }
}

fn mux() -> Result<(), Fail> {
    raw_console();
    nonblock(0);
    let (mut conns, mut jobs): (BTreeMap<u32, Conn>, Vec<Job>) = (BTreeMap::new(), Vec::new());
    let mut inbuf: Vec<u8> = Vec::new();
    put("ready");
    loop {
        let mut fds = vec![libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        }];
        let ids: Vec<u32> = conns.keys().copied().collect();
        for id in &ids {
            let c = &conns[id];
            let events = libc::POLLIN | if c.out.is_empty() { 0 } else { libc::POLLOUT };
            fds.push(libc::pollfd {
                fd: c.stream.as_raw_fd(),
                events,
                revents: 0,
            });
        }
        for job in &jobs {
            fds.push(libc::pollfd {
                fd: job.pipe.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 200) };
        let mut chunk = [0u8; 4096];
        if fds[0].revents != 0 {
            let n = unsafe { libc::read(0, chunk.as_mut_ptr().cast(), chunk.len()) };
            if n > 0 {
                inbuf.extend(&chunk[..n as usize]);
            }
        }
        while let Some(at) = inbuf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = inbuf.drain(..=at).collect();
            host_line(
                String::from_utf8_lossy(&line).trim_end(),
                &mut conns,
                &mut jobs,
            );
        }
        if inbuf.len() > 1 << 22 {
            inbuf.clear();
        }
        let mut dead = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let Some(c) = conns.get_mut(id) else { continue };
            let ev = fds[i + 1].revents;
            if !c.out.is_empty() {
                match c.stream.write(&c.out) {
                    Ok(n) => {
                        c.out.drain(..n);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => dead.push(*id),
                }
            }
            if c.closing && c.out.is_empty() {
                dead.push(*id);
                continue;
            }
            if ev & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                let mut buf = [0u8; CHUNK];
                match c.stream.read(&mut buf) {
                    Ok(0) => {
                        put(&format!("c{id} close"));
                        dead.push(*id);
                    }
                    Ok(n) => put(&format!("c{id} {}", hex(&buf[..n]))),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => {
                        put(&format!("c{id} close"));
                        dead.push(*id);
                    }
                }
            }
        }
        for id in dead {
            conns.remove(&id);
        }
        let mut finished = Vec::new();
        for (i, job) in jobs.iter_mut().enumerate() {
            let mut buf = [0u8; 4096];
            loop {
                match job.pipe.read(&mut buf) {
                    Ok(0) => {
                        finished.push(i);
                        break;
                    }
                    Ok(n) => job.out.extend(&buf[..n]),
                    Err(_) => break,
                }
            }
        }
        for i in finished.into_iter().rev() {
            let mut job = jobs.remove(i);
            let code = job.child.wait().ok().and_then(|s| s.code()).unwrap_or(255);
            let keep = job.out.len().saturating_sub(60_000);
            put(&format!("x{} {code} {}", job.tag, hex(&job.out[keep..])));
        }
    }
}

fn run(args: &[String]) -> Result<(), Fail> {
    match args[0].as_str() {
        "format" => {
            nand::format_good();
            nand::attach();
        }
        "attach" => nand::attach(),
        "unmap-userdata" => unmap_all(USERDATA, 791)?,
        "record" => record(&args[1..])?,
        "loader" => loader(&args[1..])?,
        "fit" => fit_info(&args[1..])?,
        "mux" => mux()?,
        other => return Err(format!("unknown command {other}").into()),
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if std::process::id() == 1 {
        init();
    }
    if args.is_empty() {
        println!("not run: this test is the init of the guest that lab/cannoli/run.sh starts");
        return;
    }
    if let Err(e) = run(&args) {
        eprintln!("cannoli {}: {e}", args[0]);
        std::process::exit(1);
    }
}
