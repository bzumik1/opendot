use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use bootctl::confirm::{SIGNATURE_BYTES, VerifyingKey};
use bootctl::identity::{hex, unhex};
use bootctl::slot::Slot;
use bootctl::uboot_bundle::{self, BL2_COPY_BYTES, BL2_LEAST_BYTES, Bl2Build, Manifest};
use bootctl::uboot_fit::{self, Fit};
use sha2::{Digest, Sha256};

pub const BL2_COPIES: usize = 4;
const CONTROLLER_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Pair {
    pub a: Vec<u8>,
    pub b: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    New,
    Existing,
}

pub fn pack(payload: &[u8], label: &str, sequence: u32, timestamp: u32) -> Result<Pair, String> {
    let mut payload = payload.to_vec();
    uboot_fit::stamp(&mut payload, Slot::B, sequence, label).map_err(|e| e.to_string())?;
    let b = uboot_fit::pack(&uboot_fit::plain_template(), &payload, timestamp)
        .map_err(|e| e.to_string())?;
    pair(b)
}

fn pair(b: Vec<u8>) -> Result<Pair, String> {
    uboot_fit::require_linux(&b).map_err(|e| e.to_string())?;
    let fit = Fit::open(&b).map_err(|e| e.to_string())?;
    let a = fit.variant(&b, Slot::A).map_err(|e| e.to_string())?;
    let derived = Fit::open(&a).map_err(|e| e.to_string())?;
    if derived.stamp.id == fit.stamp.id || !derived.same_build(&a, &b) {
        return Err("the slot variants are not a pair".to_owned());
    }
    Ok(Pair { a, b })
}

pub fn describe(image: &[u8]) -> Result<String, String> {
    let fit = Fit::open(image).map_err(|e| e.to_string())?;
    Ok(format!(
        "slot {}\nlabel {}\nsequence {}\nbuild {}\nsha256 {}\nkeys {}\npayload {}\n",
        fit.stamp.slot,
        fit.stamp.label,
        fit.stamp.sequence,
        hex(&fit.stamp.id),
        hex(&fit.sha256),
        hex(&fit.keys),
        fit.payload.len(),
    ))
}

fn build_of(copy: &[u8], bytes: usize) -> Bl2Build {
    Bl2Build {
        bytes: bytes as u32,
        sha256: Sha256::digest(&copy[..bytes]).into(),
    }
}

pub fn measure_bl2(copies: &[Vec<u8>]) -> Result<Bl2Build, String> {
    if copies.len() != BL2_COPIES {
        return Err(format!("{BL2_COPIES} copies are needed"));
    }
    if copies.iter().any(|c| c.len() != BL2_COPY_BYTES as usize) {
        return Err(format!("a copy is not {BL2_COPY_BYTES} bytes long"));
    }
    let copy = &copies[0];
    let mut lengths = vec![copy.len()];
    for filler in [0xff, 0] {
        let used = copy
            .iter()
            .rposition(|&b| b != filler)
            .map_or(0, |at| at + 1);
        for step in [1, 4, 16, 512, 2048, 4096] {
            lengths.push(used.next_multiple_of(step));
        }
    }
    let found = lengths
        .iter()
        .filter(|&&bytes| bytes >= BL2_LEAST_BYTES as usize)
        .map(|&bytes| build_of(copy, bytes))
        .find(Bl2Build::is_supported)
        .ok_or_else(|| {
            format!(
                "not the supported BL2; the whole copy has the SHA-256 {}",
                hex(&build_of(copy, copy.len()).sha256)
            )
        })?;
    let same = copies
        .iter()
        .all(|c| build_of(c, found.bytes as usize) == found);
    if !same {
        return Err("the copies differ".to_owned());
    }
    Ok(found)
}

pub fn read_bl2_list(text: &str) -> Result<Vec<Bl2Build>, String> {
    let mut list = Vec::new();
    for line in text.lines() {
        let build = line
            .strip_prefix("bl2 ")
            .and_then(|l| l.split_once(' '))
            .and_then(|(bytes, sha256)| {
                Some(Bl2Build {
                    bytes: bytes.parse().ok()?,
                    sha256: unhex(sha256)?,
                })
            })
            .ok_or_else(|| format!("not a BL2 build: {line}"))?;
        if !build.is_supported() {
            return Err(format!("not a supported BL2 build: {line}"));
        }
        list.push(build);
    }
    if list.is_empty() {
        return Err("no BL2 build is listed".to_owned());
    }
    Ok(list)
}

fn release(image: &[u8], bl2: Vec<Bl2Build>, kind: Release) -> Result<Manifest, String> {
    let manifest = Manifest::describe(image, bl2).map_err(|e| e.to_string())?;
    if kind == Release::New {
        uboot_fit::require_linux(image)
            .map_err(|e| format!("{e}; only a release that is already out takes --existing"))?;
    }
    Ok(manifest)
}

pub fn message(image: &[u8], bl2: Vec<Bl2Build>, kind: Release) -> Result<Vec<u8>, String> {
    let manifest = release(image, bl2, kind)?;
    Ok(uboot_bundle::signed_message(&manifest.body()))
}

