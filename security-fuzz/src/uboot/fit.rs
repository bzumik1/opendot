use super::fdt::{Event, MAGIC, Own, Shape, pack, read};
use crate::source::Source;
use bootctl::{
    Slot,
    crc::crc32,
    uboot_fit::{Fit, FitError, LOAD, PAYLOAD_LIMIT, SIZE, STAMP_LEN, STAMP_MAGIC},
};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::ops::Range;

macro_rules! faults {
    ($($name:ident)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Fault {
            $($name,)*
        }

        pub const FAULTS: &[Fault] = &[$(Fault::$name,)*];
    };
}

faults! {
    None
    Short
    Long
    Padding
    RootExtra
    RootSwapped
    RootAlone
    DefaultOther
    DefaultMissing
    SecondConfiguration
    RollbackMissing
    RollbackElsewhere
    RollbackTwice
    RollbackValue
    RollbackWide
    ConfigurationChild
    ConfigurationExtra
    ConfigurationKernel
    SecondImage
    ImageName
    Arch
    Compression
    Load
    LoadWide
    Entry
    DataOutside
    DataMissing
    HashNone
    HashName
    HashChild
    HashNoAlgorithm
    HashAlgorithm
    HashNoValue
    HashFlipped
    HashShort
    StampBefore
    StampAfter
    StampTwiceOutside
    StampSlot
    LabelEmpty
    LabelSign
    LabelTail
    IdZero
    IdOther
    SequenceZero
    StampMissing
    StampTwice
    Small
    Branch
    BranchFar
    BranchNear
    ImageMagic
    TextBase
    Large
    ControlMissing
    ControlPlain
    ControlTwice
    ControlNotLast
    ControlNoKeys
    ControlUnaligned
    ControlNested
}

pub const SHA1: u8 = 1;
pub const CRC32: u8 = 2;
pub const REVERSED: u8 = 4;
pub const DECOY: u8 = 8;
pub const BROKEN: u8 = 16;
pub const REQUIRED: u8 = 32;
pub const LARGEST: u8 = 64;
const ROLLBACK: &str = "anti-rollback-version";
const LABEL: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ._-";
const KEYS: [&str; 3] = ["key-dev", "key-prod", "key-spare"];

#[derive(Clone)]
pub struct Plan {
    pub fault: Fault,
    pub choice: u8,
    pub extras: u8,
    pub slot: Slot,
    pub sequence: u32,
    pub label: String,
    pub code: usize,
    pub fill: u8,
    pub stamp: usize,
    pub keys: Vec<Vec<u8>>,
    pub shape: Shape,
    pub timestamp: u32,
}

pub struct Built {
    pub image: Vec<u8>,
    pub total: usize,
    pub id: [u8; 32],
    pub keys: [u8; 32],
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

impl Plan {
    pub fn plain(slot: Slot, sequence: u32, label: &str, fill: u8, key: &[u8]) -> Plan {
        Plan {
            fault: Fault::None,
            choice: 0,
            extras: 0,
            slot,
            sequence,
            label: label.to_owned(),
            code: 1024,
            fill,
            stamp: 512,
            keys: vec![key.to_vec()],
            shape: Shape::default(),
            timestamp: 1_700_000_000,
        }
    }

    pub fn from(source: &mut Source<'_>) -> Plan {
        let fault = FAULTS[usize::from(source.byte()) % FAULTS.len()];
        let choice = source.byte();
        let extras = source.byte();
        let slot = if source.bool() { Slot::B } else { Slot::A };
        let sequence = (source.number() as u32).max(1);
        let mut label: String = source
            .block()
            .iter()
            .take(11)
            .map(|byte| char::from(LABEL[usize::from(*byte) % LABEL.len()]))
            .collect();
        if label.is_empty() {
            label.push('v');
        }
        let code = 512 + 4 * (usize::from(source.u16()) % 1024);
        let fill = source.byte();
        let stamp = 384 + usize::from(source.u16()) % (code - STAMP_LEN - 383);
        let mut keys = vec![source.block().iter().take(32).copied().collect()];
        if choice & 0x80 != 0 {
            keys.push(source.block().iter().take(32).copied().collect());
        }
        Plan {
            fault,
            choice,
            extras,
            slot,
            sequence,
            label,
            code,
            fill,
            stamp,
            keys,
            shape: Shape::from(source),
            timestamp: source.u32(),
        }
    }

