use super::fit::{Built, Plan};
use super::scan::{Scan, hex, wide};
use crate::source::Source;
use bootctl::{
    Slot,
    confirm::SigningKey,
    uboot_bundle::{self, Bl2Build, BundleError, Loader, Manifest, sample, split},
    uboot_fit::Fit,
};
use bootctl_ubi::uboot::read_manifest;
use ed25519_dalek::Signer;
use sha2::{Digest, Sha256};

const CONTEXT: &[u8] = b"opendot uboot bundle 1\0";
const LONGEST: usize = 2048;

pub fn approver() -> SigningKey {
    SigningKey::from_bytes(&[0x51; 32])
}

fn stranger() -> SigningKey {
    SigningKey::from_bytes(&[0x52; 32])
}

fn label(text: &str) -> bool {
    (1..=11).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn sound(manifest: &Manifest) -> bool {
    label(&manifest.version)
        && manifest.sequence != 0
        && manifest.a.id != manifest.b.id
        && manifest.a.id != [0; 32]
        && manifest.b.id != [0; 32]
        && (1..=8).contains(&manifest.bl2.len())
        && manifest
            .bl2
            .iter()
            .all(|build| (0x10000..=0x40000).contains(&build.bytes))
}

pub fn reference(body: &str) -> Option<Manifest> {
    let mut scan = Scan(body);
    scan.word("opendot-uboot-bundle 1\nversion ")?;
    let version = scan.until(&['\n']).to_owned();
    scan.word("\nsequence ")?;
    let sequence = scan.number()?;
    scan.word("\nbytes 1032192\n")?;
    let mut loader = |name: &str| {
        scan.word(name)?;
        let id = scan.hex()?;
        scan.word(" ")?;
        let sha256 = scan.hex()?;
        scan.word("\n")?;
        Some(Loader { id, sha256 })
    };
    let a = loader("a ")?;
    let b = loader("b ")?;
    let mut bl2 = Vec::new();
    while !scan.done() {
        scan.word("bl2 ")?;
        let bytes = scan.number()?;
        scan.word(" ")?;
        let sha256 = scan.hex()?;
        scan.word("\n")?;
        bl2.push(Bl2Build { bytes, sha256 });
    }
    let manifest = Manifest {
        version,
        sequence,
        a,
        b,
        bl2,
    };
    sound(&manifest).then_some(manifest)
}

fn spelled(manifest: &Manifest) -> String {
    let mut body = format!(
        "opendot-uboot-bundle 1\nversion {}\nsequence {}\nbytes 1032192\n",
        manifest.version, manifest.sequence
    );
    for (name, loader) in [("a", &manifest.a), ("b", &manifest.b)] {
        body += &format!("{name} {} {}\n", hex(&loader.id), hex(&loader.sha256));
    }
    for build in &manifest.bl2 {
        body += &format!("bl2 {} {}\n", build.bytes, hex(&build.sha256));
    }
    body
}

fn drawn(source: &mut Source<'_>) -> Manifest {
    let versions = [
        "2026.10-7",
        "v",
        "a.b_c-d",
        "abcdefghijk",
        "abcdefghijkl",
        "",
        "a b",
        "é",
        "a\tb",
    ];
    let version = match source.byte() {
        byte @ 0..=31 => versions[usize::from(byte) % versions.len()].to_owned(),
        _ => String::from_utf8_lossy(source.block()).replace('\n', "n"),
    };
    let sequence = source.number() as u32;
    let loader = |source: &mut Source<'_>| Loader {
        id: wide(source.block()),
        sha256: wide(source.block()),
    };
    let a = loader(source);
    let b = loader(source);
    let builds = usize::from(source.byte() % 11);
    let sizes = [0x40000, 0x10000, 0x20000, 0xffff, 0x40001, 0, u32::MAX];
    let bl2 = (0..builds)
        .map(|_| Bl2Build {
            bytes: match source.byte() {
                byte @ 0..=127 => sizes[usize::from(byte) % sizes.len()],
                _ => source.number() as u32,
            },
            sha256: wide(source.block()),
        })
        .collect();
    Manifest {
        version,
        sequence,
        a,
        b,
        bl2,
    }
}

