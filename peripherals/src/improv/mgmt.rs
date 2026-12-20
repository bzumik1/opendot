use std::{
    ffi::{c_int, c_short, c_ulong},
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

const AF_BLUETOOTH: c_int = 31;
const SOCK_RAW: c_int = 3;
const SOCK_NONBLOCK: c_int = 0o4000;
const SOCK_CLOEXEC: c_int = 0o2000000;
const BTPROTO_HCI: c_int = 1;
const HCI_DEV_NONE: u16 = 0xffff;
const HCI_CHANNEL_CONTROL: u16 = 3;
const MSG_DONTWAIT: c_int = 0x40;
const MSG_NOSIGNAL: c_int = 0x4000;
const POLLIN: c_short = 0x1;
const POLLOUT: c_short = 0x4;

const HEADER_LEN: usize = 6;
const STATUS_LEN: usize = 3;
const MAX_COMMAND_LEN: usize = 1028;
const MAX_FRAME_LEN: usize = HEADER_LEN + u16::MAX as usize;
const EVENT_CMD_COMPLETE: u16 = 0x0001;
const EVENT_CMD_STATUS: u16 = 0x0002;
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

#[repr(C)]
struct SockaddrHci {
    family: u16,
    device: u16,
    channel: u16,
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

mod sys {
    use super::PollFd;
    use std::ffi::{c_int, c_ulong};

    unsafe extern "C" {
        pub fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
        pub fn bind(fd: c_int, address: *const std::ffi::c_void, len: u32) -> c_int;
        pub fn send(fd: c_int, data: *const u8, len: usize, flags: c_int) -> isize;
        pub fn recv(fd: c_int, data: *mut u8, len: usize, flags: c_int) -> isize;
        pub fn poll(fds: *mut PollFd, count: c_ulong, timeout: c_int) -> c_int;
    }
}

fn check(result: c_int) -> io::Result<c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn malformed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "malformed mgmt frame")
}

fn status_error(status: u8) -> io::Error {
    let kind = match status {
        0x01 | 0x0c => io::ErrorKind::Unsupported,
        0x08 => io::ErrorKind::TimedOut,
        0x0a => io::ErrorKind::ResourceBusy,
        0x0d => io::ErrorKind::InvalidInput,
        0x11 => io::ErrorKind::NotFound,
        0x14 => io::ErrorKind::PermissionDenied,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, format!("mgmt status {status:#04x}"))
}

fn encode(index: u16, opcode: u16, payload: &[u8]) -> io::Result<Vec<u8>> {
    let len = HEADER_LEN + payload.len();
    if len > MAX_COMMAND_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mgmt command too long",
        ));
    }
    let mut frame = Vec::with_capacity(len);
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&index.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    frame.extend_from_slice(payload);
    Ok(frame)
}

#[cfg_attr(test, derive(Debug))]
struct Frame<'a> {
    code: u16,
    index: u16,
    params: &'a [u8],
}

fn parse(frame: &[u8]) -> io::Result<Frame<'_>> {
    let Some((
        &[
            code_low,
            code_high,
            index_low,
            index_high,
            len_low,
            len_high,
        ],
        params,
    )) = frame.split_first_chunk::<HEADER_LEN>()
    else {
        return Err(malformed());
    };
    if params.len() != usize::from(u16::from_le_bytes([len_low, len_high])) {
        return Err(malformed());
    }
    Ok(Frame {
        code: u16::from_le_bytes([code_low, code_high]),
        index: u16::from_le_bytes([index_low, index_high]),
        params,
    })
}

fn reply(index: u16, opcode: u16, frame: &[u8]) -> io::Result<Option<Vec<u8>>> {
    let event = parse(frame)?;
    if event.index != index || !matches!(event.code, EVENT_CMD_COMPLETE | EVENT_CMD_STATUS) {
        return Ok(None);
    }
    let Some((&[opcode_low, opcode_high, status], data)) =
        event.params.split_first_chunk::<STATUS_LEN>()
    else {
        return Err(malformed());
    };
    if u16::from_le_bytes([opcode_low, opcode_high]) != opcode {
        return Ok(None);
    }
    match (event.code, status, data.is_empty()) {
        (EVENT_CMD_COMPLETE, 0, _) => Ok(Some(data.to_vec())),
        (EVENT_CMD_STATUS, 0, _) | (EVENT_CMD_STATUS, _, false) => Err(malformed()),
        (_, status, _) => Err(status_error(status)),
    }
}

pub(super) struct Control(OwnedFd);

