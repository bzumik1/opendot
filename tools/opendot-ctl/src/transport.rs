// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::read_limited;
use std::{
    fs::File,
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub const PROBE: &str = include_str!("probe.sh");
pub const START: &str = "opendot-report 1";
pub const END: &str = "end opendot-report";
pub const LIMIT: u64 = 256 << 10;

const PATIENCE: Duration = Duration::from_secs(20);
const SSH_PATIENCE: Duration = Duration::from_secs(60);
const HEREDOC: &str = "OPENDOT_PROBE";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Stdin,
    File(String),
    Http(Url),
    Serial(String),
    Ssh(String),
}

impl Source {
    pub fn name(&self) -> &'static str {
        match self {
            Source::Stdin => "stdin",
            Source::File(_) => "file",
            Source::Http(_) => "http",
            Source::Serial(_) => "serial",
            Source::Ssh(_) => "ssh",
        }
    }
}

pub trait Connector {
    fn fetch(&self, source: &Source, stdin: &mut dyn Read) -> io::Result<Vec<u8>>;
}

pub struct Real;

impl Connector for Real {
    fn fetch(&self, source: &Source, stdin: &mut dyn Read) -> io::Result<Vec<u8>> {
        match source {
            Source::Stdin => read_limited(stdin, LIMIT),
            Source::File(path) => read_limited(File::open(path)?, LIMIT),
            Source::Http(url) => http(url),
            Source::Serial(path) => serial_talk(&mut open_serial(path)?, Instant::now() + PATIENCE),
            Source::Ssh(target) => ssh(target),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(text: &str) -> Result<Url, String> {
    let rest = text
        .strip_prefix("http://")
        .ok_or("only http:// URLs are supported")?;
    if text.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
        return Err("the URL contains a space or a special character".into());
    }
    let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(at);
    let path = path.split('#').next().unwrap_or_default();
    if authority.contains('@') {
        return Err("a user name or password in the URL is not supported".into());
    }
    let colon = match authority.rfind(':') {
        Some(at) if !authority.ends_with(']') => Some(at),
        _ => None,
    };
    let (host, port) = match colon {
        Some(at) => {
            let port = authority[at + 1..]
                .parse()
                .ok()
                .filter(|p| *p != 0)
                .ok_or("the URL has a bad port")?;
            (&authority[..at], port)
        }
        None => (authority, 80),
    };
    if host.is_empty() {
        return Err("the URL has no host".into());
    }
    Ok(Url {
        host: host.into(),
        port,
        path: if path.starts_with('/') {
            path.into()
        } else {
            format!("/{path}")
        },
    })
}

fn http(url: &Url) -> io::Result<Vec<u8>> {
    let host = url.host.trim_start_matches('[').trim_end_matches(']');
    let deadline = Instant::now() + PATIENCE;
    let mut last = io::Error::other("the host name has no address");
    for address in (host, url.port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
            Ok(mut stream) => {
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                return http_talk(&mut stream, url, deadline);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub fn http_talk(
    stream: &mut (impl Read + Write),
    url: &Url,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    write!(
        stream,
        "GET {} HTTP/1.0\r\nHost: {}:{}\r\nAccept: text/plain\r\nConnection: close\r\n\r\n",
        url.path, url.host, url.port
    )?;
    stream.flush()?;
    let mut all = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        if Instant::now() > deadline {
            return Err(io::Error::other("the server took too long"));
        }
        let n = stream.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        all.extend_from_slice(&buffer[..n]);
        if all.len() as u64 > LIMIT {
            return Err(io::Error::other("the answer is too long"));
        }
    }
    let at = all
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| io::Error::other("the answer is not HTTP"))?;
    let head = String::from_utf8_lossy(&all[..at]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or_default();
    let mut words = status.split(' ');
    if !words.next().is_some_and(|v| v.starts_with("HTTP/1.")) {
        return Err(io::Error::other("the answer is not HTTP"));
    }
    if words.next() != Some("200") {
        return Err(io::Error::other(format!("the server answered: {status}")));
    }
    let body = all.split_off(at + 4);
    for line in lines {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(io::Error::other("the server uses a transfer encoding"));
        }
        if name.eq_ignore_ascii_case("content-length")
            && value.parse().ok() != Some(body.len() as u64)
        {
            return Err(io::Error::other("the answer was cut off"));
        }
    }
    Ok(body)
}

pub fn ssh_target(target: &str) -> bool {
    !target.is_empty()
        && !target.starts_with('-')
        && target.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn ssh(target: &str) -> io::Result<Vec<u8>> {
    let mut command = Command::new("ssh");
    command.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=3",
        "--",
        target,
        "sh -s",
    ]);
    converse(command, SSH_PATIENCE)
}

fn converse(mut command: Command, patience: Duration) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + patience;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| io::Error::other(format!("cannot start ssh: {e}")))?;
    let (input, output) = (child.stdin.take(), child.stdout.take());
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let sent = input.map_or(Ok(()), |mut input| input.write_all(PROBE.as_bytes()));
        let read = output.map_or(Ok(Vec::new()), |out| read_limited(out, LIMIT));
        let _ = send.send((sent, read));
    });
    let talk = receive.recv_timeout(patience);
    let too_long = matches!(&talk, Ok((_, Err(_))));
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if talk.is_err() || too_long || Instant::now() > deadline {
            let _ = child.kill();
            child.wait()?;
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let (sent, read) = talk.map_err(|_| {
        io::Error::other(format!(
            "no complete answer within {} s",
            patience.as_secs()
        ))
    })?;
    let read = read?;
    match status {
        Some(status) if status.success() => sent.map(|()| read),
        Some(status) => Err(io::Error::other(format!(
            "ssh failed ({status}); its own message is above"
        ))),
        None => Err(io::Error::other(format!(
            "ssh did not end within {} s",
            patience.as_secs()
        ))),
    }
}

