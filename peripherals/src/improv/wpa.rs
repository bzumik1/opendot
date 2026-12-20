use std::{
    fs::{self, DirBuilder, Metadata},
    io,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        net::UnixDatagram,
    },
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

const SERVER: &str = "/run/wpa_supplicant/wlan0";
const CLIENTS: &str = "/run/wifi";
const COMMAND_LIMIT: usize = 512;
const REPLY_LIMIT: usize = 4096;
const TIMEOUT: Duration = Duration::from_millis(200);
const BIND_ATTEMPTS: usize = 8;

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" {
    fn geteuid() -> u32;
}

fn fail(kind: io::ErrorKind, message: &'static str) -> io::Error {
    io::Error::new(kind, message)
}

fn bounded(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            fail(io::ErrorKind::TimedOut, "wpa control timed out")
        }
        _ => error,
    }
}

fn validate(command: &[u8]) -> io::Result<()> {
    if command.is_empty()
        || command.len() > COMMAND_LIMIT
        || command.iter().any(|&b| matches!(b, 0 | b'\n' | b'\r'))
    {
        return Err(fail(io::ErrorKind::InvalidInput, "invalid wpa command"));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    changed: Option<(i64, i64)>,
}

impl Identity {
    fn of(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            changed: None,
        }
    }

    fn private(dir: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(dir)?;
        if !metadata.file_type().is_dir()
            || metadata.uid() != unsafe { geteuid() }
            || metadata.mode() & 0o077 != 0
        {
            return Err(fail(
                io::ErrorKind::PermissionDenied,
                "wpa client directory is not private",
            ));
        }
        Ok(Self::of(&metadata))
    }

    fn socket(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.file_type().is_socket() {
            return Err(fail(
                io::ErrorKind::InvalidData,
                "wpa control path is not a socket",
            ));
        }
        Ok(Self {
            changed: Some((metadata.ctime(), metadata.ctime_nsec())),
            ..Self::of(&metadata)
        })
    }
}

struct Client {
    path: PathBuf,
    identity: Option<Identity>,
    socket: UnixDatagram,
}

impl Client {
    fn bind(dir: &Path) -> io::Result<Self> {
        for _ in 0..BIND_ATTEMPTS {
            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("wpa-{}-{sequence}", process::id()));
            match UnixDatagram::bind(&path) {
                Ok(socket) => {
                    let identity = Identity::socket(&path).ok();
                    let client = Self {
                        path,
                        identity,
                        socket,
                    };
                    if client.identity.is_none() {
                        return Err(fail(io::ErrorKind::Other, "wpa client socket vanished"));
                    }
                    return Ok(client);
                }
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
                Err(error) => return Err(error),
            }
        }
        Err(fail(io::ErrorKind::AddrInUse, "no free wpa client address"))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.identity.is_some() && Identity::socket(&self.path).ok() == self.identity {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) struct Wpa {
    dir: PathBuf,
    server: PathBuf,
    directory: Identity,
    control: Identity,
}

impl Wpa {
    pub(super) fn open() -> io::Result<Self> {
        match DirBuilder::new().mode(0o700).create(CLIENTS) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        Self::connect(Path::new(CLIENTS), Path::new(SERVER))
    }

    pub(super) fn connect(dir: &Path, server: &Path) -> io::Result<Self> {
        Ok(Self {
            directory: Identity::private(dir)?,
            control: Identity::socket(server)?,
            dir: dir.to_path_buf(),
            server: server.to_path_buf(),
        })
    }

    fn verify(&self) -> io::Result<()> {
        if Identity::private(&self.dir)? != self.directory {
            return Err(fail(
                io::ErrorKind::PermissionDenied,
                "wpa client directory was replaced",
            ));
        }
        if Identity::socket(&self.server)? != self.control {
            return Err(fail(
                io::ErrorKind::PermissionDenied,
                "wpa control socket was replaced",
            ));
        }
        Ok(())
    }

