use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::path::Path;
use std::thread::JoinHandle;

use otactl::approved::Package;
use otactl::measure::Sources;

use crate::spec::Spec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Ready,
    At(&'static str, u64),
    Written,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    NotReady,
    NotWritten,
    Interrupted(&'static str, u64),
    Damaged(&'static str, u64),
    Swapped,
    Short(u64),
    Long,
    SourceFlip(u64),
}

type Send = Box<dyn FnOnce(&mut Bent) -> io::Result<()> + std::marker::Send>;

pub struct Bent {
    to: PipeWriter,
    at: u64,
    end: u64,
    flip: Option<u64>,
}

impl Write for Bent {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut data = data.to_vec();
        let left = usize::try_from(self.end - self.at).map_or(data.len(), |n| n.min(data.len()));
        if let Some(i) = self.flip.and_then(|f| f.checked_sub(self.at))
            && let Some(b) = data.get_mut(i as usize)
        {
            *b ^= 0x40;
        }
        self.to.write_all(&data[..left])?;
        self.at += left as u64;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Wire<'a> {
    send: Option<Send>,
    total: u64,
    reader: Option<PipeReader>,
    sender: Option<JoinHandle<()>>,
    pub step: usize,
    pub fault: Fault,
    broken: bool,
    pub probe: &'a mut dyn FnMut(Stage),
}

impl<'a> Wire<'a> {
    fn new(package: &Package, send: Send, probe: &'a mut dyn FnMut(Stage)) -> Wire<'a> {
        Wire {
            send: Some(send),
            total: u64::from(package.identity.system.bytes) + u64::from(package.fit_bytes),
            reader: None,
            sender: None,
            step: usize::MAX,
            fault: Fault::None,
            broken: false,
            probe,
        }
    }

    pub fn files(builds: &Path, package: Package, probe: &'a mut dyn FnMut(Stage)) -> Wire<'a> {
        let mut sources = Sources::open(builds, &package).unwrap();
        Wire::new(
            &package,
            Box::new(move |to| sources.send(&package, to)),
            probe,
        )
    }

    pub fn swapped(builds: &Path, package: Package, probe: &'a mut dyn FnMut(Stage)) -> Wire<'a> {
        let fit = std::fs::read(otactl::measure::fit_path(builds, &package)).unwrap();
        let system = std::fs::read(otactl::measure::system_path(builds, &package)).unwrap();
        Wire::new(
            &package,
            Box::new(move |to| {
                to.write_all(&fit)?;
                to.write_all(&system)
            }),
            probe,
        )
    }

    pub fn generated(spec: Spec, package: &Package, probe: &'a mut dyn FnMut(Stage)) -> Wire<'a> {
        Wire::new(package, Box::new(move |to| spec.send(to)), probe)
    }

    fn ready(&mut self) -> io::Result<()> {
        (self.probe)(Stage::Ready);
        if self.fault == Fault::NotReady {
            return Err(io::Error::other("not-ready"));
        }
        let (reader, to) = io::pipe()?;
        let fault = self.fault;
        let mut bent = Bent {
            to,
            at: 0,
            end: match fault {
                Fault::Short(n) => self.total - n,
                _ => u64::MAX,
            },
            flip: match fault {
                Fault::SourceFlip(at) => Some(at),
                _ => None,
            },
        };
        let send = self.send.take().unwrap();
        self.reader = Some(reader);
        self.sender = Some(std::thread::spawn(move || {
            if send(&mut bent).is_ok() && fault == Fault::Long {
                let _ = bent.write_all(&[0]);
            }
        }));
        Ok(())
    }

    fn allowed(&mut self, part: &'static str, at: u64, most: usize) -> usize {
        (self.probe)(Stage::At(part, at));
        let most = most.min(self.step);
        match self.fault {
            Fault::Interrupted(p, stop) if p == part && at <= stop => {
                self.broken = at == stop;
                most.min((stop - at).max(1) as usize)
            }
            _ => most,
        }
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.broken {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        self.reader.as_mut().unwrap().read(buffer)
    }

    fn damage(&self, part: &'static str, at: u64, data: &mut [u8]) {
        if let Fault::Damaged(p, offset) = self.fault
            && p == part
            && let Some(i) = offset.checked_sub(at)
            && let Some(b) = data.get_mut(i as usize)
        {
            *b ^= 0x40;
        }
    }

    fn written(&mut self) -> io::Result<()> {
        (self.probe)(Stage::Written);
        if self.fault == Fault::NotWritten {
            return Err(io::Error::other("not-written"));
        }
        Ok(())
    }
}

impl Drop for Wire<'_> {
    fn drop(&mut self) {
        self.reader = None;
        if let Some(sender) = self.sender.take() {
            let _ = sender.join();
        }
    }
}

macro_rules! transfer {
    ($($lib:ident)::+) => {
        impl $($lib)::+::device::Transfer for Wire<'_> {
            fn ready(&mut self) -> io::Result<()> {
                Wire::ready(self)
            }
            fn allowed(&mut self, part: $($lib)::+::volumes::Part, at: u64, most: usize) -> io::Result<usize> {
                Ok(Wire::allowed(self, part.name(), at, most))
            }
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                Wire::read(self, buffer)
            }
            fn damage(&mut self, part: $($lib)::+::volumes::Part, at: u64, data: &mut [u8]) {
                Wire::damage(self, part.name(), at, data);
            }
            fn written(&mut self) -> io::Result<()> {
                Wire::written(self)
            }
        }
    };
}

transfer!(crate);
transfer!(otasim);
