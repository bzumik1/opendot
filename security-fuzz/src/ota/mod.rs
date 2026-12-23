use crate::{common::device_key, scratch::Scratch, source::Source};
use bootctl::{
    Slot,
    approved::Package,
    confirm::VerifyingKey,
    identity::{BuildIdentity, SystemId, hex},
    install::{Install, READY},
    seq,
};
use otactl::{install_stream::Prepared, measure, registry::Registry};
use std::{cell::Cell, fs, io, path::Path};

pub fn registry(data: &[u8]) {
    let mut source = Source::new(data);
    let text = if source.byte().is_multiple_of(4) {
        String::from_utf8_lossy(source.rest()).into_owned()
    } else {
        let build = |n: u8| format!("4096 {} 8192 {}", hex(&[n; 32]), hex(&[n ^ 0xff; 32]));
        let key = |n: u8| hex(&device_key(n).verifying_key().to_bytes());
        let mut text = format!("{}\n", otactl::registry::HEADER);
        for n in 0..source.below(4) as u8 {
            text.push_str(&format!("build v{n} {}\n", build(n + 1)));
        }
        text.push_str(&source.text(&[
            " ",
            "\n",
            "build ",
            "device ",
            "echo ",
            &key(1),
            &key(2),
            " simulation:/one ",
            " simulation:/two ",
            "v0 ",
            "v0",
            ",",
            "v1",
            &build(9),
            "device echo ",
            "\r\n",
        ]));
        text
    };
    let Ok(registry) = Registry::parse(&text) else {
        return;
    };
    for (at, device) in registry.devices().iter().enumerate() {
        assert!(VerifyingKey::from_bytes(&device.key).is_ok());
        assert_eq!(registry.device(&device.id), Some(device));
        assert!(registry.build(device, &device.offer).is_some());
        for version in &device.versions {
            let build = registry.build(device, version).expect("a listed version");
            assert!(build.package.identity.is_complete());
            assert_eq!(
                registry.version_of(device, &build.package.identity),
                Some(version.as_str())
            );
        }
        for other in &registry.devices()[..at] {
            assert!(other.id != device.id && other.key != device.key);
            assert!(other.transport != device.transport);
        }
    }
}

struct Images {
    place: Scratch,
    package: Package,
}

fn store(dir: &Path, data: &[u8], name: &str) -> [u8; 32] {
    let path = dir.join(name);
    fs::write(&path, data).expect("a scratch file");
    let mut file = fs::File::open(&path).expect("a scratch file");
    let (_, sha256) = measure::digest(&mut file, u64::MAX).expect("a scratch file");
    let suffix = path
        .extension()
        .expect("a suffix")
        .to_string_lossy()
        .into_owned();
    fs::rename(&path, dir.join(format!("{}.{suffix}", hex(&sha256)))).expect("a scratch file");
    sha256
}

impl Images {
    fn new() -> Self {
        let place = Scratch::new().expect("a scratch directory");
        let system = store(place.path(), &[0x5a; 4096], "system.sqfs");
        let fit = store(place.path(), &[0xa5; 700], "fit.itb");
        Self {
            place,
            package: Package {
                fit_bytes: 700,
                identity: BuildIdentity {
                    fit_sha256: fit,
                    system: SystemId {
                        bytes: 4096,
                        sha256: system,
                    },
                },
            },
        }
    }
}

thread_local! {
    static IMAGES: Images = Images::new();
}

pub fn receipt(data: &[u8]) {
    let mut source = Source::new(data);
    IMAGES.with(|images| {
        let request = Install {
            boot_id: source.array(),
            slot: source.pick(&Slot::ALL),
            seq: (source.number() as u32).clamp(1, u32::MAX - 1),
            approval_sequence: source.number().max(1),
            package: images.package,
        };
        let next = seq::next(request.seq);
        let told = match source.byte() % 8 {
            0 => next,
            1 => seq::next(next),
            2 => request.seq,
            _ => source.number() as u32,
        };
        let mut answer = if source.byte().is_multiple_of(8) {
            source.block().to_vec()
        } else {
            READY.to_vec()
        };
        let mut receipt = request.receipt(told).into_bytes();
        if source.byte().is_multiple_of(4) {
            let at = source.below(receipt.len());
            receipt[at] ^= source.byte();
        }
        if source.byte().is_multiple_of(4) {
            receipt.truncate(source.below(400));
        }
        answer.extend(receipt);
        answer.extend(source.rest());
        let expected = answer.strip_prefix(READY).and_then(|rest| {
            [next, seq::next(next)]
                .into_iter()
                .find(|n| rest == request.receipt(*n).as_bytes())
        });
        let finished = Cell::new(false);
        let mut sent = Vec::new();
        let result = Prepared::open(&request, images.place.path())
            .expect("a valid request")
            .send(&answer[..], &mut sent, || {
                finished.set(true);
                io::Result::Ok(())
            });
        assert_eq!(result.ok(), expected);
        if expected.is_some() {
            assert!(finished.get());
            assert_eq!(sent.len(), request.header().len() + 4096 + 700);
        }
        if !answer.starts_with(READY) {
            assert_eq!(
                sent,
                request.header().as_bytes(),
                "sent before the device was ready"
            );
        }
    });
}