impl Control {
    pub(super) fn open() -> io::Result<Self> {
        let fd = check(unsafe {
            sys::socket(
                AF_BLUETOOTH,
                SOCK_RAW | SOCK_NONBLOCK | SOCK_CLOEXEC,
                BTPROTO_HCI,
            )
        })?;
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let address = SockaddrHci {
            family: AF_BLUETOOTH as u16,
            device: HCI_DEV_NONE,
            channel: HCI_CHANNEL_CONTROL,
        };
        check(unsafe {
            sys::bind(
                fd.as_raw_fd(),
                std::ptr::from_ref(&address).cast(),
                size_of::<SockaddrHci>() as u32,
            )
        })?;
        Ok(Self(fd))
    }

    pub(super) fn command(
        &mut self,
        index: u16,
        opcode: u16,
        payload: &[u8],
    ) -> io::Result<Vec<u8>> {
        self.exchange(index, opcode, payload, REPLY_TIMEOUT)
    }

    fn exchange(
        &mut self,
        index: u16,
        opcode: u16,
        payload: &[u8],
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let frame = encode(index, opcode, payload)?;
        let deadline = Instant::now() + timeout;
        self.wait(POLLOUT, deadline)?;
        self.transmit(&frame)?;
        let mut buffer = vec![0; MAX_FRAME_LEN + 1];
        loop {
            self.wait(POLLIN, deadline)?;
            let Some(len) = self.receive(&mut buffer)? else {
                continue;
            };
            if let Some(data) = reply(index, opcode, &buffer[..len])? {
                return Ok(data);
            }
        }
    }