#[cfg(unix)]
fn open_serial(path: &str) -> io::Result<File> {
    use std::os::unix::fs::FileTypeExt;
    if !std::fs::metadata(path)?.file_type().is_char_device() {
        return Err(io::Error::other("this is not a serial port"));
    }
    let device_flag = if cfg!(target_os = "linux") {
        "-F"
    } else {
        "-f"
    };
    let status = Command::new("stty")
        .args([device_flag, path])
        .args("115200 raw -echo clocal min 0 time 2".split(' '))
        .status()
        .map_err(|e| io::Error::other(format!("cannot start stty: {e}")))?;
    if !status.success() {
        return Err(io::Error::other("stty could not set up the port"));
    }
    File::options().read(true).write(true).open(path)
}

#[cfg(not(unix))]
fn open_serial(_: &str) -> io::Result<File> {
    Err(io::Error::other(
        "this system is not supported for --serial; run the script of --print-probe in a terminal program and use --file",
    ))
}

pub fn serial_script() -> String {
    format!(
        "\nstty -echo 2> /dev/null; sh << '{HEREDOC}'; stty echo 2> /dev/null\n{PROBE}{HEREDOC}\n"
    )
}

pub fn serial_talk(port: &mut (impl Read + Write), deadline: Instant) -> io::Result<Vec<u8>> {
    let mut all = Vec::new();
    let mut buffer = [0; 1024];
    let mut listen = |port: &mut dyn Read, all: &mut Vec<u8>| -> io::Result<usize> {
        let n = match port.read(&mut buffer) {
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                0
            }
            Err(e) => return Err(e),
        };
        all.extend_from_slice(&buffer[..n]);
        if all.len() as u64 > LIMIT {
            return Err(io::Error::other("the port sends too much"));
        }
        Ok(n)
    };
    for line in serial_script().split_inclusive('\n') {
        port.write_all(line.as_bytes())?;
        port.flush()?;
        listen(port, &mut all)?;
    }
    while extract(&all).is_none() {
        if Instant::now() > deadline {
            return Err(io::Error::other(
                "no report arrived; is a shell waiting on this port, and is no other program using it?",
            ));
        }
        if listen(port, &mut all)? == 0 {
            thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(all)
}

pub fn extract(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<_> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let end = lines.iter().rposition(|l| *l == END)?;
    let start = lines[..end].iter().rposition(|l| *l == START)?;
    Some(lines[start + 1..end].join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Mock {
        input: VecDeque<Vec<u8>>,
        sent: Vec<u8>,
    }

    impl Mock {
        fn new(chunks: &[&str]) -> Self {
            Self {
                input: chunks.iter().map(|c| c.as_bytes().to_vec()).collect(),
                sent: Vec::new(),
            }
        }
    }

    impl Read for Mock {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let Some(chunk) = self.input.pop_front() else {
                return Ok(0);
            };
            buffer[..chunk.len()].copy_from_slice(&chunk);
            Ok(chunk.len())
        }
    }

    impl Write for Mock {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.sent.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_millis(100)
    }

    #[test]
    fn urls() {
        let url = |host: &str, port, path: &str| {
            Ok(Url {
                host: host.into(),
                port,
                path: path.into(),
            })
        };
        assert_eq!(parse_url("http://lab.test"), url("lab.test", 80, "/"));
        assert_eq!(
            parse_url("http://lab.test:81/a?b#c"),
            url("lab.test", 81, "/a?b")
        );
        assert_eq!(parse_url("http://[::1]"), url("[::1]", 80, "/"));
        assert_eq!(parse_url("http://[::1]:8080/x"), url("[::1]", 8080, "/x"));
        for bad in [
            "https://lab.test",
            "lab.test",
            "http://",
            "http://u:p@lab.test/",
            "http://lab.test:0",
            "http://lab.test:x",
            "http://lab.test/a b",
            "http://lab.test/\r\nX: y",
        ] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn http_answers() {
        let url = parse_url("http://lab.test/report").unwrap();
        let talk = |answer: &str| {
            let mut mock = Mock::new(&[answer]);
            let result = http_talk(&mut mock, &url, soon());
            assert!(
                mock.sent
                    .starts_with(b"GET /report HTTP/1.0\r\nHost: lab.test:80\r\n")
            );
            result
        };
        let good = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi";
        assert_eq!(talk(good).unwrap(), b"hi");
        assert_eq!(talk("HTTP/1.0 200 OK\r\n\r\nhi").unwrap(), b"hi");
        for bad in [
            "HTTP/1.1 302 Found\r\nLocation: http://other.test/\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nhi",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            "SSH-2.0-x\r\n\r\n",
            "HTTP/1.1 200 OK\r\n",
            "",
        ] {
            assert!(talk(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn serial_ignores_the_echoed_script() {
        let mut mock = Mock::new(&[
            "# sh << 'OPENDOT_PROBE'\r\n> echo opendot-report 1\r\n",
            "> echo end opendot-report\r\n",
            "> \r\nopendot-report 1\r\nkernel 6.1",
            "2\r\nend opendot-",
            "report\r\n# ",
        ]);
        let all = serial_talk(&mut mock, soon()).unwrap();
        assert_eq!(extract(&all).as_deref(), Some("kernel 6.12"));
        assert_eq!(mock.sent, serial_script().as_bytes());
    }

    #[test]
    fn a_silent_port_ends_in_an_error() {
        let error = serial_talk(&mut Mock::new(&[]), soon()).unwrap_err();
        assert!(error.to_string().contains("no report arrived"));
    }

    #[test]
    fn the_probe_survives_a_serial_shell() {
        for line in serial_script().lines() {
            assert!(line.len() < 500, "{line}");
            assert!(!line.contains('\t'), "{line}");
            assert!(line != START && line != END && line.is_ascii());
        }
        assert_eq!(serial_script().matches(HEREDOC).count(), 2);
    }

    #[test]
    fn the_probe_only_reads() {
        let quiet = PROBE.replace("> /dev/null", "").replace("2>&1", "");
        assert!(!quiet.contains('>'), "{quiet}");
        for word in [
            "reboot", "mount", "dd ", "tee", "rm ", "mv ", "ubi", "cat /etc",
        ] {
            let quiet = quiet.replace("/sys/class/ubi/opendot_guard", "");
            assert!(!quiet.contains(word), "{word}");
        }
    }

    #[test]
    fn takes_the_last_complete_report() {
        let text = "opendot-report 1\na 1\nopendot-report 1\na 2\nend opendot-report\nx";
        assert_eq!(extract(text.as_bytes()).as_deref(), Some("a 2"));
        assert_eq!(extract(b"opendot-report 1\na 1\n"), None);
        assert_eq!(extract(b"end opendot-report\nopendot-report 1\n"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_hanging_ssh_is_stopped() {
        for script in ["exec sleep 30", "exec >&-; exec sleep 30"] {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            let start = Instant::now();
            let error = converse(command, Duration::from_millis(300)).unwrap_err();
            assert!(error.to_string().contains("within"), "{error}");
            assert!(start.elapsed() < Duration::from_secs(10));
        }
    }

    #[test]
    fn ssh_targets() {
        assert!(ssh_target("root@lab.test"));
        for bad in ["", "-oProxyCommand=x", "a b", "a\nb"] {
            assert!(!ssh_target(bad), "{bad:?}");
        }
    }
}