    fn control(&self) -> (Vec<u8>, [u8; 32]) {
        let mut lines = Vec::new();
        let mut signature = Own::named("signature");
        if self.fault == Fault::ControlPlain {
            signature.name = "chosen".to_owned();
        }
        for (name, key) in KEYS.iter().zip(&self.keys) {
            let mut node = Own::named(name).with("rsa,modulus", key);
            if self.extras & REQUIRED != 0 {
                node = node.text("required", "conf");
            }
            for (property, value) in &node.properties {
                let mut line = Vec::new();
                for part in [name.as_bytes(), property.as_bytes(), value] {
                    line.extend_from_slice(&(part.len() as u32).to_be_bytes());
                    line.extend_from_slice(part);
                }
                lines.push(line);
            }
            signature.children.push(node);
        }
        if self.fault == Fault::ControlNoKeys {
            signature.children.clear();
        }
        lines.sort();
        let root = Own::default()
            .with("#size-cells", &[0, 0, 0, 2])
            .child(signature);
        let mut packed = pack(&root, &Shape::default());
        if self.fault == Fault::ControlNested {
            let inner = Own::default().child(
                Own::named("signature")
                    .child(Own::named("key-inner").with("rsa,modulus", &[self.fill])),
            );
            packed.extend_from_slice(&pack(&inner, &Shape::default()));
            let total = packed.len() as u32;
            packed[4..8].copy_from_slice(&total.to_be_bytes());
        }
        (packed, sha256(&lines.concat()))
    }

    fn payload(&self) -> (Vec<u8>, [u8; 32], [u8; 32]) {
        let (control, keys) = self.control();
        let mut length = self.code;
        let grown = match self.fault {
            Fault::ControlTwice => control.len(),
            Fault::ControlNotLast | Fault::ControlUnaligned => 4,
            _ => 0,
        };
        if self.extras & LARGEST != 0 || self.fault == Fault::Large {
            length = PAYLOAD_LIMIT - control.len() - grown;
        }
        if self.fault == Fault::Large {
            length += 4;
        }
        let mut code = vec![self.fill; length];
        let mut words = [18, 32, (length as u32 - 1) / 4][usize::from(self.choice) % 3];
        match self.fault {
            Fault::BranchFar => words = (length + control.len()).div_ceil(4) as u32,
            Fault::BranchNear => words = 17 - u32::from(self.choice % 18),
            _ => {}
        }
        code[..4].copy_from_slice(&(0x1400_0000 | words).to_le_bytes());
        code[56..60].copy_from_slice(b"ARM\x64");
        code[64..72].copy_from_slice(&u64::from(LOAD).to_le_bytes());
        match self.fault {
            Fault::Branch => code[3] = [0x94, 0x54, 0x17, 0x10][usize::from(self.choice) % 4],
            Fault::ImageMagic => code[56 + usize::from(self.choice) % 4] ^= 1,
            Fault::TextBase => code[64 + usize::from(self.choice) % 8] ^= 1,
            _ => {}
        }
        if self.extras & BROKEN != 0 {
            code[128..132].copy_from_slice(&MAGIC.to_be_bytes());
        }
        if self.extras & DECOY != 0 {
            let decoy = pack(
                &Own::default().child(Own::named("chosen").text("bootargs", "quiet")),
                &Shape::default(),
            );
            code[192..192 + decoy.len()].copy_from_slice(&decoy);
        }
        let at = self.stamp;
        let stamped = !matches!(
            self.fault,
            Fault::StampMissing | Fault::StampBefore | Fault::StampAfter | Fault::Small
        );
        if stamped {
            code[at..at + STAMP_LEN].fill(0);
            code[at..at + 16].copy_from_slice(&STAMP_MAGIC);
            let sequence = match self.fault {
                Fault::SequenceZero => 0,
                _ => self.sequence,
            };
            code[at + 16..at + 20].copy_from_slice(&sequence.to_le_bytes());
            code[at + 20] = match (self.fault, self.slot) {
                (Fault::StampSlot, _) => [b'c', b'A', 0, b'B'][usize::from(self.choice) % 4],
                (_, Slot::A) => b'a',
                (_, Slot::B) => b'b',
            };
            let label = match self.fault {
                Fault::LabelEmpty => &b""[..],
                Fault::LabelSign => {
                    [&b"a/b"[..], b"a b", b"\xc3\xa9", b"a+"][usize::from(self.choice) % 4]
                }
                Fault::LabelTail => b"ab\0c",
                _ => self.label.as_bytes(),
            };
            code[at + 21..at + 21 + label.len()].copy_from_slice(label);
            if self.fault == Fault::StampTwice {
                let other = if at >= 384 + 16 { 368 } else { at + STAMP_LEN };
                code[other..other + 16].copy_from_slice(&STAMP_MAGIC);
            }
        }
        let mut payload = code;
        match self.fault {
            Fault::Small => payload.truncate(68),
            Fault::ControlMissing => {}
            Fault::ControlTwice => payload.extend_from_slice(&[&control[..], &control].concat()),
            Fault::ControlNotLast => payload.extend_from_slice(&[&control[..], &[0; 4]].concat()),
            Fault::ControlUnaligned => {
                payload.extend_from_slice(&[self.fill; 2]);
                payload.extend_from_slice(&control);
            }
            _ => payload.extend_from_slice(&control),
        }
        let mut id = [0; 32];
        if stamped {
            id = sha256(&payload);
            match self.fault {
                Fault::IdZero => id = [0; 32],
                Fault::IdOther => id[usize::from(self.choice) % 32] ^= 1,
                _ => {}
            }
            payload[at + 32..at + STAMP_LEN].copy_from_slice(&id);
        }
        (payload, id, keys)
    }

