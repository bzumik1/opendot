use std::fs::File;
use std::io::{self, BufReader, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::FileTypeExt;
use std::time::{Duration, Instant};

struct Input {
    file: File,
    deadline: Instant,
}

impl Input {
    fn open(file: File, deadline: Instant) -> io::Result<Self> {
        let kind = file.metadata()?.file_type();
        if !kind.is_fifo() && !kind.is_socket() {
            return Err(io::Error::other("expected a pipe or socket on stdin"));
        }
        Ok(Self { file, deadline })
    }
}

impl Read for Input {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        let timeout = remaining.as_millis().min(30000) as i32;
        if timeout == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        crate::sys::wait_readable(&self.file, timeout)?;
        self.file.read(data)
    }
}

pub fn install_stdin() -> io::Result<impl io::BufRead> {
    let file = io::stdin().as_fd().try_clone_to_owned()?.into();
    Ok(BufReader::new(Input::open(
        file,
        Instant::now() + Duration::from_secs(600),
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    #[test]
    fn stalled_input_is_distinct_from_eof() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        let file = File::from(OwnedFd::from(reader));
        let mut input = Input::open(file, Instant::now() + Duration::from_millis(50)).unwrap();
        let mut buf = [0; 8];
        assert_eq!(
            input.read(&mut buf).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        writer.write_all(b"abc").unwrap();
        drop(writer);
        input.deadline = Instant::now();
        assert_eq!(
            input.read(&mut buf).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        input.deadline = Instant::now() + Duration::from_secs(1);
        input.read_exact(&mut buf[..3]).unwrap();
        assert_eq!(&buf[..3], b"abc");
        assert_eq!(input.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn refuses_regular_files() {
        assert!(Input::open(File::open("Cargo.toml").unwrap(), Instant::now()).is_err());
    }
}
