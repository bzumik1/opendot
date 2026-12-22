use std::fs;
use std::io;

use bootctl::Slot;
use bootctl::fdt::{self, Node, Property, Tree};
use bootctl::uboot_fit::{Fit, LEB, SIZE, STAMP_MAGIC, build_id};
use bootctl::uboot_ota::LEBS;

use crate::guest::{Settings, say};
use crate::{builds, raw};

const ERASE_FILE: &str = "/sys/class/ubi/opendot_uboot_reserve";
const ARB: &str = "anti-rollback-version";
const SLOT_AT: usize = 20;
const ID_AT: usize = 32;
const MISC: u32 = 6;

type Images = Vec<(&'static str, Vec<u8>)>;

fn version(value: &[u8]) -> Property<'_> {
    Property {
        name: ARB,
        value,
        at: 0,
    }
}

fn child<'a, 't>(node: &'a mut Node<'t>, name: &str) -> &'a mut Node<'t> {
    node.children
        .iter_mut()
        .find(|child| child.name == name)
        .unwrap()
}

fn configuration<'a, 't>(root: &'a mut Node<'t>) -> &'a mut Node<'t> {
    child(child(root, "configurations"), "conf-1")
}

fn rebuilt<'t>(image: &'t [u8], change: impl FnOnce(&mut Node<'t>)) -> Vec<u8> {
    let mut root = Tree::parse(image).unwrap().root;
    change(&mut root);
    let mut next = fdt::write(&root);
    assert!(next.len() <= SIZE);
    next.resize(SIZE, 0);
    next
}

fn patched(image: &[u8], at: usize, bytes: &[u8]) -> Vec<u8> {
    let mut next = image.to_vec();
    next[at..at + bytes.len()].copy_from_slice(bytes);
    next
}

fn with_version<'t>(image: &'t [u8], value: &'t [u8]) -> Vec<u8> {
    rebuilt(image, |root| {
        let node = configuration(root);
        node.properties.retain(|p| p.name != ARB);
        node.properties.push(version(value));
    })
}

fn bad(image: &[u8], trial: Slot, running: &[u8]) -> Images {
    let fit = Fit::open(image).unwrap();
    let at = fit.payload.start + fit.stamp.at;
    let end = SIZE - 64;
    let mut stamp = image[at..at + 64].to_vec();
    let letter = trial.other().to_string();
    let mut other_letter = patched(image, at + SLOT_AT, letter.as_bytes());
    let payload = &other_letter[fit.payload.clone()];
    let id = build_id(payload, at - fit.payload.start);
    other_letter[at + ID_AT..at + ID_AT + 32].copy_from_slice(&id);
    stamp[SLOT_AT] = trial.to_string().as_bytes()[0];

    let mut images = vec![
        ("version-0", with_version(image, &[0, 0, 0, 0])),
        ("version-1", with_version(image, &[0, 0, 0, 1])),
        ("version-3", with_version(image, &[0, 0, 0, 3])),
        ("version-max", with_version(image, &[0xff; 4])),
        ("version-short", with_version(image, &[2])),
        (
            "version-long",
            with_version(image, &[0, 0, 0, 0, 0, 0, 0, 2]),
        ),
        ("version-little-endian", with_version(image, &[2, 0, 0, 0])),
        (
            "version-missing",
            rebuilt(image, |root| {
                configuration(root).properties.retain(|p| p.name != ARB);
            }),
        ),
        (
            "version-twice",
            rebuilt(image, |root| {
                let two = version(&[0, 0, 0, 2]);
                configuration(root).properties.push(two);
            }),
        ),
        (
            "version-in-the-root-too",
            rebuilt(image, |root| {
                root.properties.push(version(&[0, 0, 0, 3]));
            }),
        ),
        (
            "version-in-the-root-only",
            rebuilt(image, |root| {
                configuration(root).properties.retain(|p| p.name != ARB);
                root.properties.push(version(&[0, 0, 0, 2]));
            }),
        ),
        (
            "version-in-a-second-configuration",
            rebuilt(image, |root| {
                let mut second = configuration(root).clone();
                second.name = "conf-2";
                child(root, "configurations").children.push(second);
            }),
        ),
        ("stamp-missing", patched(image, at, &[0; 16])),
        ("stamp-twice", patched(image, end, &stamp)),
        ("stamp-magic-twice", patched(image, end, &STAMP_MAGIC)),
        (
            "stamp-outside-the-payload",
            patched(&patched(image, at, &[0; 16]), end, &stamp),
        ),
        ("stamp-of-the-other-slot", other_letter),
        (
            "stamp-slot-letter-flipped",
            patched(image, at + SLOT_AT, letter.as_bytes()),
        ),
        ("stamp-id-zero", patched(image, at + ID_AT, &[0; 32])),
        ("the-running-image", running.to_vec()),
        ("blank", vec![0xff; SIZE]),
        ("zeros", vec![0; SIZE]),
        ("raw-loader", {
            let mut raw = image[fit.payload.clone()].to_vec();
            raw.resize(SIZE, 0);
            raw
        }),
        (
            "device-tree-longer-than-the-volume",
            patched(image, 4, &(SIZE as u32 + 4).to_be_bytes()),
        ),
        ("device-tree-cut", patched(image, 4, &4096u32.to_be_bytes())),
    ];
    if trial == Slot::A {
        let byte = fit.payload.start + 5000;
        images.push(("another-build", builds::image(Slot::A, 5)));
        images.push(("one-payload-bit", patched(image, byte, &[image[byte] ^ 1])));
        images.push((
            "one-byte-after-the-tree",
            patched(image, SIZE - 1, &[image[SIZE - 1] ^ 1]),
        ));
    }
    images
}

