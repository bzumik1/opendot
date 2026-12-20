#![forbid(unsafe_code)]

use bootctl::{RunningSystem, confirm::SigningKey, remote};
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

fn key(path: &Path) -> io::Result<SigningKey> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != 0
        || meta.mode() & 0o7777 != 0o600
        || meta.len() != 32
        || meta.nlink() != 1
    {
        return Err(io::Error::other(
            "expected a private root-owned 32-byte seed",
        ));
    }
    read_seed(file)
}

fn read_seed(mut input: impl Read) -> io::Result<SigningKey> {
    let mut seed = [0; 32];
    input.read_exact(&mut seed)?;
    if input.read(&mut [0])? != 0 {
        return Err(io::Error::other("expected exactly 32 seed bytes"));
    }
    Ok(SigningKey::from_bytes(&seed))
}

fn usage() -> io::Error {
    #[cfg(not(feature = "cannoli-read-only"))]
    let text = "usage: opendot-boot-observe SEED_FILE [--samples COUNT]";
    #[cfg(feature = "cannoli-read-only")]
    let text = "usage: opendot-boot-observe SEED_FILE [--samples COUNT]
       opendot-boot-observe --cannoli-read-only (SEED_FILE | --seed-stdin PUBLIC_KEY_HEX) [--samples COUNT | --listen-loopback PORT]
       opendot-boot-observe --cannoli-read-only --query-stdin PUBLIC_KEY_HEX
       opendot-boot-observe --cannoli-read-only --verify-slot SLOT APPROVER_HEX SEQUENCE VERSION APPROVED_FILE
       opendot-boot-observe --cannoli-read-only --verify-slot-stdin SLOT APPROVER_HEX";
    io::Error::other(text)
}

fn samples(args: &[std::ffi::OsString]) -> io::Result<u8> {
    match args {
        [] => Ok(1),
        [flag, count] if flag == "--samples" => count
            .to_str()
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|n| (2..=16).contains(n))
            .ok_or_else(|| io::Error::other("expected 2 to 16 samples")),
        _ => Err(usage()),
    }
}

fn arguments(args: &[std::ffi::OsString]) -> io::Result<(&Path, u8)> {
    match args {
        [path, rest @ ..] if !path.as_encoded_bytes().starts_with(b"--") => {
            Ok((Path::new(path), samples(rest)?))
        }
        _ => Err(usage()),
    }
}

#[cfg(feature = "cannoli-read-only")]
fn timed_input<T: Send + 'static>(
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    use std::os::unix::fs::FileTypeExt;
    let kind = std::fs::metadata("/proc/self/fd/0")?.file_type();
    if !kind.is_fifo() && !kind.is_socket() {
        return Err(io::Error::other("expected a pipe or socket on stdin"));
    }
    use std::sync::mpsc::{self, RecvTimeoutError};
    let (writer, reader) = mpsc::sync_channel(1);
    std::thread::Builder::new().spawn(move || {
        let _ = writer.send(read());
    })?;
    match reader.recv_timeout(Duration::from_secs(10)) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "pipe input timed out",
        )),
        Err(RecvTimeoutError::Disconnected) => Err(io::Error::other("pipe input failed")),
    }
}

#[cfg(feature = "cannoli-read-only")]
fn pipe_input<const N: usize>(expected: [u8; 32]) -> io::Result<(SigningKey, [u8; N])> {
    timed_input(move || {
        let mut input = io::stdin().lock();
        let mut seed = [0; 32];
        let mut query = [0; N];
        input.read_exact(&mut seed)?;
        input.read_exact(&mut query)?;
        if input.read(&mut [0])? != 0 {
            return Err(io::Error::other(
                "expected exactly 32 seed bytes and the requested payload",
            ));
        }
        let device = SigningKey::from_bytes(&seed);
        if device.verifying_key().to_bytes() != expected {
            return Err(io::Error::other(
                "seed does not match the pinned public key",
            ));
        }
        Ok((device, query))
    })
}

