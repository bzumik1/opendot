use std::io::{self, BufRead, Write};

use bootctl::bl2::{READ_LEN, RECORD_AT, RECORD_LEN, select};
use bootctl::identity::{hex, unhex};

fn region(text: &str) -> Option<Vec<u8>> {
    let record: [u8; RECORD_LEN] = unhex(text)?;
    let mut raw = vec![0; READ_LEN];
    raw[RECORD_AT..].copy_from_slice(&record);
    Some(raw)
}

pub fn run() -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let regions: Vec<_> = line?.split(' ').map(region).collect();
        let [misc, first, second, third] = &regions[..] else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let reserves = [first.as_deref(), second.as_deref(), third.as_deref()];
        let found = select(misc.as_deref(), reserves);
        let writes = found.writes.map(|record| hex(&record.encode()));
        let reserve = found.from_reserve.map(|index| index.to_string());
        writeln!(
            out,
            "{} {} {}",
            found.booted,
            reserve.as_deref().unwrap_or("-"),
            writes.as_deref().unwrap_or("-")
        )?;
    }
    out.flush()
}
