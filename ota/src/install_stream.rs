use crate::measure::Sources;
use bootctl::{
    install::{Install, READY},
    seq,
};
use std::io::{self, Read, Write};
use std::path::Path;

pub fn send(
    request: &Install,
    builds: &Path,
    input: impl Read,
    output: impl Write,
    finish: impl FnOnce() -> io::Result<()>,
) -> io::Result<u32> {
    Prepared::open(request, builds)?.send(input, output, finish)
}

pub struct Prepared {
    request: Install,
    sources: Sources,
}

pub struct Ready(Prepared);

impl Prepared {
    pub fn open(request: &Install, builds: &Path) -> io::Result<Self> {
        Install::read(&mut request.header().as_bytes())?;
        let sources = Sources::open(builds, &request.package)?;
        Ok(Self {
            request: *request,
            sources,
        })
    }

    pub fn send(
        self,
        mut input: impl Read,
        mut output: impl Write,
        finish: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<u32> {
        self.start(&mut input, &mut output)?
            .send(input, output, finish)
    }

    pub fn start(self, mut input: impl Read, mut output: impl Write) -> io::Result<Ready> {
        let header = self.request.header();
        output.write_all(header.as_bytes())?;
        output.flush()?;
        let mut ready = [0; READY.len()];
        input.read_exact(&mut ready)?;
        if ready != READY {
            return Err(io::Error::other("install peer is not ready"));
        }
        Ok(Ready(self))
    }
}

impl Ready {
    pub fn send(
        self,
        input: impl Read,
        mut output: impl Write,
        finish: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<u32> {
        let Self(Prepared {
            request,
            mut sources,
        }) = self;
        sources.send(&request.package, &mut output)?;
        output.flush()?;
        drop(output);
        finish()?;
        let next = seq::next(request.seq);
        let mut reply = Vec::new();
        let limit = request.receipt(u32::MAX).len() + 1;
        input.take(limit as u64).read_to_end(&mut reply)?;
        [next, seq::next(next)]
            .into_iter()
            .find(|&n| reply == request.receipt(n).as_bytes())
            .ok_or_else(|| io::Error::other("missing or inconsistent installation receipt"))
    }
}