#[cfg(feature = "cannoli-read-only")]
fn streamed_slot(slot: &std::ffi::OsStr, pin: &std::ffi::OsStr) -> io::Result<()> {
    use bootctl::{
        Slot,
        confirm::VerifyingKey,
        identity::unhex,
        slot_check::{MAX_REQUEST, SlotCheck},
    };
    let slot = slot
        .to_str()
        .and_then(Slot::from_letter)
        .ok_or_else(usage)?;
    let pin = pin.to_str().and_then(unhex).ok_or_else(usage)?;
    let approver = VerifyingKey::from_bytes(&pin).map_err(|_| usage())?;
    let observer = bootctl_ubi::CannoliObserver::new().map_err(io::Error::other)?;
    let request = timed_input(move || {
        let mut bytes = Vec::new();
        io::stdin()
            .lock()
            .take(MAX_REQUEST as u64 + 1)
            .read_to_end(&mut bytes)?;
        SlotCheck::parse(slot, &approver, &bytes)
    })?;
    observer.verify_request(&request)?;
    io::stdout().write_all(request.reply().as_bytes())
}

#[cfg(feature = "cannoli-read-only")]
enum Source<'a> {
    File(&'a Path),
    Pipe([u8; 32]),
}

#[cfg(feature = "cannoli-read-only")]
impl<'a> Source<'a> {
    fn parse(args: &'a [std::ffi::OsString]) -> io::Result<(Self, &'a [std::ffi::OsString])> {
        match args {
            [flag, pin, rest @ ..] if flag == "--seed-stdin" => {
                let expected = pin
                    .to_str()
                    .and_then(bootctl::identity::unhex)
                    .ok_or_else(usage)?;
                Ok((Self::Pipe(expected), rest))
            }
            [path, rest @ ..] if !path.as_encoded_bytes().starts_with(b"--") => {
                Ok((Self::File(Path::new(path)), rest))
            }
            _ => Err(usage()),
        }
    }

    fn load(self) -> io::Result<SigningKey> {
        match self {
            Self::File(path) => key(path),
            Self::Pipe(expected) => Ok(pipe_input::<0>(expected)?.0),
        }
    }
}

#[cfg(feature = "cannoli-read-only")]
fn listen_port(raw: &std::ffi::OsStr) -> io::Result<u16> {
    raw.to_str()
        .and_then(|s| {
            s.parse::<u16>()
                .ok()
                .filter(|n| *n >= 1024 && n.to_string() == s)
        })
        .ok_or_else(|| io::Error::other("expected a loopback port from 1024 to 65535"))
}

#[cfg(feature = "cannoli-read-only")]
#[derive(Default)]
struct Samples(std::collections::VecDeque<Instant>);

#[cfg(feature = "cannoli-read-only")]
impl Samples {
    fn available(&mut self, now: Instant) -> bool {
        while self
            .0
            .front()
            .is_some_and(|then| now.duration_since(*then) >= Duration::from_secs(300))
        {
            self.0.pop_front();
        }
        self.0.len() < 16
    }
}

fn report(
    socket: std::net::TcpStream,
    device: &SigningKey,
    observe: impl FnOnce(&RunningSystem) -> io::Result<bootctl::Snapshot>,
) -> Result<(), remote::Error> {
    remote::report_with(socket, device, || sample(observe))
}

fn sample(
    observe: impl FnOnce(&RunningSystem) -> io::Result<bootctl::Snapshot>,
) -> io::Result<(RunningSystem, bootctl::Snapshot)> {
    let running = RunningSystem::read().map_err(io::Error::other)?;
    let snapshot = observe(&running)?;
    if RunningSystem::read().map_err(io::Error::other)? != running {
        return Err(io::Error::other("running identity changed"));
    }
    Ok((running, snapshot))
}

#[cfg(feature = "cannoli-read-only")]
fn listen(
    device: SigningKey,
    port: u16,
    observe: impl Fn(&RunningSystem) -> io::Result<bootctl::Snapshot>,
) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let mut samples = Samples::default();
    println!("{port}");
    io::stdout().flush()?;
    for socket in listener.incoming() {
        let socket = match socket {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            result => result?,
        };
        if !samples.available(Instant::now()) {
            continue;
        }
        match report(socket, &device, |running| {
            samples.0.push_back(Instant::now());
            observe(running)
        }) {
            Ok(()) | Err(remote::Error::Transport(_) | remote::Error::Protocol) => (),
            Err(e) => return Err(io::Error::other(format!("{e:?}"))),
        }
    }
    Ok(())
}

