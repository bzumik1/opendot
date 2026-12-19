mod saved;

use std::io::{self, Read};
use std::time::Duration;

pub(crate) use saved::poll_prepared;
pub use saved::poll_saved;

pub const BOOT_BYTES: u64 = 53 * bootctl::file::VOLUME_LEB_BYTES as u64;
pub const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);
const RETRY: Duration = Duration::from_secs(3600);

pub fn read_pair(a: &mut impl Read, b: &mut impl Read, bytes: [u64; 2]) -> io::Result<()> {
    if bytes.iter().any(|n| !(1..=BOOT_BYTES).contains(n)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid boot volume length",
        ));
    }
    let mut buffer = [0; 16 * 1024];
    for (reader, size) in [
        (a as &mut dyn Read, bytes[0]),
        (b as &mut dyn Read, bytes[1]),
    ] {
        let mut left = size as usize;
        while left > 0 {
            let count = left.min(buffer.len());
            reader.read_exact(&mut buffer[..count])?;
            left -= count;
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct Weekly {
    last_success: Option<Duration>,
    last_attempt: Option<Duration>,
}

impl Weekly {
    pub fn resume(last_success: Duration) -> Self {
        Self {
            last_success: Some(last_success),
            last_attempt: None,
        }
    }

    pub fn last_success(&self) -> Option<Duration> {
        self.last_success
    }

    fn due(&self, now: Duration) -> io::Result<bool> {
        if let Some(previous) = self.last_attempt.or(self.last_success) {
            let elapsed = now.checked_sub(previous).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "maintenance clock moved backwards",
                )
            })?;
            let interval = if self.last_attempt.is_some() {
                RETRY
            } else {
                WEEK
            };
            if elapsed < interval {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn poll(
        &mut self,
        now: Duration,
        scan: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<bool> {
        if !self.due(now)? {
            return Ok(false);
        }
        self.last_attempt = Some(now);
        scan()?;
        self.last_success = Some(now);
        self.last_attempt = None;
        Ok(true)
    }
}