fn respelled(body: &str, source: &mut Source<'_>) -> Vec<u8> {
    let mut text = body.as_bytes().to_vec();
    let at = usize::from(source.u16()) % (text.len() + 1);
    match source.byte() % 12 {
        0 => {
            text.pop();
        }
        1 => text.insert(at, b'\r'),
        2 => text.insert(at, b' '),
        3 => text.insert(at, b'\n'),
        4 => text.insert(at, b'0'),
        5 => text.insert(at, b'+'),
        6 => text.truncate(at),
        7 => {
            if let Some(byte) = text.get_mut(at) {
                *byte = byte.to_ascii_uppercase();
            }
        }
        8 => text.extend_from_slice(b"extra 1\n"),
        9 => {
            let lines: Vec<&str> = body.split_inclusive('\n').collect();
            let (first, second) = (at % lines.len(), usize::from(source.byte()) % lines.len());
            let mut moved = lines.clone();
            moved.swap(first, second);
            text = moved.concat().into_bytes();
        }
        10 => {
            if let Some(byte) = text.get_mut(at) {
                *byte = source.byte();
            }
        }
        _ => text.insert(at, 0xff),
    }
    text
}

fn framed(body: &[u8], signature: &[u8; 64], capital: bool) -> Vec<u8> {
    let mut signature = hex(signature);
    if capital {
        signature = signature.to_uppercase();
    }
    [body, b"signature ", signature.as_bytes(), b"\n"].concat()
}

fn expected(body: &[u8], signed: &[u8]) -> Result<Manifest, BundleError> {
    if signed.len() > LONGEST {
        return Err(BundleError::TooLong);
    }
    let Ok(text) = std::str::from_utf8(body) else {
        return Err(BundleError::NotSigned);
    };
    if !text.ends_with('\n') {
        return Err(BundleError::NotSigned);
    }
    reference(text).ok_or(BundleError::Malformed(""))
}

fn same(found: &Result<Manifest, BundleError>, wanted: &Result<Manifest, BundleError>) -> bool {
    match (found, wanted) {
        (Err(BundleError::Malformed(_)), Err(BundleError::Malformed(_))) => true,
        _ => found == wanted,
    }
}

fn framing(bundle: &[u8]) -> Option<usize> {
    let mut at = 0;
    for line in bundle[..bundle.len().min(LONGEST)].split_inclusive(|byte| *byte == b'\n') {
        if !line.ends_with(b"\n") {
            return None;
        }
        at += line.len();
        if line.starts_with(b"signature ") {
            return Some(at);
        }
    }
    None
}

