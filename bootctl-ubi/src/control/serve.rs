use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bootctl::RunningSystem;
use bootctl::approved::MAX_LIST_BYTES;

use super::daemon::{Daemon, World};
use super::keys;
use super::wire::{MALFORMED, MAX_LINE, MAX_REQUEST, Reply, Request, parse};
use super::world::Device;
use crate::sys;

pub const SOCKET: &str = "/run/opendot/ota-control.sock";
pub const APPROVED: &str = "/run/opendot/approved";

const READ_LIMIT: Duration = Duration::from_secs(10);
const WRITE_LIMIT: Duration = Duration::from_secs(5);
const POLL_MS: i32 = 200;

pub fn bind(path: &Path) -> io::Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "the control socket is in use",
                ));
            }
            fs::remove_file(path)?;
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the control socket path is not a socket",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mask = sys::private_files();
    let bound = UnixListener::bind(path);
    sys::restore_files(mask);
    let listener = bound?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

pub fn read_request(stream: &mut UnixStream, limit: Duration) -> io::Result<Vec<u8>> {
    let end = Instant::now() + limit;
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(data),
            Ok(n) => {
                data.extend_from_slice(&chunk[..n]);
                if data.len() > MAX_REQUEST {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn split(data: &[u8]) -> Result<(Request, &[u8]), Reply> {
    let end = data
        .iter()
        .position(|b| *b == b'\n')
        .filter(|end| *end < MAX_LINE)
        .ok_or_else(|| Reply::refused(MALFORMED))?;
    let (line, rest) = (&data[..end], &data[end + 1..]);
    let request = parse(line).map_err(Reply::refused)?;
    match request {
        Request::Approve(length) if length > MAX_LIST_BYTES => {
            Err(Reply::refused("approval-too-long"))
        }
        Request::Approve(length) if rest.len() > length => Err(Reply::refused("approval-too-long")),
        Request::Approve(length) if rest.len() < length => {
            Err(Reply::refused("approval-interrupted"))
        }
        Request::Approve(_) => Ok((request, rest)),
        _ if rest.is_empty() => Ok((request, rest)),
        _ => Err(Reply::refused(MALFORMED)),
    }
}

pub fn answer<W: World>(daemon: &mut Daemon<W>, data: &[u8]) -> Reply {
    match split(data) {
        Ok((request, payload)) => daemon.handle(request, payload),
        Err(reply) => reply,
    }
}

fn client<W: World>(daemon: &mut Daemon<W>, mut stream: UnixStream) {
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let reply = match read_request(&mut stream, READ_LIMIT) {
        Ok(data) => answer(daemon, &data),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Reply::refused(MALFORMED),
        Err(_) => Reply::refused("request-incomplete"),
    };
    if stream.set_write_timeout(Some(WRITE_LIMIT)).is_ok() {
        let _ = stream.write_all(reply.line().as_bytes());
    }
}

pub fn run<W: World>(daemon: &mut Daemon<W>, listener: &UnixListener) -> io::Result<()> {
    loop {
        if sys::readable(listener.as_raw_fd(), POLL_MS)? {
            match listener.accept() {
                Ok((stream, _)) => client(daemon, stream),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => {}
                Err(e) => return Err(e),
            }
        }
        daemon.tick();
    }
}

pub fn serve() -> io::Result<()> {
    let owner = 0;
    if sys::effective_user() != owner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the control daemon runs as root",
        ));
    }
    let keys = keys::load(Path::new(keys::DIR), owner)?;
    let running = RunningSystem::read().map_err(io::Error::other)?;
    let listener = bind(Path::new(SOCKET))?;
    let mut daemon = Daemon::new(
        Device::default(),
        running,
        keys.device,
        keys.approver,
        keys.controller,
        PathBuf::from(APPROVED),
    );
    run(&mut daemon, &listener)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixListener;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("serve-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        dir
    }

    fn refused(data: &[u8]) -> String {
        split(data).unwrap_err().line()
    }

    #[test]
    fn requests_are_one_line_and_an_exact_payload() {
        let id = "01".repeat(16);
        let line = format!("reach {id}\n");
        assert!(matches!(
            split(line.as_bytes()),
            Ok((Request::Reach(_), []))
        ));
        assert_eq!(
            refused(format!("reach {id}").as_bytes()),
            "refused malformed\n"
        );
        assert_eq!(
            refused(format!("{line}x").as_bytes()),
            "refused malformed\n"
        );
        assert_eq!(
            refused(format!("{line}{line}").as_bytes()),
            "refused malformed\n"
        );
        assert_eq!(refused(b"\n"), "refused malformed\n");
        assert_eq!(refused(&vec![b'a'; MAX_LINE]), "refused malformed\n");
        let long = format!("statement {}\n", "a".repeat(MAX_LINE));
        assert_eq!(refused(long.as_bytes()), "refused malformed\n");
        let (request, payload) = split(b"approve 3\nabc").unwrap();
        assert_eq!((request, payload), (Request::Approve(3), b"abc".as_slice()));
        assert_eq!(refused(b"approve 3\nab"), "refused approval-interrupted\n");
        assert_eq!(refused(b"approve 3\n"), "refused approval-interrupted\n");
        assert_eq!(refused(b"approve 3\nabcd"), "refused approval-too-long\n");
        assert_eq!(refused(b"approve 3\nabc\n"), "refused approval-too-long\n");
        let big = format!("approve {}\n", MAX_LIST_BYTES + 1);
        assert_eq!(refused(big.as_bytes()), "refused approval-too-long\n");
        let mut full = format!("approve {MAX_LIST_BYTES}\n").into_bytes();
        full.resize(full.len() + MAX_LIST_BYTES, b'x');
        assert!(split(&full).is_ok());
        assert!(full.len() <= MAX_REQUEST);
    }

    #[test]
    fn the_socket_is_private_and_a_stale_one_is_replaced() {
        let dir = dir("bind");
        let path = dir.join("sock");
        let first = bind(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
        assert_eq!(bind(&path).unwrap_err().kind(), io::ErrorKind::AddrInUse);
        drop(first);
        let second = bind(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
        drop(second);
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"x").unwrap();
        assert_eq!(
            bind(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&path).unwrap(), b"x");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(dir.join("elsewhere"), &path).unwrap();
        assert!(bind(&path).is_err());
        assert!(!dir.join("elsewhere").exists());
    }

    #[test]
    fn a_slow_or_endless_client_is_cut_off() {
        let dir = dir("limits");
        let listener = UnixListener::bind(dir.join("sock")).unwrap();
        let mut slow = UnixStream::connect(dir.join("sock")).unwrap();
        let (mut accepted, _) = listener.accept().unwrap();
        slow.write_all(b"reach").unwrap();
        let began = Instant::now();
        let error = read_request(&mut accepted, Duration::from_millis(300)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(began.elapsed() < Duration::from_secs(3));
        let mut endless = UnixStream::connect(dir.join("sock")).unwrap();
        let (mut accepted, _) = listener.accept().unwrap();
        let writer = std::thread::spawn(move || {
            let chunk = [b'a'; 4096];
            while endless.write_all(&chunk).is_ok() {}
        });
        let error = read_request(&mut accepted, Duration::from_secs(5)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        drop(accepted);
        writer.join().unwrap();
        let mut whole = UnixStream::connect(dir.join("sock")).unwrap();
        let (mut accepted, _) = listener.accept().unwrap();
        whole.write_all(b"reach x\n").unwrap();
        drop(whole);
        let data = read_request(&mut accepted, Duration::from_secs(5)).unwrap();
        assert_eq!(data, b"reach x\n");
    }
}
