#![allow(dead_code)]

use opendot_flasher::core::bytes::{be32, crc_raw};

const PAGE: usize = 4096;
const RAW_PAGE: usize = PAGE + 256;
pub const RAW_PEB: usize = 64 * RAW_PAGE;
const LEB: usize = 63 * PAGE;
pub const TABLE: u32 = 0x7fff_efff;
const RECORD: usize = 172;
const NEWER: u64 = 1_000_000;
const OLDER: u64 = 1;

#[derive(Clone, Copy)]
pub enum Kind {
    DamagedHeader,
    Stale,
    Moved,
    Torn,
    Twin,
    DamagedTwin,
}

#[derive(Clone, Copy)]
pub enum Change {
    Nothing,
    LastByte,
    Address,
}

fn data_of(block: &[u8]) -> Vec<u8> {
    block
        .chunks(RAW_PAGE)
        .flat_map(|page| &page[..PAGE])
        .copied()
        .collect()
}

pub fn position(flash: &[u8], id: u32) -> usize {
    flash
        .chunks(RAW_PEB)
        .position(|block| {
            block[2048..2052] == *b"UBI!" && be32(block, 2056) == id && be32(block, 2060) == 0
        })
        .unwrap()
}

pub fn copy(flash: &mut [u8], id: u32, kind: Kind, change: Change) {
    let source = flash
        .chunks(RAW_PEB)
        .nth(position(flash, id))
        .unwrap()
        .to_vec();
    let free = flash
        .chunks(RAW_PEB)
        .position(|block| block.iter().all(|byte| *byte == 0xff))
        .unwrap();
    let mut data = data_of(&source);
    let start = data.len() - LEB;
    match change {
        Change::Nothing => {}
        Change::LastByte => data[start + LEB - 1] ^= 0xff,
        Change::Address => {
            let at = data
                .windows(12)
                .position(|window| window == b"020000000001")
                .unwrap();
            data[at + 11] = b'2';
        }
    }
    if !matches!(kind, Kind::Twin | Kind::DamagedTwin) {
        let sqnum = if matches!(kind, Kind::Stale) {
            OLDER
        } else {
            NEWER
        };
        data[2088..2096].copy_from_slice(&sqnum.to_be_bytes());
    }
    if matches!(kind, Kind::Moved | Kind::Torn) {
        let torn = u32::from(matches!(kind, Kind::Torn));
        let sum = crc_raw(&data[start..]) ^ torn;
        data[2054] = 1;
        data[2068..2072].copy_from_slice(&(LEB as u32).to_be_bytes());
        data[2080..2084].copy_from_slice(&sum.to_be_bytes());
    }
    let sum = crc_raw(&data[2048..2108]);
    data[2108..2112].copy_from_slice(&sum.to_be_bytes());
    if matches!(kind, Kind::DamagedHeader | Kind::DamagedTwin) {
        data[60] ^= 1;
    }
    let block = &mut flash[free * RAW_PEB..(free + 1) * RAW_PEB];
    block.copy_from_slice(&source);
    for (page, chunk) in data.chunks(PAGE).enumerate() {
        block[page * RAW_PAGE..page * RAW_PAGE + PAGE].copy_from_slice(chunk);
    }
}

pub fn stale_table(flash: &mut [u8]) {
    let at = position(flash, TABLE);
    copy(flash, TABLE, Kind::DamagedHeader, Change::Nothing);
    let data = &mut flash[at * RAW_PEB + RAW_PAGE..at * RAW_PEB + RAW_PAGE + PAGE];
    let record = data
        .chunks_mut(RECORD)
        .find(|record| be32(record, 0) != 0)
        .unwrap();
    record[13] = 1;
    let sum = crc_raw(&record[..RECORD - 4]);
    record[RECORD - 4..].copy_from_slice(&sum.to_be_bytes());
}

pub fn readdress(flash: &mut [u8], id: u32) {
    let at = position(flash, id) * RAW_PEB;
    let place = flash[at..at + RAW_PEB]
        .windows(12)
        .position(|window| window == b"020000000001")
        .unwrap();
    flash[at + place + 11] = b'2';
}

pub fn renumber(flash: &mut [u8], all: bool) {
    let blocks = flash.chunks_mut(RAW_PEB);
    let used = blocks.filter(|block| block.starts_with(b"UBI#"));
    for block in used.take(if all { usize::MAX } else { 1 }) {
        block[24] ^= 1;
        let sum = crc_raw(&block[..60]);
        block[60..64].copy_from_slice(&sum.to_be_bytes());
    }
}

pub fn unname(flash: &mut [u8], id: u32) {
    flash[position(flash, id) * RAW_PEB + 2108] ^= 1;
}

fn copy_unnamed(flash: &mut [u8], id: u32, length: usize) -> usize {
    let block = flash[position(flash, id) * RAW_PEB..][..length].to_vec();
    let free = flash
        .chunks(RAW_PEB)
        .position(|block| block.iter().all(|byte| *byte == 0xff))
        .unwrap();
    let start = free * RAW_PEB;
    flash[start..start + length].copy_from_slice(&block);
    flash[start + 2108] ^= 1;
    start
}

pub fn begun(flash: &mut [u8], id: u32) {
    copy_unnamed(flash, id, RAW_PAGE);
}

pub fn interrupted(flash: &mut [u8], id: u32, counted: bool) -> usize {
    let start = copy_unnamed(flash, id, RAW_PEB);
    if !counted {
        flash[start + 60] ^= 1;
    }
    start / RAW_PEB
}

pub fn discarded(flash: &mut [u8], id: u32) {
    let start = copy_unnamed(flash, id, RAW_PEB);
    flash[start + 60] ^= 1;
}
