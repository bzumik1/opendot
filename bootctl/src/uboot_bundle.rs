use std::fmt;

use crate::Slot;
use crate::confirm::{SIGNATURE_BYTES, Signature, VerifyingKey};
use crate::identity::{hex, unhex};
use crate::uboot_fit::{Fit, FitError, LABEL_LEN, SIZE};
use sha2::{Digest, Sha256};

pub const HEADER: &str = "opendot-uboot-bundle 1";
pub const MAX_MANIFEST: usize = 2048;
pub const MAX_BL2: usize = 8;
pub const BL2_COPY_BYTES: u32 = 0x40000;
pub const BL2_LEAST_BYTES: u32 = 0x10000;
pub const BL2_PREFIX: [u8; 8] = [0x37, 0x6f, 0x67, 0xab, 0xac, 0x5b, 0x30, 0x27];
const CONTEXT: &[u8] = b"opendot uboot bundle 1\0";
pub const SIGNATURE: &str = "signature ";
pub const READY: &[u8] = b"opendot-uboot-ready 1\n";

pub fn receipt(sha256: &[u8; 32]) -> String {
    format!("opendot-uboot-staged {}\n", hex(sha256))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loader {
    pub id: [u8; 32],
    pub sha256: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bl2Build {
    pub bytes: u32,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub sequence: u32,
    pub a: Loader,
    pub b: Loader,
    pub bl2: Vec<Bl2Build>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundleError {
    TooLong,
    NotSigned,
    BadSignature,
    Malformed(&'static str),
    Length,
    Image(FitError),
    Mismatch(&'static str),
}

impl fmt::Display for BundleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BundleError::TooLong => f.write_str("bundle-too-long"),
            BundleError::NotSigned => f.write_str("bundle-not-signed"),
            BundleError::BadSignature => f.write_str("bundle-bad-signature"),
            BundleError::Malformed(what) => write!(f, "bundle-malformed: {what}"),
            BundleError::Length => f.write_str("bundle-length"),
            BundleError::Image(e) => write!(f, "loader: {e}"),
            BundleError::Mismatch(what) => write!(f, "bundle-mismatch: {what}"),
        }
    }
}

impl std::error::Error for BundleError {}

impl From<FitError> for BundleError {
    fn from(e: FitError) -> BundleError {
        BundleError::Image(e)
    }
}

impl Bl2Build {
    fn is_complete(&self) -> bool {
        (BL2_LEAST_BYTES..=BL2_COPY_BYTES).contains(&self.bytes)
    }

    pub fn is_supported(&self) -> bool {
        self.is_complete() && self.sha256.starts_with(&BL2_PREFIX)
    }
}

fn number(text: &str) -> Option<u32> {
    let value: u32 = text.parse().ok()?;
    (value.to_string() == text).then_some(value)
}

fn loader<'a>(line: Option<&'a str>, name: &str) -> Option<Loader> {
    let fields: Vec<&'a str> = line?.split(' ').collect();
    let [found, id, sha256] = fields[..] else {
        return None;
    };
    (found == name).then_some(())?;
    Some(Loader {
        id: unhex(id)?,
        sha256: unhex(sha256)?,
    })
}

impl Manifest {
    pub fn describe(image: &[u8], bl2: Vec<Bl2Build>) -> Result<Manifest, BundleError> {
        let fit = Fit::open(image)?;
        if fit.stamp.slot != Slot::B {
            return Err(BundleError::Mismatch("the image is not the b variant"));
        }
        let derived = Fit::open(&fit.variant(image, Slot::A)?)?;
        let manifest = Manifest {
            version: fit.stamp.label.clone(),
            sequence: fit.stamp.sequence,
            a: Loader {
                id: derived.stamp.id,
                sha256: derived.sha256,
            },
            b: Loader {
                id: fit.stamp.id,
                sha256: fit.sha256,
            },
            bl2,
        };
        manifest.valid().map_err(BundleError::Malformed)?;
        Ok(manifest)
    }

    pub fn loader(&self, slot: Slot) -> &Loader {
        match slot {
            Slot::A => &self.a,
            Slot::B => &self.b,
        }
    }

    fn valid(&self) -> Result<(), &'static str> {
        if self.version.is_empty()
            || self.version.len() > LABEL_LEN
            || !self
                .version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err("version");
        }
        if self.sequence == 0 {
            return Err("sequence");
        }
        let zero = [0; 32];
        if self.a.id == self.b.id || [self.a.id, self.b.id].contains(&zero) {
            return Err("build ids");
        }
        if self.bl2.is_empty() || self.bl2.len() > MAX_BL2 {
            return Err("the list of BL2 builds");
        }
        if !self.bl2.iter().all(Bl2Build::is_complete) {
            return Err("the length of a BL2 build");
        }
        Ok(())
    }

    pub fn body(&self) -> String {
        let bl2: String = self
            .bl2
            .iter()
            .map(|b| format!("bl2 {} {}\n", b.bytes, hex(&b.sha256)))
            .collect();
        format!(
            "{HEADER}\nversion {}\nsequence {}\nbytes {SIZE}\na {} {}\nb {} {}\n{bl2}",
            self.version,
            self.sequence,
            hex(&self.a.id),
            hex(&self.a.sha256),
            hex(&self.b.id),
            hex(&self.b.sha256),
        )
    }

    fn parse(body: &str) -> Result<Manifest, &'static str> {
        let mut lines = body.strip_suffix('\n').ok_or("cut")?.split('\n');
        if lines.next() != Some(HEADER) {
            return Err("first line");
        }
        let mut field = |name: &str| {
            lines
                .next()
                .and_then(|l| l.strip_prefix(name))
                .and_then(|l| l.strip_prefix(' '))
        };
        let version = field("version").ok_or("version")?.to_owned();
        let sequence = field("sequence").and_then(number).ok_or("sequence")?;
        if field("bytes").and_then(number) != Some(SIZE as u32) {
            return Err("bytes");
        }
        let a = loader(lines.next(), "a").ok_or("a")?;
        let b = loader(lines.next(), "b").ok_or("b")?;
        let mut bl2 = Vec::new();
        for line in lines {
            let (bytes, sha256) = line
                .strip_prefix("bl2 ")
                .and_then(|l| l.split_once(' '))
                .ok_or("bl2")?;
            bl2.push(Bl2Build {
                bytes: number(bytes).ok_or("bl2")?,
                sha256: unhex(sha256).ok_or("bl2")?,
            });
        }
        let manifest = Manifest {
            version,
            sequence,
            a,
            b,
            bl2,
        };
        manifest.valid()?;
        if manifest.body() != body {
            return Err("spelling");
        }
        Ok(manifest)
    }

    pub fn open(approver: &VerifyingKey, signed: &[u8]) -> Result<Manifest, BundleError> {
        if signed.len() > MAX_MANIFEST {
            return Err(BundleError::TooLong);
        }
        let text = std::str::from_utf8(signed).map_err(|_| BundleError::NotSigned)?;
        let at = text
            .rfind(&format!("\n{SIGNATURE}"))
            .ok_or(BundleError::NotSigned)?;
        let (body, last) = text.split_at(at + 1);
        let signature: [u8; SIGNATURE_BYTES] = last
            .strip_prefix(SIGNATURE)
            .and_then(|l| l.strip_suffix('\n'))
            .and_then(unhex)
            .ok_or(BundleError::NotSigned)?;
        approver
            .verify_strict(&signed_message(body), &Signature::from_bytes(&signature))
            .map_err(|_| BundleError::BadSignature)?;
        Manifest::parse(body).map_err(BundleError::Malformed)
    }

    pub fn check(&self, image: &[u8]) -> Result<Fit, BundleError> {
        let sha256: [u8; 32] = Sha256::digest(image).into();
        if sha256 == self.a.sha256 {
            return Err(BundleError::Mismatch("the image is not the b variant"));
        }
        if sha256 != self.b.sha256 {
            return Err(BundleError::Mismatch("the image is not the signed one"));
        }
        let found = Manifest::describe(image, self.bl2.clone())?;
        if found != *self {
            return Err(BundleError::Mismatch("the image is not the signed one"));
        }
        Ok(Fit::open(image)?)
    }
}