fn volume(slot: Slot) -> u32 {
    match slot {
        Slot::A => 0,
        Slot::B => 1,
    }
}

pub fn outcome(result: io::Result<()>) -> String {
    match result {
        Ok(()) => "OK".to_owned(),
        Err(e) => match e.raw_os_error() {
            Some(code) => format!("E{code}"),
            None => format!("error {e}"),
        },
    }
}

fn read_volume(id: u32, bytes: usize) -> io::Result<Vec<u8>> {
    let mut data = fs::read(format!("/dev/ubi0_{id}"))?;
    data.truncate(bytes);
    Ok(data)
}

fn clear(slot: Slot) -> io::Result<()> {
    for lnum in 0..LEBS as i32 {
        raw::erase(volume(slot), lnum)?;
    }
    Ok(())
}

fn write(slot: Slot, image: &[u8]) -> io::Result<()> {
    clear(slot)?;
    for lnum in (1..LEBS).rev() {
        let leb = &image[lnum * LEB..(lnum + 1) * LEB];
        raw::change(volume(slot), lnum as i32, leb)?;
    }
    raw::change(volume(slot), 0, &image[..LEB])
}

fn order(slot: Slot, image: &[u8]) -> io::Result<()> {
    let id = volume(slot);
    for lnum in 1..LEBS {
        let leb = &image[lnum * LEB..(lnum + 1) * LEB];
        let at = lnum as i32;
        say(
            &format!("order.change-{lnum}"),
            outcome(raw::change(id, at, leb)),
        );
        say(&format!("order.erase-{lnum}"), outcome(raw::erase(id, at)));
        say(&format!("order.unmap-{lnum}"), outcome(raw::unmap(id, at)));
    }
    say("order.same", read_volume(id, SIZE)? == image);
    say("order.short", outcome(raw::change(id, 0, &image[..4096])));
    say("again.change-0", outcome(raw::change(id, 0, &image[..LEB])));
    say("again.unmap-0", outcome(raw::unmap(id, 0)));
    say(
        "again.change-3",
        outcome(raw::change(id, 3, &image[3 * LEB..])),
    );
    say("again.unmap-1", outcome(raw::unmap(id, 1)));
    say("hole", outcome(raw::change(id, 0, &image[..LEB])));
    write(slot, image)
}

fn arm_misc(trial: Slot) -> io::Result<()> {
    let mut misc = read_volume(MISC, LEB)?;
    let pair = match trial {
        Slot::A => [0x1f, 0x8e],
        Slot::B => [0x8e, 0x1f],
    };
    misc[0x365..0x367].copy_from_slice(&pair);
    raw::change(MISC, 0, &misc)
}

fn trial(settings: &Settings) -> Slot {
    match settings.get("trial") {
        Some("a") => Slot::A,
        _ => Slot::B,
    }
}

pub fn run(settings: &Settings) -> io::Result<()> {
    let trial = trial(settings);
    let running = read_volume(volume(trial.other()), SIZE)?;
    let good = match trial {
        Slot::A => {
            let fit = Fit::open(&running).unwrap();
            fit.variant(&running, Slot::A).unwrap()
        }
        Slot::B => builds::image(Slot::B, 2),
    };
    for (name, image) in bad(&good, trial, &running) {
        assert_eq!(image.len(), SIZE, "{name}");
        assert!(image != good, "{name}");
        say(&format!("image.{name}"), outcome(write(trial, &image)));
        fs::write(ERASE_FILE, "erase\n")?;
        say(&format!("arm.{name}"), outcome(arm_misc(trial)));
    }
    write(trial, &good)?;
    order(trial, &good)?;
    say("image.good", outcome(arm_misc(trial)));
    Ok(())
}

pub fn arm(settings: &Settings) -> io::Result<()> {
    fs::write(ERASE_FILE, "erase\n")?;
    say("raw-arm", outcome(arm_misc(trial(settings))));
    Ok(())
}
