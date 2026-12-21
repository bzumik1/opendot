use std::{
    mem,
    os::fd::RawFd,
    ptr,
    time::{Duration, Instant},
};

const FAILURE: &str = "Assist supervisor unavailable";

pub(in crate::live_voice) struct Channel {
    fd: RawFd,
    deadline: Instant,
    grant: Option<Instant>,
    requested: bool,
    pub(super) ready: bool,
}

impl Channel {
    pub(in crate::live_voice) fn inherited() -> Result<Self, String> {
        Self::validate(3, unsafe { libc::getppid() })
    }

    pub(super) fn validate(fd: RawFd, parent: libc::pid_t) -> Result<Self, String> {
        unsafe {
            let mut addr: libc::sockaddr_un = mem::zeroed();
            let mut len = mem::size_of_val(&addr) as libc::socklen_t;
            let mut kind: libc::c_int = 0;
            let mut size = mem::size_of_val(&kind) as libc::socklen_t;
            let mut peer: libc::ucred = mem::zeroed();
            let mut bytes = mem::size_of_val(&peer) as libc::socklen_t;
            if parent <= 0
                || libc::getpeername(fd, (&raw mut addr).cast(), &raw mut len) != 0
                || i32::from(addr.sun_family) != libc::AF_UNIX
                || libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_TYPE,
                    (&raw mut kind).cast(),
                    &raw mut size,
                ) != 0
                || kind != libc::SOCK_SEQPACKET
                || libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    (&raw mut peer).cast(),
                    &raw mut bytes,
                ) != 0
                || bytes as usize != mem::size_of_val(&peer)
                || peer.pid != parent
                || peer.uid != libc::geteuid()
                || libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) != 0
            {
                return Err(FAILURE.into());
            }
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) != 0 {
                return Err(FAILURE.into());
            }
        }
        let channel = Self {
            fd,
            deadline: Instant::now() + Duration::from_secs(60),
            grant: None,
            requested: false,
            ready: false,
        };
        channel.check()?;
        Ok(channel)
    }

    fn readable(&self, wait: i32) -> Result<bool, String> {
        let mut p = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN | libc::POLLRDHUP,
            revents: 0,
        };
        if unsafe { libc::poll(&raw mut p, 1, wait) } < 0
            || p.revents & !libc::POLLIN != 0
            || Instant::now() >= self.deadline
            || self.grant.is_some_and(|until| Instant::now() >= until)
        {
            return Err(FAILURE.into());
        }
        Ok(p.revents != 0)
    }

    pub(in crate::live_voice) fn check(&self) -> Result<(), String> {
        if self.readable(0)? {
            return Err(FAILURE.into());
        }
        Ok(())
    }

    fn send(&self, byte: u8) -> Result<(), String> {
        self.check()?;
        if unsafe {
            libc::send(
                self.fd,
                ptr::from_ref(&byte).cast(),
                1,
                libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT,
            )
        } != 1
        {
            return Err(FAILURE.into());
        }
        Ok(())
    }

    pub(super) fn request(&mut self) -> Result<(), String> {
        if self.requested {
            return Err(FAILURE.into());
        }
        self.requested = true;
        let now = Instant::now();
        self.send(b'A')?;
        self.deadline = now + Duration::from_secs(150);
        self.grant = Some(now + Duration::from_secs(2));
        Ok(())
    }

    pub(super) fn granted(&mut self) -> Result<bool, String> {
        if self.grant.is_none() {
            return Err(FAILURE.into());
        }
        if !self.readable(10)? {
            return Ok(false);
        }
        let mut byte = 0u8;
        unsafe {
            let mut iov = libc::iovec {
                iov_base: (&raw mut byte).cast(),
                iov_len: 1,
            };
            let mut msg: libc::msghdr = mem::zeroed();
            msg.msg_iov = &raw mut iov;
            msg.msg_iovlen = 1;
            if libc::recvmsg(
                self.fd,
                &raw mut msg,
                libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC,
            ) != 1
                || byte != b'R'
                || msg.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0
            {
                return Err(FAILURE.into());
            }
        }
        self.check()?;
        Ok(true)
    }

    pub(super) fn opened(&mut self) {
        self.grant = None;
    }

    pub(super) fn speak(&mut self) -> Result<(), String> {
        if self.ready || !self.requested || self.grant.is_some() {
            return Err(FAILURE.into());
        }
        self.ready = true;
        self.send(b'S')
    }
}