pub fn signed_message(body: &str) -> Vec<u8> {
    [CONTEXT, body.as_bytes()].concat()
}

pub fn with_signature(body: &str, signature: &[u8; SIGNATURE_BYTES]) -> Vec<u8> {
    format!("{body}{SIGNATURE}{}\n", hex(signature)).into_bytes()
}

pub fn split(bundle: &[u8]) -> Result<(&[u8], &[u8]), BundleError> {
    let mut at = 0;
    loop {
        let rest = &bundle[at..bundle.len().min(MAX_MANIFEST)];
        let end = rest
            .iter()
            .position(|&b| b == b'\n')
            .ok_or(BundleError::NotSigned)?;
        let line = &rest[..end];
        at += end + 1;
        if line.starts_with(SIGNATURE.as_bytes()) {
            return Ok(bundle.split_at(at));
        }
    }
}

pub fn open<'a>(
    approver: &VerifyingKey,
    bundle: &'a [u8],
) -> Result<(Manifest, Fit, &'a [u8]), BundleError> {
    let (signed, image) = split(bundle)?;
    let manifest = Manifest::open(approver, signed)?;
    if image.len() != SIZE {
        return Err(BundleError::Length);
    }
    let fit = manifest.check(image)?;
    Ok((manifest, fit, image))
}

