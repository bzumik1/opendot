use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;

use bootctl::uboot_fit::LEB;

use crate::guest::{Settings, say};
use crate::images::outcome;
use crate::raw;

const VOLUMES: [u32; 11] = [0, 1, 2, 3, 4, 5, 6, 13, 14, 15, 16];
const MISC: u32 = 6;
const ERASE_FILE: &str = "/sys/class/ubi/opendot_uboot_reserve";
const BYTES: [u8; 24] = [
    0x00, 0x01, 0x0d, 0x0e, 0x0f, 0x10, 0x1e, 0x1f, 0x2e, 0x2f, 0x3e, 0x3f, 0x7e, 0x7f, 0x80, 0x8d,
    0x8e, 0x8f, 0x9e, 0x9f, 0xbe, 0xef, 0xfe, 0xff,
];
const FLIPPED: [usize; 11] = [
    0,
    0x35f,
    0x360,
    0x361,
    0x362,
    0x363,
    0x364,
    0x367,
    0x368,
    0x1000,
    LEB - 1,
];

#[repr(C, packed)]
struct Map {
    lnum: i32,
    dtype: i8,
    padding: [i8; 3],
}

#[repr(C)]
struct SetProperty {
    property: u8,
    padding: [u8; 7],
    value: u64,
}

#[repr(C, packed)]
struct Resize {
    bytes: i64,
    volume: i32,
}

#[repr(C)]
struct Region {
    start: u32,
    length: u32,
}

fn ioctl<T>(id: u32, request: u32, argument: &T) -> io::Result<()> {
    raw::call(&raw::volume(id)?, request, argument).map(|_| ())
}

fn read(id: u32) -> io::Result<Vec<u8>> {
    let mut leb = vec![0; LEB];
    raw::volume(id)?.read_exact_at(&mut leb, 0)?;
    Ok(leb)
}

fn direct_write(id: u32) -> io::Result<()> {
    let file = raw::volume(id)?;
    let property = SetProperty {
        property: 1,
        padding: [0; 7],
        value: 1,
    };
    raw::call(&file, raw::SETVOLPROP, &property)?;
    let result = file.write_at(&[0; 4096], 0).map(|_| ());
    let _ = raw::call(
        &file,
        raw::SETVOLPROP,
        &SetProperty {
            value: 0,
            ..property
        },
    );
    result
}

fn volume(id: u32) -> io::Result<()> {
    let name = fs::read_to_string(format!("/sys/class/ubi/ubi0_{id}/name"))?;
    let name = name.trim_end();
    let tell = |what: &str, result| say(&format!("op.{name}.{what}"), outcome(result));
    let same = read(id)?;
    tell("update-empty", ioctl(id, raw::VOLUP, &0i64));
    tell("update", ioctl(id, raw::VOLUP, &4096i64));
    tell(
        "write",
        raw::volume(id)?.write_at(&[0; 4096], 0).map(|_| ()),
    );
    tell("direct-write", direct_write(id));
    let map = Map {
        lnum: 0,
        dtype: 3,
        padding: [0; 3],
    };
    tell("map", ioctl(id, raw::EBMAP, &map));
    tell("resize", {
        let ubi = raw::open("/dev/ubi0", true, true)?;
        let request = Resize {
            bytes: 4096,
            volume: id as i32,
        };
        raw::call(&ubi, raw::RSVOL, &request).map(|_| ())
    });
    tell("remove", {
        let ubi = raw::open("/dev/ubi0", true, true)?;
        raw::call(&ubi, raw::RMVOL, &(id as i32)).map(|_| ())
    });
    if id != MISC {
        tell("change", raw::change(id, 0, &same));
        tell("change-empty", raw::change(id, 0, &[]));
        tell("change-past-the-end", raw::change(id, 64, &same));
        tell("change-before-the-start", raw::change(id, -1, &same));
    }
    if id < 2 {
        tell("change-1", raw::change(id, 1, &same));
        tell("unmap-1", raw::unmap(id, 1));
        tell("erase-1", raw::erase(id, 1));
    }
    tell("unmap", raw::unmap(id, 0));
    tell("erase", raw::erase(id, 0));
    if id < 2 {
        tell("late-change", raw::change(id, 1, &same));
        tell("late-unmap", raw::unmap(id, 1));
        tell("late-erase", raw::erase(id, 1));
    }
    Ok(())
}