    fn wait(&self, events: c_short, deadline: Instant) -> io::Result<()> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "mgmt reply timed out",
                ));
            }
            let timeout =
                c_int::try_from(remaining.as_micros().div_ceil(1000)).unwrap_or(c_int::MAX);
            let mut fd = PollFd {
                fd: self.0.as_raw_fd(),
                events,
                revents: 0,
            };
            match unsafe { sys::poll(&mut fd, 1 as c_ulong, timeout) } {
                -1 => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
                0 => {}
                _ if fd.revents & events != 0 => return Ok(()),
                _ => return Err(io::ErrorKind::ConnectionAborted.into()),
            }
        }
    }

    fn transmit(&self, frame: &[u8]) -> io::Result<()> {
        let n = unsafe {
            sys::send(
                self.0.as_raw_fd(),
                frame.as_ptr(),
                frame.len(),
                MSG_DONTWAIT | MSG_NOSIGNAL,
            )
        };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else if n as usize != frame.len() {
            Err(io::ErrorKind::WriteZero.into())
        } else {
            Ok(())
        }
    }

    fn receive(&self, buffer: &mut [u8]) -> io::Result<Option<usize>> {
        let n = unsafe {
            sys::recv(
                self.0.as_raw_fd(),
                buffer.as_mut_ptr(),
                buffer.len(),
                MSG_DONTWAIT,
            )
        };
        if n < 0 {
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(None),
                _ => Err(error),
            };
        }
        match n as usize {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            len => Ok(Some(len)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};

    const AF_UNIX: c_int = 1;
    const SOCK_SEQPACKET: c_int = 5;
    const INDEX: u16 = 0;
    const OPCODE: u16 = 0x0004;

    unsafe extern "C" {
        fn socketpair(domain: c_int, kind: c_int, protocol: c_int, fds: *mut c_int) -> c_int;
    }

    fn pair() -> (Control, OwnedFd) {
        let mut fds = [0; 2];
        check(unsafe {
            socketpair(
                AF_UNIX,
                SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC,
                0,
                fds.as_mut_ptr(),
            )
        })
        .unwrap();
        unsafe {
            (
                Control(OwnedFd::from_raw_fd(fds[0])),
                OwnedFd::from_raw_fd(fds[1]),
            )
        }
    }

    fn push(peer: &OwnedFd, bytes: &[u8]) -> io::Result<()> {
        let n = unsafe { sys::send(peer.as_raw_fd(), bytes.as_ptr(), bytes.len(), MSG_NOSIGNAL) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            assert_eq!(n as usize, bytes.len());
            Ok(())
        }
    }

    fn pull(peer: &OwnedFd) -> Vec<u8> {
        let mut buffer = vec![0; MAX_FRAME_LEN + 1];
        let n = unsafe {
            sys::recv(
                peer.as_raw_fd(),
                buffer.as_mut_ptr(),
                buffer.len(),
                MSG_DONTWAIT,
            )
        };
        assert!(n >= 0, "{}", io::Error::last_os_error());
        buffer.truncate(n as usize);
        buffer
    }

    fn event(code: u16, index: u16, params: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&code.to_le_bytes());
        frame.extend_from_slice(&index.to_le_bytes());
        frame.extend_from_slice(&(params.len() as u16).to_le_bytes());
        frame.extend_from_slice(params);
        frame
    }

    fn complete(index: u16, opcode: u16, status: u8, data: &[u8]) -> Vec<u8> {
        let mut params = opcode.to_le_bytes().to_vec();
        params.push(status);
        params.extend_from_slice(data);
        event(EVENT_CMD_COMPLETE, index, &params)
    }

    fn status(index: u16, opcode: u16, status: u8) -> Vec<u8> {
        let mut params = opcode.to_le_bytes().to_vec();
        params.push(status);
        event(EVENT_CMD_STATUS, index, &params)
    }

    #[test]
    fn encodes_header_little_endian() {
        assert_eq!(
            encode(0x0102, 0x0304, &[0xaa, 0xbb]).unwrap(),
            [0x04, 0x03, 0x02, 0x01, 0x02, 0x00, 0xaa, 0xbb]
        );
        assert_eq!(
            encode(HCI_DEV_NONE, 0x0001, &[]).unwrap(),
            [0x01, 0x00, 0xff, 0xff, 0x00, 0x00]
        );
    }

    #[test]
    fn rejects_oversize_command() {
        let limit = MAX_COMMAND_LEN - HEADER_LEN;
        assert_eq!(
            encode(INDEX, OPCODE, &vec![0; limit]).unwrap().len(),
            MAX_COMMAND_LEN
        );
        let error = encode(INDEX, OPCODE, &vec![0; limit + 1]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn parses_exact_frames_only() {
        let frame = event(0x0006, 0x0001, &[1, 2, 3]);
        let parsed = parse(&frame).unwrap();
        assert_eq!(
            (parsed.code, parsed.index, parsed.params),
            (0x0006, 0x0001, &[1, 2, 3][..])
        );
        assert_eq!(
            parse(&frame[..5]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            parse(&frame[..8]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut long = frame.clone();
        long.push(4);
        assert_eq!(parse(&long).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(parse(&[]).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let mut oversize = event(0x0006, 0, &vec![0; u16::MAX as usize]);
        assert!(parse(&oversize).is_ok());
        oversize.push(0);
        assert_eq!(
            parse(&oversize).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn accepts_matching_complete() {
        assert_eq!(
            reply(INDEX, OPCODE, &complete(INDEX, OPCODE, 0, &[9, 8])).unwrap(),
            Some(vec![9, 8])
        );
        assert_eq!(
            reply(INDEX, OPCODE, &complete(INDEX, OPCODE, 0, &[])).unwrap(),
            Some(Vec::new())
        );
    }

    #[test]
    fn ignores_unrelated_events() {
        assert_eq!(
            reply(INDEX, OPCODE, &complete(1, OPCODE, 0, &[])).unwrap(),
            None
        );
        assert_eq!(
            reply(INDEX, OPCODE, &complete(INDEX, 0x0005, 0, &[])).unwrap(),
            None
        );
        assert_eq!(
            reply(INDEX, OPCODE, &status(INDEX, 0x0005, 0x0d)).unwrap(),
            None
        );
        assert_eq!(
            reply(INDEX, OPCODE, &status(1, OPCODE, 0x0d)).unwrap(),
            None
        );
        assert_eq!(
            reply(INDEX, OPCODE, &event(0x0006, INDEX, &[0x04, 0x00, 0x00])).unwrap(),
            None
        );
        assert_eq!(reply(INDEX, OPCODE, &event(0x0012, 1, &[])).unwrap(), None);
    }

    #[test]
    fn maps_nonzero_status_to_error() {
        let cases = [
            (0x01, io::ErrorKind::Unsupported),
            (0x03, io::ErrorKind::Other),
            (0x08, io::ErrorKind::TimedOut),
            (0x0a, io::ErrorKind::ResourceBusy),
            (0x0c, io::ErrorKind::Unsupported),
            (0x0d, io::ErrorKind::InvalidInput),
            (0x11, io::ErrorKind::NotFound),
            (0x14, io::ErrorKind::PermissionDenied),
        ];
        for (code, kind) in cases {
            let error = reply(INDEX, OPCODE, &status(INDEX, OPCODE, code)).unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(error.to_string(), format!("mgmt status {code:#04x}"));
            let error = reply(INDEX, OPCODE, &complete(INDEX, OPCODE, code, &[1])).unwrap_err();
            assert_eq!(error.kind(), kind);
        }
    }

    #[test]
    fn rejects_malformed_replies() {
        let invalid = |frame: Vec<u8>| reply(INDEX, OPCODE, &frame).unwrap_err().kind();
        assert_eq!(
            invalid(status(INDEX, OPCODE, 0)),
            io::ErrorKind::InvalidData
        );
        let mut extra = status(INDEX, OPCODE, 0x0d);
        extra[4] += 1;
        extra.push(0);
        assert_eq!(invalid(extra), io::ErrorKind::InvalidData);
        assert_eq!(
            invalid(event(EVENT_CMD_COMPLETE, INDEX, &[0x04, 0x00])),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            invalid(event(EVENT_CMD_STATUS, INDEX, &[])),
            io::ErrorKind::InvalidData
        );
        let mut truncated = complete(INDEX, OPCODE, 0, &[1, 2]);
        truncated.pop();
        assert_eq!(invalid(truncated), io::ErrorKind::InvalidData);
    }

    #[test]
    fn exchanges_one_command_past_unrelated_events() {
        let (mut control, peer) = pair();
        push(&peer, &event(0x0006, INDEX, &[0x01, 0x00, 0x00, 0x00])).unwrap();
        push(&peer, &complete(INDEX, 0x0005, 0, &[7])).unwrap();
        push(&peer, &complete(INDEX, OPCODE, 0, &[1, 2, 3])).unwrap();
        let data = control
            .exchange(INDEX, OPCODE, &[0x01], Duration::from_millis(500))
            .unwrap();
        assert_eq!(data, [1, 2, 3]);
        assert_eq!(pull(&peer), encode(INDEX, OPCODE, &[0x01]).unwrap());
        assert_eq!(
            unsafe { sys::recv(peer.as_raw_fd(), [0u8; 1].as_mut_ptr(), 1, MSG_DONTWAIT) },
            -1
        );
    }

    #[test]
    fn reports_status_reply() {
        let (mut control, peer) = pair();
        push(&peer, &status(INDEX, OPCODE, 0x0a)).unwrap();
        let error = control
            .exchange(INDEX, OPCODE, &[], Duration::from_millis(500))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
    }

    #[test]
    fn times_out_without_reply() {
        let (mut control, peer) = pair();
        let start = Instant::now();
        let error = control
            .exchange(INDEX, OPCODE, &[], Duration::from_millis(100))
            .unwrap_err();
        let elapsed = start.elapsed();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(elapsed >= Duration::from_millis(100));
        assert!(elapsed < Duration::from_secs(1));
        assert_eq!(pull(&peer).len(), HEADER_LEN);
    }

    #[test]
    fn times_out_despite_continuous_unrelated_events() {
        let (mut control, peer) = pair();
        let (stop, stopped) = mpsc::channel::<()>();
        let noise = thread::spawn(move || {
            let frame = event(0x0006, INDEX, &[0x01, 0x00, 0x00, 0x00]);
            while stopped.try_recv().is_err() {
                match push(&peer, &frame) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        let start = Instant::now();
        let error = control
            .exchange(INDEX, OPCODE, &[], Duration::from_millis(200))
            .unwrap_err();
        let elapsed = start.elapsed();
        stop.send(()).unwrap();
        noise.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(elapsed >= Duration::from_millis(200));
        assert!(elapsed < Duration::from_secs(1));
    }

    #[test]
    fn rejects_malformed_frame_on_the_wire() {
        let (mut control, peer) = pair();
        let mut frame = complete(INDEX, OPCODE, 0, &[1]);
        frame.push(0);
        push(&peer, &frame).unwrap();
        let error = control
            .exchange(INDEX, OPCODE, &[], Duration::from_millis(500))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_oversize_frame_on_the_wire() {
        let (mut control, peer) = pair();
        let mut frame = event(0x0006, INDEX, &vec![0; u16::MAX as usize]);
        frame.push(0);
        push(&peer, &frame).unwrap();
        let error = control
            .exchange(INDEX, OPCODE, &[], Duration::from_millis(500))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_oversize_command_without_transmitting() {
        let (mut control, peer) = pair();
        let error = control
            .exchange(
                INDEX,
                OPCODE,
                &vec![0; MAX_COMMAND_LEN],
                Duration::from_millis(100),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            unsafe { sys::recv(peer.as_raw_fd(), [0u8; 1].as_mut_ptr(), 1, MSG_DONTWAIT) },
            -1
        );
    }

    #[test]
    fn fails_when_peer_closes() {
        let (mut control, peer) = pair();
        drop(peer);
        let error = control
            .exchange(INDEX, OPCODE, &[], Duration::from_millis(500))
            .unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::TimedOut);
    }
}
