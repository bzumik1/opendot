use std::fs;
use std::io;
use std::path::Path;

use bootctl::Slot;
use bootctl::confirm::SigningKey;
use bootctl::uboot_bundle::{Bl2Build, Manifest, sample as bundle};
use bootctl::uboot_fit::sample;

pub const BUILDS: u32 = 6;
const KEYS: &[u8] = b"lab key";

pub fn image(slot: Slot, sequence: u32) -> Vec<u8> {
    let label = format!("2026.10-{sequence}");
    sample::image(slot, sequence, &label, sequence as u8, KEYS)
}

pub fn manifest(sequence: u32, bl2: Bl2Build) -> Manifest {
    let approver = SigningKey::from_bytes(&[1; 32]);
    let described = Manifest::describe(&image(Slot::B, sequence), vec![bl2]).unwrap();
    let signed = bundle::sign(&approver, &described);
    Manifest::open(&approver.verifying_key(), &signed).unwrap()
}

pub fn export(dir: &Path) -> io::Result<()> {
    fs::create_dir(dir)?;
    for sequence in 1..=BUILDS {
        for slot in [Slot::A, Slot::B] {
            fs::write(dir.join(format!("{sequence}{slot}")), image(slot, sequence))?;
        }
    }
    Ok(())
}