pub fn seal(
    image: &[u8],
    bl2: Vec<Bl2Build>,
    signature: &[u8],
    approver: &VerifyingKey,
    kind: Release,
) -> Result<Vec<u8>, String> {
    let manifest = release(image, bl2, kind)?;
    let signature: &[u8; SIGNATURE_BYTES] = signature
        .try_into()
        .map_err(|_| "the signature has another length".to_owned())?;
    let signed = uboot_bundle::with_signature(&manifest.body(), signature);
    let bundle = [&signed, image].concat();
    uboot_bundle::open(approver, &bundle).map_err(|e| e.to_string())?;
    Ok(bundle)
}

pub fn ask(socket: &Path, request: &str) -> io::Result<String> {
    if request.contains('\n') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(CONTROLLER_TIMEOUT))?;
    stream.set_write_timeout(Some(CONTROLLER_TIMEOUT))?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    match answer.strip_suffix('\n') {
        Some(line) => Ok(line.to_owned()),
        None => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::confirm::SigningKey;
    use bootctl::uboot_bundle::sample;
    use ed25519_dalek::Signer;

    fn payload() -> Vec<u8> {
        uboot_fit::sample::payload(500_000, 3, b"key")
    }

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[5; 32])
    }

    #[test]
    fn one_build_becomes_a_pair_with_different_ids() {
        let pair = pack(&payload(), "2026.10", 4, 1_700_000_000).unwrap();
        let again = pack(&payload(), "2026.10", 4, 1_700_000_000).unwrap();
        assert!(pair.a == again.a && pair.b == again.b);
        let (a, b) = (Fit::open(&pair.a).unwrap(), Fit::open(&pair.b).unwrap());
        assert_eq!((a.stamp.slot, b.stamp.slot), (Slot::A, Slot::B));
        assert_ne!(a.stamp.id, b.stamp.id);
        let text = describe(&pair.a).unwrap();
        assert!(text.starts_with("slot a\nlabel 2026.10\nsequence 4\nbuild "));
        let stamped = pair.b[b.payload.clone()].to_vec();
        assert!(pack(&stamped, "2026.10", 5, 1).is_err());
        assert!(pack(&payload(), "2026.10", 0, 1).is_err());
        assert!(pack(&payload()[..1000], "2026.10", 1, 1).is_err());
        assert!(pack(&vec![0; uboot_fit::SIZE], "2026.10", 1, 1).is_err());
    }

    #[test]
    fn a_bundle_is_sealed_only_with_the_signature_of_the_approver() {
        let image = pack(&payload(), "2026.10", 4, 1).unwrap().b;
        let bl2 = vec![sample::bl2()];
        let signature = key()
            .sign(&message(&image, bl2.clone(), Release::New).unwrap())
            .to_bytes();
        let public = key().verifying_key();
        let bundle = seal(&image, bl2.clone(), &signature, &public, Release::New).unwrap();
        assert!(uboot_bundle::open(&public, &bundle).is_ok());
        let other = SigningKey::from_bytes(&[6; 32]).verifying_key();
        assert!(seal(&image, bl2.clone(), &signature, &other, Release::New).is_err());
        assert!(seal(&image, bl2.clone(), &signature[1..], &public, Release::New).is_err());
        let newer = pack(&payload(), "2026.10", 5, 1).unwrap().b;
        assert!(seal(&newer, bl2, &signature, &public, Release::New).is_err());
    }

    #[test]
    fn a_new_release_carries_linux_and_an_existing_one_is_signed_again() {
        let new = pack(&payload(), "2026.10", 4, 1).unwrap().b;
        let old = uboot_fit::sample::with_os(&new, b"u-boot\0");
        let bl2 = vec![sample::bl2()];
        let public = key().verifying_key();
        let refused = pair(old.clone()).err().unwrap();
        assert_eq!(refused, "the os of the image is not linux");
        assert!(pair(new.clone()).is_ok());
        let refused = message(&old, bl2.clone(), Release::New).unwrap_err();
        assert!(refused.contains("--existing"), "{refused}");
        for image in [&new, &old] {
            let text = message(image, bl2.clone(), Release::Existing).unwrap();
            let signature = key().sign(&text).to_bytes();
            let bundle = seal(image, bl2.clone(), &signature, &public, Release::Existing).unwrap();
            let (manifest, _, inner) = uboot_bundle::open(&public, &bundle).unwrap();
            assert_eq!(inner, &image[..]);
            assert!(manifest.check(image).is_ok());
            let strict = seal(image, bl2.clone(), &signature, &public, Release::New);
            assert_eq!(strict.is_ok(), image == &new);
        }
    }

    #[test]
    fn only_complete_supported_bl2_builds_are_listed() {
        let good = sample::bl2();
        let line = |b: &Bl2Build| format!("bl2 {} {}\n", b.bytes, hex(&b.sha256));
        assert_eq!(read_bl2_list(&line(&good)).unwrap(), vec![good]);
        let mut other = good;
        other.sha256[0] ^= 1;
        let short = Bl2Build {
            bytes: 4096,
            ..good
        };
        let cut = format!("bl2 262144 {}\n", &hex(&good.sha256)[..16]);
        for bad in [String::new(), line(&other), line(&short), cut, "\n".into()] {
            assert!(read_bl2_list(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_unknown_bl2_is_not_measured() {
        let copy = vec![7; BL2_COPY_BYTES as usize];
        let error = measure_bl2(&vec![copy.clone(); 4]).unwrap_err();
        assert!(error.starts_with("not the supported BL2"));
        assert!(measure_bl2(&vec![copy.clone(); 3]).is_err());
        assert!(measure_bl2(&vec![copy[1..].to_vec(); 4]).is_err());
    }
}
