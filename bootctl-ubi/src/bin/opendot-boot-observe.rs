#![forbid(unsafe_code)]

use bootctl::{RunningSystem, confirm::SigningKey, remote};
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

fn key(path: &Path) -> io::Result<SigningKey> {
    let mut file = OpenOptions::new()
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
    let mut seed = [0; 32];
    file.read_exact(&mut seed)?;
    if file.read(&mut [0])? != 0 {
        return Err(io::Error::other("seed changed"));
    }
    Ok(SigningKey::from_bytes(&seed))
}

fn arguments(args: &[std::ffi::OsString]) -> io::Result<(&Path, u8)> {
    match args {
        [path] if path != "--cannoli-read-only" => Ok((Path::new(path), 1)),
        [path, flag, count] if path != "--cannoli-read-only" && flag == "--samples" => {
            let count = count
                .to_str()
                .and_then(|s| s.parse::<u8>().ok())
                .filter(|n| (2..=16).contains(n))
                .ok_or_else(|| io::Error::other("expected 2 to 16 samples"))?;
            Ok((Path::new(path), count))
        }
        _ => {
            #[cfg(not(feature = "cannoli-read-only"))]
            let usage = "usage: opendot-boot-observe SEED_FILE [--samples COUNT]";
            #[cfg(feature = "cannoli-read-only")]
            let usage =
                "usage: opendot-boot-observe [--cannoli-read-only] SEED_FILE [--samples COUNT]";
            Err(io::Error::other(usage))
        }
    }
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(feature = "cannoli-read-only")]
    if let [mode, rest @ ..] = args.as_slice()
        && mode == "--cannoli-read-only"
    {
        let (path, samples) = arguments(rest)?;
        let observer = bootctl_ubi::CannoliObserver::new().map_err(io::Error::other)?;
        let pinned = RunningSystem::read().map_err(io::Error::other)?;
        return serve(path, samples, |running| {
            if running != &pinned {
                return Err(io::Error::other("running identity changed"));
            }
            observer.observe().map_err(io::Error::other)
        });
    }
    let (path, samples) = arguments(&args)?;
    serve(path, samples, |_| {
        bootctl_ubi::observe_cache().map_err(io::Error::other)
    })
}

fn serve(
    path: &Path,
    samples: u8,
    observe: impl Fn(&RunningSystem) -> io::Result<bootctl::Snapshot>,
) -> io::Result<()> {
    let device = key(path)?;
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
        remote::report_with(socket, &device, || {
            let running = RunningSystem::read().map_err(io::Error::other)?;
            let snapshot = observe(&running)?;
            if RunningSystem::read().map_err(io::Error::other)? != running {
                return Err(io::Error::other("running identity changed"));
            }
            Ok((running, snapshot))
        })
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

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