    pub(super) fn request(&mut self, command: &[u8]) -> io::Result<Vec<u8>> {
        validate(command)?;
        self.verify()?;
        let client = Client::bind(&self.dir)?;
        client.socket.set_write_timeout(Some(TIMEOUT))?;
        client.socket.set_read_timeout(Some(TIMEOUT))?;
        client.socket.connect(&self.server)?;
        self.verify()?;
        let sent = client.socket.send(command).map_err(bounded)?;
        if sent != command.len() {
            return Err(fail(io::ErrorKind::WriteZero, "wpa command truncated"));
        }
        let mut reply = vec![0; REPLY_LIMIT];
        let received = client.socket.recv(&mut reply).map_err(bounded)?;
        self.verify()?;
        match received {
            0 => Err(fail(io::ErrorKind::InvalidData, "empty wpa reply")),
            REPLY_LIMIT.. => Err(fail(io::ErrorKind::InvalidData, "oversized wpa reply")),
            length => {
                reply.truncate(length);
                Ok(reply)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{File, Permissions},
        os::unix::fs::{PermissionsExt, symlink},
        sync::mpsc,
        thread::{self, JoinHandle},
        time::Instant,
    };

    struct Fixture {
        root: PathBuf,
        dir: PathBuf,
        server: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("opendot-wpa-test-{}-{name}", process::id()));
            let _ = fs::remove_dir_all(&root);
            DirBuilder::new().mode(0o700).create(&root).unwrap();
            let dir = root.join("clients");
            DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let server = root.join("server");
            Self { root, dir, server }
        }

        fn bind_at(path: &Path) -> UnixDatagram {
            let socket = UnixDatagram::bind(path).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            socket
        }

        fn bind(&self) -> UnixDatagram {
            Self::bind_at(&self.server)
        }

        fn wpa(&self) -> Wpa {
            Wpa::connect(&self.dir, &self.server).unwrap()
        }

        fn entries(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn serve(socket: UnixDatagram, reply: Option<Vec<u8>>) -> JoinHandle<(Vec<u8>, PathBuf)> {
        thread::spawn(move || {
            let mut buffer = [0; 1024];
            let (length, peer) = socket.recv_from(&mut buffer).unwrap();
            let peer = peer.as_pathname().unwrap().to_path_buf();
            if let Some(reply) = reply {
                socket.send_to(&reply, &peer).unwrap();
            }
            (buffer[..length].to_vec(), peer)
        })
    }

    fn silent(socket: &UnixDatagram) -> bool {
        socket.set_nonblocking(true).unwrap();
        socket
            .recv(&mut [0; 1024])
            .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
    }

    #[test]
    fn returns_raw_reply_and_removes_client() {
        let fixture = Fixture::new("raw");
        let server = serve(fixture.bind(), Some(b"PONG\n".to_vec()));
        let mut wpa = fixture.wpa();
        assert_eq!(wpa.request(b"PING").unwrap(), b"PONG\n");
        let (command, peer) = server.join().unwrap();
        assert_eq!(command, b"PING");
        assert!(peer.starts_with(&fixture.dir));
        assert!(fixture.entries().is_empty());
    }

    #[test]
    fn uses_fresh_client_per_command() {
        let fixture = Fixture::new("fresh");
        let socket = fixture.bind();
        let mut wpa = fixture.wpa();
        let server = thread::spawn(move || {
            let mut peers = Vec::new();
            let mut buffer = [0; 64];
            for reply in [&b"ONE\n"[..], b"TWO\n"] {
                let (_, peer) = socket.recv_from(&mut buffer).unwrap();
                let peer = peer.as_pathname().unwrap().to_path_buf();
                socket.send_to(reply, &peer).unwrap();
                peers.push(peer);
            }
            peers
        });
        assert_eq!(wpa.request(b"FIRST").unwrap(), b"ONE\n");
        assert_eq!(wpa.request(b"SECOND").unwrap(), b"TWO\n");
        let peers = server.join().unwrap();
        assert_ne!(peers[0], peers[1]);
        assert!(fixture.entries().is_empty());
    }

    #[test]
    fn times_out_without_reply_and_ignores_late_reply() {
        let fixture = Fixture::new("stale");
        let socket = fixture.bind();
        let mut wpa = fixture.wpa();
        let (done, wait) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut buffer = [0; 64];
            let (_, first) = socket.recv_from(&mut buffer).unwrap();
            let first = first.as_pathname().unwrap().to_path_buf();
            wait.recv().unwrap();
            assert!(socket.send_to(b"LATE\n", &first).is_err());
            let (_, second) = socket.recv_from(&mut buffer).unwrap();
            socket
                .send_to(b"FRESH\n", second.as_pathname().unwrap())
                .unwrap();
        });
        let start = Instant::now();
        let error = wpa.request(b"STATUS").unwrap_err();
        let elapsed = start.elapsed();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(elapsed >= Duration::from_millis(150));
        assert!(elapsed < Duration::from_secs(1));
        assert!(fixture.entries().is_empty());
        done.send(()).unwrap();
        assert_eq!(wpa.request(b"STATUS").unwrap(), b"FRESH\n");
        server.join().unwrap();
        assert!(fixture.entries().is_empty());
    }

