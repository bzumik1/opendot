use std::io;
use std::time::Duration;

pub(super) fn timed_input<T: Send + 'static>(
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