pub mod sample {
    use super::*;
    use crate::confirm::SigningKey;
    use ed25519_dalek::Signer;

    pub fn bl2() -> Bl2Build {
        let mut sha256 = [0x11; 32];
        sha256[..BL2_PREFIX.len()].copy_from_slice(&BL2_PREFIX);
        Bl2Build {
            bytes: BL2_COPY_BYTES,
            sha256,
        }
    }

    pub fn sign(key: &SigningKey, manifest: &Manifest) -> Vec<u8> {
        let body = manifest.body();
        with_signature(&body, &key.sign(&signed_message(&body)).to_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirm::SigningKey;
    use crate::uboot_fit::sample::image;
    use ed25519_dalek::Signer;

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[3; 32])
    }

    fn good() -> (Manifest, Vec<u8>) {
        let image = image(Slot::B, 7, "2026.10-7", 1, b"key");
        (
            Manifest::describe(&image, vec![sample::bl2()]).unwrap(),
            image,
        )
    }

    fn signed(body: &str) -> Vec<u8> {
        with_signature(body, &key().sign(&signed_message(body)).to_bytes())
    }

    #[test]
    fn a_signed_bundle_opens_as_a_whole() {
        let (manifest, image) = good();
        let bundle = [sample::sign(&key(), &manifest), image.clone()].concat();
        let (found, fit, body) = open(&key().verifying_key(), &bundle).unwrap();
        assert_eq!(found, manifest);
        assert_eq!(body, image);
        assert_eq!(fit.sha256, manifest.b.sha256);
        let a = fit.variant(&image, Slot::A).unwrap();
        assert_eq!(Fit::open(&a).unwrap().sha256, manifest.a.sha256);
        assert_ne!(manifest.a.id, manifest.b.id);
        for cut in [0, 1, 100, bundle.len() - SIZE, bundle.len() - 1] {
            assert!(open(&key().verifying_key(), &bundle[..cut]).is_err());
        }
        let mut long = bundle.clone();
        long.push(0);
        assert_eq!(
            open(&key().verifying_key(), &long).err(),
            Some(BundleError::Length)
        );
        let mut other = bundle;
        let last = other.len() - 1;
        other[last] = 1;
        assert_eq!(
            open(&key().verifying_key(), &other).err(),
            Some(BundleError::Mismatch("the image is not the signed one"))
        );
    }