fn framed_alike(bundle: &[u8]) {
    let wanted = framing(bundle);
    match split(bundle) {
        Ok((signed, image)) => {
            assert_eq!(Some(signed.len()), wanted);
            assert_eq!([signed, image].concat(), bundle);
        }
        Err(error) => {
            assert_eq!(error, BundleError::NotSigned);
            assert_eq!(wanted, None);
        }
    }
    let mut reader = bundle;
    match read_manifest(&mut reader) {
        Ok(signed) => {
            assert_eq!(Some(signed.len()), wanted);
            assert_eq!(signed, bundle[..signed.len()]);
            assert_eq!(reader, &bundle[signed.len()..]);
        }
        Err(_) => assert_eq!(wanted, None),
    }
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let mode = source.byte();
    let key = approver();
    let public = key.verifying_key();
    let mut drawn_sound = None;
    let body = match mode % 4 {
        0 => {
            let manifest = drawn(&mut source);
            let body = spelled(&manifest);
            if sound(&manifest) {
                assert_eq!(manifest.body(), body);
            }
            drawn_sound = Some((sound(&manifest), manifest));
            body.into_bytes()
        }
        1 => respelled(&spelled(&drawn(&mut source)), &mut source),
        _ => source.rest().to_vec(),
    };
    let sign = |key: &SigningKey, context: &[u8]| key.sign(&[context, &body].concat()).to_bytes();
    let fault = (mode >> 2) % 8;
    let mut signature = match fault {
        1 => sign(&stranger(), CONTEXT),
        2 => sign(&key, b"opendot uboot statement 1\0"),
        3 => sign(&key, b""),
        _ => sign(&key, CONTEXT),
    };
    if fault == 4 {
        signature[usize::from(mode) % 64] ^= 1 << (mode % 7);
    }
    let signed = framed(&body, &signature, fault == 5);
    let found = Manifest::open(&public, &signed);
    let plain = expected(&body, &signed);
    let wanted = match (&plain, fault) {
        (Err(BundleError::TooLong | BundleError::NotSigned), _) => plain.clone(),
        (_, 1..=4) => Err(BundleError::BadSignature),
        (_, 5) => Err(BundleError::NotSigned),
        _ => plain.clone(),
    };
    assert!(same(&found, &wanted), "{found:?} is not {wanted:?}");
    if let Some((sound, manifest)) = drawn_sound {
        assert_eq!(plain.as_ref().ok(), sound.then_some(&manifest));
    }
    if let Ok(manifest) = &found {
        assert_eq!(sample::sign(&key, manifest), signed);
        assert_eq!(
            Manifest::open(&stranger().verifying_key(), &signed),
            Err(BundleError::BadSignature)
        );
        let mut cut = signed.clone();
        cut.pop();
        assert_eq!(Manifest::open(&public, &cut), Err(BundleError::NotSigned));
        let bundle = [&signed[..], &[0]].concat();
        assert_eq!(
            uboot_bundle::open(&public, &bundle).err(),
            Some(BundleError::Length)
        );
    }
    framed_alike(&signed);
    framed_alike(&body);
    framed_alike(&[&body[..], &signed].concat());
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn pair(plan: &Plan, built: &Built, other: &[u8]) {
    let (a, b) = match plan.slot {
        Slot::A => (&built.image[..], other),
        Slot::B => (other, &built.image[..]),
    };
    let key = approver();
    let public = key.verifying_key();
    let builds = vec![sample::bl2()];
    let manifest = Manifest::describe(b, builds.clone()).expect("the b variant is described");
    let ids = [a, b].map(|image| Fit::open(image).expect("a variant is opened").stamp.id);
    assert_eq!(manifest.version, plan.label);
    assert_eq!(manifest.sequence, plan.sequence);
    assert_eq!((manifest.a.id, manifest.a.sha256), (ids[0], sha256(a)));
    assert_eq!((manifest.b.id, manifest.b.sha256), (ids[1], sha256(b)));
    assert_eq!(ids[usize::from(plan.slot.index())], built.id);
    assert_eq!(reference(&manifest.body()).as_ref(), Some(&manifest));
    assert!(matches!(
        Manifest::describe(a, builds),
        Err(BundleError::Mismatch(_))
    ));
    let signed = sample::sign(&key, &manifest);
    let bundle = [&signed[..], b].concat();
    let (opened, fit, image) = uboot_bundle::open(&public, &bundle).expect("the bundle is opened");
    assert_eq!(opened, manifest);
    assert_eq!(image, b);
    assert_eq!(fit.sha256, manifest.b.sha256);
    assert!(matches!(
        uboot_bundle::open(&public, &[&signed[..], a].concat()),
        Err(BundleError::Mismatch(_))
    ));
    assert_eq!(
        uboot_bundle::open(&stranger().verifying_key(), &bundle).err(),
        Some(BundleError::BadSignature)
    );
    let mut changed = b.to_vec();
    changed[plan.stamp * 7 % built.total] ^= 1;
    assert!(matches!(
        manifest.check(&changed),
        Err(BundleError::Mismatch(_))
    ));
    let mut later = manifest.clone();
    later.sequence = later.sequence.wrapping_add(1).max(1);
    assert!(matches!(later.check(b), Err(BundleError::Mismatch(_))));
}