#[cfg(feature = "cannoli-read-only")]
fn check_slot(args: &[std::ffi::OsString]) -> io::Result<()> {
    use bootctl::{Slot, approved::is_name, confirm::VerifyingKey, identity::unhex};
    use bootctl_ubi::{CannoliObserver, maintenance::Approvals};

    let [slot, pin, seq, version, list] = args else {
        return Err(usage());
    };
    let slot = slot
        .to_str()
        .and_then(Slot::from_letter)
        .ok_or_else(usage)?;
    let pin = pin.to_str().and_then(unhex).ok_or_else(usage)?;
    let approver = VerifyingKey::from_bytes(&pin).map_err(|_| usage())?;
    let sequence = seq
        .to_str()
        .and_then(|s| {
            s.parse::<u64>()
                .ok()
                .filter(|n| *n > 0 && n.to_string() == s)
        })
        .ok_or_else(usage)?;
    let version = version.to_str().filter(|s| is_name(s)).ok_or_else(usage)?;
    let approvals = Approvals {
        approver: &approver,
        list: Path::new(list),
    };
    let observer = CannoliObserver::new().map_err(io::Error::other)?;
    let package = observer.verify_slot(slot, approvals, sequence, version)?;
    writeln!(
        io::stdout().lock(),
        "verified slot={slot} approval={sequence} version={version} fit_bytes={} system_bytes={}",
        package.fit_bytes,
        package.identity.system.bytes
    )
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(feature = "cannoli-read-only")]
    if let [mode, rest @ ..] = args.as_slice()
        && mode == "--cannoli-read-only"
    {
        if let [flag, args @ ..] = rest
            && flag == "--verify-slot"
        {
            return check_slot(args);
        }
        if let [flag, slot, pin] = rest
            && flag == "--verify-slot-stdin"
        {
            return streamed_slot(slot, pin);
        }
        enum Mode {
            Continuous(u16),
            Bounded(u8),
        }
        let query = matches!(rest, [flag, _] if flag == "--query-stdin");
        let (source, mode) = if query {
            let pin = rest[1]
                .to_str()
                .and_then(bootctl::identity::unhex)
                .ok_or_else(usage)?;
            (Source::Pipe(pin), None)
        } else {
            let (source, options) = Source::parse(rest)?;
            let mode = match options {
                [flag, raw] if flag == "--listen-loopback" => Mode::Continuous(listen_port(raw)?),
                _ => Mode::Bounded(samples(options)?),
            };
            (source, Some(mode))
        };
        let observer = bootctl_ubi::CannoliObserver::new().map_err(io::Error::other)?;
        let pinned = RunningSystem::read().map_err(io::Error::other)?;
        let observe = |running: &RunningSystem| {
            if running != &pinned {
                return Err(io::Error::other("running identity changed"));
            }
            observer.observe().map_err(io::Error::other)
        };
        return match (source, mode) {
            (Source::Pipe(pin), None) => {
                let (device, query) = pipe_input(pin)?;
                let signed = remote::report_query(&device, query, || sample(observe))
                    .map_err(|_| io::Error::other("boot observation refused"))?;
                io::stdout().write_all(&signed)
            }
            (source, Some(Mode::Continuous(port))) => listen(source.load()?, port, observe),
            (source, Some(Mode::Bounded(samples))) => serve(source.load()?, samples, observe),
            _ => Err(usage()),
        };
    }
    let (path, samples) = arguments(&args)?;
    serve(key(path)?, samples, |_| {
        bootctl_ubi::observe_cache().map_err(io::Error::other)
    })
}