    pub fn build(&self) -> Built {
        let (payload, id, keys) = self.payload();
        let choice = usize::from(self.choice);
        let hash = |name: &str, algorithm: &str, value: &[u8]| {
            Own::named(name)
                .with("value", value)
                .text("algo", algorithm)
        };
        let mut hashes = vec![hash("hash-1", "sha256", &sha256(&payload))];
        if self.extras & SHA1 != 0 {
            hashes.push(hash("hash-2", "sha1", &Sha1::digest(&payload)));
        }
        if self.extras & CRC32 != 0 {
            hashes.push(hash("hash-3", "crc32", &crc32(&payload).to_be_bytes()));
        }
        if self.extras & REVERSED != 0 {
            hashes.reverse();
        }
        let mut kernel = Own::named("kernel-1")
            .text("description", "OpenDot U-Boot")
            .with("data", &payload)
            .text("type", "kernel")
            .text("arch", "arm64")
            .text("os", "u-boot")
            .text("compression", "none")
            .with("load", &LOAD.to_be_bytes())
            .with("entry", &LOAD.to_be_bytes());
        kernel.children = hashes;
        let mut conf = Own::named("conf-1")
            .text("description", "cannoli")
            .text("kernel", "kernel-1")
            .with(ROLLBACK, &[0, 0, 0, 2]);
        let mut images = Own::named("images");
        let mut confs = Own::named("configurations").text("default", "conf-1");
        let mut root = Own::default()
            .with("timestamp", &self.timestamp.to_be_bytes())
            .text("description", "OpenDot U-Boot fitImage")
            .with("#address-cells", &[0, 0, 0, 1]);
        let two = [0, 0, 0, 2];
        let marked = hashes_at(&kernel, choice);
        match self.fault {
            Fault::DefaultOther => {
                confs.set("default", [&b"conf-2\0"[..], b"conf-1", b""][choice % 3])
            }
            Fault::DefaultMissing => confs.drop("default"),
            Fault::RollbackMissing => conf.drop(ROLLBACK),
            Fault::RollbackElsewhere => {
                conf.drop(ROLLBACK);
                kernel.set(ROLLBACK, &two);
            }
            Fault::RollbackTwice => match choice % 4 {
                0 => root.set(ROLLBACK, &two),
                1 => images.set(ROLLBACK, &two),
                2 => kernel.set(ROLLBACK, &two),
                _ => kernel.children[marked].set(ROLLBACK, &two),
            },
            Fault::RollbackValue => {
                let value = [0, 1, 3, 0x0200_0000u32, u32::MAX][choice % 5];
                conf.set(ROLLBACK, &value.to_be_bytes());
            }
            Fault::RollbackWide => {
                conf.set(ROLLBACK, &[0, 0, 0, 2, 0, 0, 0, 2][..(choice % 3) * 3 + 2])
            }
            Fault::ConfigurationChild => conf.children.push(Own::named("extra")),
            Fault::ConfigurationExtra => {
                let names = ["fdt", "ramdisk", "firmware", "loadables", "script", "fpga"];
                conf.set(names[choice % 6], b"kernel-1\0");
            }
            Fault::ConfigurationKernel => match choice % 3 {
                0 => conf.set("kernel", b"kernel-2\0"),
                1 => conf.set("kernel", b"kernel-1"),
                _ => conf.drop("kernel"),
            },
            Fault::ImageName => kernel.name = "kernel-2".to_owned(),
            Fault::Arch => match choice % 3 {
                0 => kernel.set("arch", b"arm\0"),
                1 => kernel.set("arch", b"arm64\0\0"),
                _ => kernel.drop("arch"),
            },
            Fault::Compression => match choice % 2 {
                0 => kernel.set("compression", b"gzip\0"),
                _ => kernel.drop("compression"),
            },
            Fault::Load => kernel.set("load", &(LOAD + 4 * (1 + choice as u32)).to_be_bytes()),
            Fault::LoadWide => kernel.set("load", &[&[0; 4], &LOAD.to_be_bytes()[..]].concat()),
            Fault::Entry => match choice % 2 {
                0 => kernel.set("entry", &(LOAD + 4).to_be_bytes()),
                _ => kernel.drop("entry"),
            },
            Fault::DataOutside => {
                let names = ["data-offset", "data-position", "data-size"];
                kernel.set(names[choice % 3], &[0; 4]);
            }
            Fault::DataMissing => kernel.drop("data"),
            Fault::HashNone => kernel.children.clear(),
            Fault::HashName => kernel.children[marked].name = "signature-1".to_owned(),
            Fault::HashChild => kernel.children[marked].children.push(Own::named("x")),
            Fault::HashNoAlgorithm => match choice % 2 {
                0 => kernel.children[marked].drop("algo"),
                _ => kernel.children[marked].set("algo", b"sha256"),
            },
            Fault::HashAlgorithm => kernel.children[marked].set("algo", b"md5\0"),
            Fault::HashNoValue => kernel.children[marked].drop("value"),
            Fault::HashFlipped => kernel.children[marked].properties[0].1[0] ^= 1 << (choice % 8),
            Fault::HashShort => match choice % 2 {
                0 => kernel.children[marked].properties[0].1.truncate(3),
                _ => kernel.children[marked].properties[0].1.push(0),
            },
            Fault::StampBefore | Fault::StampTwiceOutside => root.set("description", &STAMP_MAGIC),
            Fault::StampAfter => conf.set("description", &STAMP_MAGIC),
            _ => {}
        }
        images.children.push(kernel);
        if self.fault == Fault::SecondImage {
            images
                .children
                .push(Own::named("fdt-1").text("arch", "arm64"));
        }
        if self.fault == Fault::SecondConfiguration {
            confs
                .children
                .push(Own::named("conf-2").text("kernel", "kernel-1"));
        }
        confs.children.insert(0, conf);
        root.children = vec![images, confs];
        match self.fault {
            Fault::RootExtra => root.children.push(Own::named("signature")),
            Fault::RootSwapped => root.children.swap(0, 1),
            Fault::RootAlone => root.children.truncate(1),
            _ => {}
        }
        let mut image = pack(&root, &self.shape);
        let total = image.len();
        assert!(total < SIZE - 64);
        image.resize(SIZE, 0);
        match self.fault {
            Fault::Short => image.truncate(SIZE - 1 - choice),
            Fault::Long => image.resize(SIZE + 1 + choice, 0),
            Fault::Padding => {
                let at = [total, SIZE - 1, total + (SIZE - total) / 2][choice % 3];
                image[at] = 1 << (choice % 8);
            }
            _ => {}
        }
        Built {
            image,
            total,
            id,
            keys,
        }
    }
}

fn hashes_at(kernel: &Own, choice: usize) -> usize {
    (choice / 8) % kernel.children.len()
}

fn expected(fault: Fault, error: &FitError) -> bool {
    use FitError as E;
    match fault {
        Fault::None => false,
        Fault::Short | Fault::Long => matches!(error, E::Size(_)),
        Fault::Padding => *error == E::Padding,
        Fault::RootExtra
        | Fault::RootSwapped
        | Fault::RootAlone
        | Fault::SecondConfiguration
        | Fault::RollbackWide
        | Fault::ConfigurationChild
        | Fault::ConfigurationExtra
        | Fault::ConfigurationKernel
        | Fault::SecondImage
        | Fault::ImageName
        | Fault::HashName
        | Fault::HashChild => matches!(error, E::Layout(_)),
        Fault::DefaultOther | Fault::DefaultMissing => *error == E::Default,
        Fault::RollbackMissing => *error == E::AntiRollbackMissing,
        Fault::RollbackElsewhere | Fault::RollbackTwice => *error == E::AntiRollbackMisplaced,
        Fault::RollbackValue => matches!(error, E::AntiRollback(found) if *found != 2),
        Fault::Arch => *error == E::Arch,
        Fault::Compression => *error == E::Compression,
        Fault::Load => matches!(error, E::Load(Some(_))),
        Fault::LoadWide => *error == E::Load(None),
        Fault::Entry => matches!(error, E::Entry(_)),
        Fault::DataOutside | Fault::DataMissing => *error == E::Data,
        Fault::HashNone => *error == E::Hash("none"),
        Fault::HashNoAlgorithm => *error == E::Hash("no algorithm"),
        Fault::HashAlgorithm => *error == E::Hash("unknown algorithm"),
        Fault::HashNoValue => *error == E::Hash("no value"),
        Fault::HashFlipped | Fault::HashShort => *error == E::Hash("mismatch"),
        Fault::StampBefore | Fault::StampAfter => *error == E::Stamp("outside the payload"),
        Fault::StampTwiceOutside | Fault::StampTwice => *error == E::ManyStamps,
        Fault::StampSlot => *error == E::Stamp("slot"),
        Fault::LabelEmpty | Fault::LabelSign | Fault::LabelTail => *error == E::Stamp("label"),
        Fault::IdZero => *error == E::Stamp("the build id is not set"),
        Fault::IdOther => *error == E::Id,
        Fault::SequenceZero => *error == E::Stamp("sequence 0"),
        Fault::StampMissing => *error == E::NoStamp,
        Fault::Small => *error == E::Payload("too small"),
        Fault::Branch | Fault::BranchFar | Fault::BranchNear => {
            *error == E::Payload("no entry branch")
        }
        Fault::ImageMagic => *error == E::Payload("no arm64 image header"),
        Fault::TextBase => *error == E::Payload("wrong text base"),
        Fault::Large => *error == E::Payload("too large"),
        Fault::ControlMissing
        | Fault::ControlPlain
        | Fault::ControlTwice
        | Fault::ControlNotLast
        | Fault::ControlNoKeys
        | Fault::ControlUnaligned => matches!(error, E::Keys(_)),
        Fault::ControlNested => *error == E::Keys("more than one control device tree"),
    }
}

fn count(image: &[u8], wanted: &[u8]) -> usize {
    image
        .windows(wanted.len())
        .filter(|window| window == &wanted)
        .count()
}

pub struct Places {
    pub payload: Range<usize>,
    pub values: Vec<Range<usize>>,
}

pub fn places(image: &[u8]) -> Places {
    let flat = read(image).expect("the second reader takes a built image");
    let mut path = Vec::new();
    let mut payload = 0..0;
    let mut values = Vec::new();
    for event in &flat.events {
        match event {
            Event::Begin(name) => path.push(*name),
            Event::End => {
                path.pop();
            }
            Event::Property("data", at, length) if path == ["", "images", "kernel-1"] => {
                payload = *at..at + length;
            }
            Event::Property("value", at, length) if path.len() == 4 => {
                values.push(*at..at + length);
            }
            Event::Property(..) => {}
        }
    }
    Places { payload, values }
}

pub fn accepted(plan: &Plan, built: &Built) -> Fit {
    let image = &built.image;
    let fit = Fit::open(image).expect("a sound image is opened");
    let places = places(image);
    assert_eq!(fit.payload, places.payload);
    assert_eq!(fit.sha256, sha256(image));
    assert_eq!(fit.keys, built.keys);
    assert_eq!(fit.stamp.at, plan.stamp);
    assert_eq!(fit.stamp.sequence, plan.sequence);
    assert_eq!(fit.stamp.slot, plan.slot);
    assert_eq!(fit.stamp.label, plan.label);
    assert_eq!(fit.stamp.id, built.id);
    assert!(fit.payload.len() <= PAYLOAD_LIMIT);
    assert!(image[built.total..].iter().all(|byte| *byte == 0));
    fit
}

pub fn variant(plan: &Plan, built: &Built, fit: &Fit) -> Vec<u8> {
    let image = &built.image;
    let places = places(image);
    let other = fit
        .variant(image, plan.slot.other())
        .expect("the other variant is derived");
    let stamp = places.payload.start + plan.stamp;
    let free = |at: usize| {
        at == stamp + 20
            || (stamp + 32..stamp + STAMP_LEN).contains(&at)
            || places.values.iter().any(|value| value.contains(&at))
    };
    assert_eq!(other.len(), SIZE);
    for (at, (old, new)) in image.iter().zip(&other).enumerate() {
        assert!(old == new || free(at), "the variant differs at {at}");
    }
    let opened = Fit::open(&other).expect("the other variant is opened");
    assert_eq!(opened.stamp.slot, plan.slot.other());
    assert_eq!(opened.stamp.sequence, plan.sequence);
    assert_eq!(opened.stamp.label, plan.label);
    assert_eq!(opened.keys, fit.keys);
    assert_eq!(opened.payload, fit.payload);
    assert_ne!(opened.stamp.id, fit.stamp.id);
    assert_ne!(opened.sha256, fit.sha256);
    assert_eq!(
        opened.stamp.id,
        sha256(&zeroed(&other[fit.payload.clone()], plan.stamp))
    );
    assert_eq!(opened.variant(&other, plan.slot).as_deref(), Ok(&image[..]));
    assert_eq!(fit.variant(image, plan.slot).as_deref(), Ok(&image[..]));
    assert!(fit.same_build(image, &other) && opened.same_build(&other, image));
    assert!(!fit.same_build(image, image));
    assert!(fit.variant(&other, plan.slot).is_err());
    other
}

fn zeroed(payload: &[u8], stamp: usize) -> Vec<u8> {
    let mut payload = payload.to_vec();
    payload[stamp + 32..stamp + STAMP_LEN].fill(0);
    payload
}

fn flipped(built: &Built, fit: &Fit, at: usize, mask: u8) {
    let mut image = built.image.clone();
    image[at] ^= mask;
    let found = Fit::open(&image);
    if at >= built.total {
        assert_eq!(found, Err(FitError::Padding));
    } else if fit.payload.contains(&at) {
        assert!(found.is_err(), "a changed payload is opened");
    } else if let Ok(found) = found {
        assert_eq!(found.stamp, fit.stamp);
        assert_eq!(found.keys, fit.keys);
        assert_ne!(found.sha256, fit.sha256);
    }
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let plan = Plan::from(&mut source);
    let checks = source.byte();
    let built = plan.build();
    let stamps = count(&built.image, &STAMP_MAGIC);
    if plan.fault != Fault::None || stamps != 1 {
        let error = Fit::open(&built.image).expect_err("a faulty image is opened");
        assert!(
            expected(plan.fault, &error) || stamps != 1,
            "{:?} is refused as {error:?}",
            plan.fault
        );
        return;
    }
    let fit = accepted(&plan, &built);
    if checks & 1 != 0 {
        let other = variant(&plan, &built, &fit);
        if checks & 4 != 0 {
            super::bundle::pair(&plan, &built, &other);
        }
    }
    if checks & 2 != 0 {
        let at = source.u32() as usize % SIZE;
        flipped(&built, &fit, at, source.byte() | 1);
        let at = fit.payload.start + source.u32() as usize % fit.payload.len();
        flipped(&built, &fit, at, 1);
    }
}