    #[test]
    fn refuses_replaced_server() {
        let fixture = Fixture::new("replaced");
        let original = fixture.bind();
        let mut wpa = fixture.wpa();
        let staged = fixture.root.join("staged");
        let replacement = Fixture::bind_at(&staged);
        fs::rename(&staged, &fixture.server).unwrap();
        let error = wpa.request(b"PING").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(silent(&replacement));
        assert!(silent(&original));
        assert!(fixture.entries().is_empty());
    }

    #[test]
    fn rejects_empty_and_oversized_replies() {
        for (name, size, accepted) in [
            ("reply-empty", 0, false),
            ("reply-largest", REPLY_LIMIT - 1, true),
            ("reply-limit", REPLY_LIMIT, false),
            ("reply-over", REPLY_LIMIT + 904, false),
        ] {
            let fixture = Fixture::new(name);
            let server = serve(fixture.bind(), Some(vec![b'x'; size]));
            let result = fixture.wpa().request(b"STATUS");
            server.join().unwrap();
            if accepted {
                assert_eq!(result.unwrap(), vec![b'x'; size]);
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
            assert!(fixture.entries().is_empty());
        }
    }

    #[test]
    fn rejects_invalid_commands_without_sending() {
        let fixture = Fixture::new("commands");
        let server = fixture.bind();
        let mut wpa = fixture.wpa();
        let long = vec![b'A'; COMMAND_LIMIT + 1];
        for command in [
            &b""[..],
            long.as_slice(),
            b"PI\0NG",
            b"PING\n",
            b"PING\r",
            b"\n",
        ] {
            let error = wpa.request(command).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        assert!(silent(&server));
        assert!(fixture.entries().is_empty());
    }

    #[test]
    fn accepts_longest_command() {
        let fixture = Fixture::new("longest");
        let server = serve(fixture.bind(), Some(b"OK\n".to_vec()));
        let command = vec![b'A'; COMMAND_LIMIT];
        assert_eq!(fixture.wpa().request(&command).unwrap(), b"OK\n");
        assert_eq!(server.join().unwrap().0, command);
    }

    #[test]
    fn cleans_up_when_server_is_gone() {
        let fixture = Fixture::new("gone");
        drop(fixture.bind());
        let mut wpa = fixture.wpa();
        assert!(wpa.request(b"PING").is_err());
        assert!(fixture.entries().is_empty());
    }

    #[test]
    fn keeps_unknown_entries() {
        let fixture = Fixture::new("unknown");
        File::create(fixture.dir.join("unknown")).unwrap();
        let foreign = Fixture::bind_at(&fixture.dir.join("foreign"));
        let server = serve(fixture.bind(), Some(b"PONG\n".to_vec()));
        assert_eq!(fixture.wpa().request(b"PING").unwrap(), b"PONG\n");
        server.join().unwrap();
        assert_eq!(fixture.entries(), ["foreign", "unknown"]);
        drop(foreign);
    }

    #[test]
    fn rejects_unsafe_paths() {
        let fixture = Fixture::new("unsafe");
        let _server = fixture.bind();
        fs::set_permissions(&fixture.dir, Permissions::from_mode(0o755)).unwrap();
        let error = Wpa::connect(&fixture.dir, &fixture.server).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        fs::set_permissions(&fixture.dir, Permissions::from_mode(0o700)).unwrap();
        let link = fixture.root.join("link");
        symlink(&fixture.dir, &link).unwrap();
        let error = Wpa::connect(&link, &fixture.server).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let file = fixture.root.join("file");
        File::create(&file).unwrap();
        let error = Wpa::connect(&fixture.dir, &file).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(Wpa::connect(&fixture.dir, &fixture.root.join("missing")).is_err());
    }

    #[test]
    fn refuses_directory_that_became_public() {
        let fixture = Fixture::new("public");
        let server = fixture.bind();
        let mut wpa = fixture.wpa();
        fs::set_permissions(&fixture.dir, Permissions::from_mode(0o755)).unwrap();
        let error = wpa.request(b"PING").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(silent(&server));
        assert!(fixture.entries().is_empty());
    }
}