fn serve(
    device: SigningKey,
    samples: u8,
    observe: impl Fn(&RunningSystem) -> io::Result<bootctl::Snapshot>,
) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(if samples == 1 { 30 } else { 300 });
    println!("{}", listener.local_addr()?.port());
    io::stdout().flush()?;
    for _ in 0..samples {
        let socket = loop {
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => return Err(e),
            }
        };
        report(socket, &device, &observe).map_err(|e| io::Error::other(format!("{e:?}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn only_a_complete_seed_is_accepted() {
        for size in [0, 1, 31, 33, 64] {
            assert!(read_seed(vec![9; size].as_slice()).is_err());
        }
        let bytes = [9; 32];
        assert!(read_seed(bytes.as_slice()).unwrap().to_bytes() == bytes);
    }

    #[cfg(feature = "cannoli-read-only")]
    #[test]
    fn piped_seed_requires_an_explicit_pin_and_valid_options() {
        use std::ffi::OsString;
        let flag = OsString::from("--seed-stdin");
        let pin = "ab".repeat(32);
        assert!(Source::parse(std::slice::from_ref(&flag)).is_err());
        for text in [
            String::new(),
            pin.to_uppercase(),
            "ab".repeat(31),
            "ab".repeat(33),
            "zz".repeat(32),
        ] {
            assert!(Source::parse(&[flag.clone(), text.into()]).is_err());
        }
        let args = [flag, pin.into(), "--samples".into(), "2".into()];
        let (source, rest) = Source::parse(&args).unwrap();
        assert!(matches!(source, Source::Pipe(raw) if raw == [0xab; 32]));
        assert_eq!(samples(rest).unwrap(), 2);
        assert!(samples(&["--seed-stdin".into(), "2".into()]).is_err());
        assert!(
            samples(&[
                "--samples".into(),
                "2".into(),
                "--listen-loopback".into(),
                "26174".into()
            ])
            .is_err()
        );
    }

    #[cfg(feature = "cannoli-read-only")]
    #[test]
    fn loopback_only_takes_canonical_unprivileged_ports() {
        for raw in ["1024", "26174", "65535"] {
            assert_eq!(listen_port(raw.as_ref()).unwrap().to_string(), raw);
        }
        for raw in [
            "0",
            "1023",
            "65536",
            "01024",
            "+1024",
            "1024 ",
            "localhost:1024",
            "*",
            "",
        ] {
            assert!(listen_port(raw.as_ref()).is_err());
        }
    }

    #[cfg(feature = "cannoli-read-only")]
    #[test]
    fn rolling_window_does_not_reset_all_samples_at_once() {
        let t = Instant::now();
        let mut samples = Samples::default();
        for n in 0..16 {
            let at = t + Duration::from_secs(n);
            assert!(samples.available(at));
            samples.0.push_back(at);
        }
        let first = t + Duration::from_secs(300);
        assert!(!samples.available(first - Duration::from_nanos(1)));
        assert!(samples.available(first));
        samples.0.push_back(first);
        assert!(!samples.available(first));
        assert!(samples.available(first + Duration::from_secs(1)));
        assert!(samples.available(first + Duration::from_secs(300)));
        assert!(samples.0.is_empty());
    }

    #[test]
    fn bounded_sessions_require_a_seed_and_an_explicit_count() {
        let parse = |args: &[&str]| {
            let args = args
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>();
            arguments(&args).map(|(_, n)| n)
        };
        assert_eq!(parse(&["seed"]).unwrap(), 1);
        for n in 2..=16 {
            assert_eq!(parse(&["seed", "--samples", &n.to_string()]).unwrap(), n);
        }
        for n in ["0", "1", "17", "256", "-1", "1.5"] {
            assert!(parse(&["seed", "--samples", n]).is_err());
        }
        assert!(parse(&[]).is_err());
        assert!(parse(&["--seed-stdin"]).is_err());
        assert!(parse(&["--seed-stdin", "ab"]).is_err());
        assert!(parse(&["--cannoli-read-only", "seed"]).is_err());
        assert!(parse(&["--cannoli-read-only", "--samples", "2"]).is_err());
        assert!(parse(&["seed", "--samples", "2", "extra"]).is_err());
    }

    #[test]
    fn refuses_exposed_linked_and_wrong_length_seeds() {
        let dir = std::env::temp_dir().join(format!("observe-seed-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let seed = dir.join("seed");
        let alias = dir.join("alias");
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&seed)
            .unwrap();
        for size in [0, 31, 33] {
            file.set_len(size).unwrap();
            assert!(key(&seed).is_err());
        }
        file.set_len(0).unwrap();
        file.write_all(&[5; 32]).unwrap();
        for mode in [0o640, 0o644, 0o700, 0o660] {
            file.set_permissions(fs::Permissions::from_mode(mode))
                .unwrap();
            assert!(key(&seed).is_err());
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .unwrap();
        symlink(&seed, &alias).unwrap();
        assert!(key(&alias).is_err());
        fs::remove_file(&alias).unwrap();
        fs::hard_link(&seed, &alias).unwrap();
        assert!(key(&seed).is_err());
        fs::remove_file(&alias).unwrap();
        assert_eq!(key(&seed).is_ok(), file.metadata().unwrap().uid() == 0);
        fs::remove_file(seed).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