    #[test]
    fn only_the_approver_signs_and_only_in_this_context() {
        let (manifest, _) = good();
        let body = manifest.body();
        let signed = sample::sign(&key(), &manifest);
        assert_eq!(
            Manifest::open(&key().verifying_key(), &signed).unwrap(),
            manifest
        );
        let other = SigningKey::from_bytes(&[4; 32]);
        assert_eq!(
            Manifest::open(&other.verifying_key(), &signed),
            Err(BundleError::BadSignature)
        );
        let bare = with_signature(&body, &key().sign(body.as_bytes()).to_bytes());
        assert_eq!(
            Manifest::open(&key().verifying_key(), &bare),
            Err(BundleError::BadSignature)
        );
        let kernel = with_signature(
            &body,
            &key()
                .sign(&crate::approved::signed_message(&body))
                .to_bytes(),
        );
        assert_eq!(
            Manifest::open(&key().verifying_key(), &kernel),
            Err(BundleError::BadSignature)
        );
        for at in 0..signed.len() {
            let mut bad = signed.clone();
            bad[at] ^= 1;
            assert!(Manifest::open(&key().verifying_key(), &bad).is_err());
        }
        assert_eq!(
            Manifest::open(&key().verifying_key(), body.as_bytes()),
            Err(BundleError::NotSigned)
        );
    }

    #[test]
    fn a_signed_but_malformed_manifest_is_refused() {
        let (manifest, _) = good();
        let body = manifest.body();
        let id = hex(&manifest.b.id);
        let bl2 = hex(&sample::bl2().sha256);
        let cases = [
            body.replacen("bundle 1", "bundle 2", 1),
            body.replacen("sequence 7", "sequence 07", 1),
            body.replacen("sequence 7", "sequence 0", 1),
            body.replacen("bytes 1032192", "bytes 1032193", 1),
            body.replacen("version 2026.10-7", "version ", 1),
            body.replacen("version 2026.10-7", "version 2026.10-7890", 1),
            body.replacen("version 2026.10-7", "version a b", 1),
            body.replacen(&id, &hex(&manifest.a.id), 1),
            body.replacen(&id, &id.to_uppercase(), 1),
            body.replacen(&bl2, &bl2[..16], 1),
            body.replacen("bl2 262144", "bl2 262145", 1),
            body.replacen("bl2 262144", "bl2 4096", 1),
            body.replacen(&format!("bl2 262144 {bl2}\n"), "", 1),
            format!("{body}{}", format!("bl2 262144 {bl2}\n").repeat(MAX_BL2)),
            format!("{body}extra 1\n"),
            format!("{body}\n"),
        ];
        for bad in cases {
            assert_ne!(bad, body);
            assert!(
                matches!(
                    Manifest::open(&key().verifying_key(), &signed(&bad)),
                    Err(BundleError::Malformed(_) | BundleError::TooLong)
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn another_image_or_slot_variant_is_refused() {
        let (manifest, image) = good();
        assert!(manifest.check(&image).is_ok());
        let a = Fit::open(&image).unwrap().variant(&image, Slot::A).unwrap();
        assert!(matches!(
            manifest.check(&a),
            Err(BundleError::Mismatch("the image is not the b variant"))
        ));
        let other = super::super::uboot_fit::sample::image(Slot::B, 7, "2026.10-7", 2, b"key");
        assert!(matches!(
            manifest.check(&other),
            Err(BundleError::Mismatch(_))
        ));
        assert!(Manifest::describe(&image, vec![]).is_err());
    }

    #[test]
    fn an_image_is_compared_with_the_signed_digest_before_it_is_read() {
        let (manifest, image) = good();
        for unread in [vec![0; SIZE], vec![0xff; SIZE], image[..SIZE - 1].to_vec()] {
            assert_eq!(
                manifest.check(&unread),
                Err(BundleError::Mismatch("the image is not the signed one"))
            );
        }
        let mut padded = image.clone();
        padded[SIZE - 1] ^= 1;
        assert_eq!(
            manifest.check(&padded),
            Err(BundleError::Mismatch("the image is not the signed one"))
        );
    }

    #[test]
    fn only_builds_with_the_known_bl2_prefix_are_supported() {
        let good = sample::bl2();
        assert!(good.is_supported());
        for byte in 0..BL2_PREFIX.len() {
            let mut other = good;
            other.sha256[byte] ^= 1;
            assert!(!other.is_supported());
        }
        for bytes in [0, 0xffff, BL2_COPY_BYTES + 1] {
            assert!(!Bl2Build { bytes, ..good }.is_supported());
        }
    }
}