fn partitions() -> io::Result<()> {
    for index in 0..8 {
        let name = fs::read_to_string(format!("/sys/class/mtd/mtd{index}/name"))?;
        let name = name.trim_end().to_owned();
        let tell = |what: &str, result| say(&format!("mtd.{name}.{what}"), outcome(result));
        let node = format!("/dev/mtd{index}");
        tell("open-rw", raw::open(&node, true, true).map(|_| ()));
        tell("open-w", raw::open(&node, false, true).map(|_| ()));
        tell(
            "open-ro-rw",
            raw::open(format!("{node}ro"), true, true).map(|_| ()),
        );
        let file = File::open(&node)?;
        let region = Region {
            start: 0,
            length: 0x4_0000,
        };
        tell(
            "erase",
            raw::call(&file, raw::MEMERASE, &region).map(|_| ()),
        );
        tell(
            "mark-bad",
            raw::call(&file, raw::MEMSETBADBLOCK, &0i64).map(|_| ()),
        );
        let written = unsafe { libc::pwrite(file.as_raw_fd(), [0u8; 16].as_ptr().cast(), 16, 0) };
        tell(
            "write",
            if written < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            },
        );
        if index != 7 {
            tell("attach", raw::attach(1, index));
        }
    }
    let control = raw::open("/dev/ubi_ctrl", true, true)?;
    let detached = raw::call(&control, raw::DET, &0i32).map(|_| ());
    say("mtd.ubi0.detach", outcome(detached));
    Ok(())
}

fn trigger(text: &str) -> io::Result<()> {
    let mut file = raw::open(ERASE_FILE, false, true)?;
    match file.write(text.as_bytes())? {
        n if n == text.len() => Ok(()),
        _ => Err(io::Error::other("short")),
    }
}

fn with_pair(misc: &[u8], a: u8, b: u8) -> Vec<u8> {
    let mut next = misc.to_vec();
    next[0x365] = a;
    next[0x366] = b;
    next
}

fn records(misc: &[u8], allowed: &[u16]) {
    let mut tried = 0;
    let mut refused = 0;
    for a in BYTES {
        for b in BYTES {
            if allowed.contains(&u16::from_be_bytes([a, b])) {
                continue;
            }
            tried += 1;
            match outcome(raw::change(MISC, 0, &with_pair(misc, a, b))) {
                result if result == "E1" => refused += 1,
                result => say(&format!("misc.pair.{a:02x}{b:02x}"), result),
            }
        }
    }
    say("misc.pairs", format!("{refused} of {tried}"));
    for pair in allowed {
        let [a, b] = pair.to_be_bytes();
        let good = with_pair(misc, a, b);
        for at in FLIPPED {
            let mut next = good.clone();
            next[at] ^= 0x10;
            let name = format!("misc.{pair:04x}.flipped-{at:x}");
            say(&name, outcome(raw::change(MISC, 0, &next)));
        }
        for len in [0, 0x368, 4096, LEB - 4096] {
            let name = format!("misc.{pair:04x}.length-{len:x}");
            say(&name, outcome(raw::change(MISC, 0, &good[..len])));
        }
        for lnum in [-1, 1] {
            let name = format!("misc.{pair:04x}.leb-{lnum}");
            say(&name, outcome(raw::change(MISC, lnum, &good)));
        }
    }
}

pub fn run(settings: &Settings) -> io::Result<()> {
    let allowed: Vec<u16> = settings
        .get("pairs")
        .unwrap_or("")
        .split(',')
        .filter_map(|pair| u16::from_str_radix(pair, 16).ok())
        .collect();
    let misc = read(MISC)?;
    for (name, text) in [
        ("one-letter", "e"),
        ("no-newline", "erase"),
        ("two-newlines", "erase\n\n"),
        ("capital", "Erase\n"),
        ("argument", "erase 1\n"),
        ("another-word", "trial\n"),
    ] {
        say(&format!("trigger.{name}"), outcome(trigger(text)));
    }
    let trial = settings.get("arm-pair").and_then(|pair| {
        let pair = u16::from_str_radix(pair, 16).ok()?;
        let [a, b] = pair.to_be_bytes();
        Some(with_pair(&misc, a, b))
    });
    if let Some(next) = trial {
        say(
            "misc.arm-before-the-erase",
            outcome(raw::change(MISC, 0, &next)),
        );
    }
    say("trigger.valid", outcome(trigger("erase\n")));
    records(&misc, &allowed);
    partitions()?;
    for id in VOLUMES {
        volume(id)?;
    }
    say("misc.same", read(MISC)? == misc);
    Ok(())
}
