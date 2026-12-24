use super::bundle::approver;
use super::fdt::{Own, Shape, pack};
use super::fit::Plan;
use super::scan::hex;
use crate::source::Source;
use bootctl::{
    Slot,
    confirm::SigningKey,
    uboot_bundle::{Bl2Build, Manifest, sample},
    uboot_fit::{Fit, SIZE},
    uboot_ota::Flash,
};
use bootctl_ubi::uboot::receive;
use sha2::{Digest, Sha256};
use std::io;
use std::sync::OnceLock;

const LEB: usize = SIZE / 4;
const GUARDS: [&str; 12] = [
    "stable a erased\n",
    "stable b\n",
    "armed b\n",
    "trial a\n",
    "failed b\n",
    "unproven a\n",
    "repaired a\n",
    "none write-failed\n",
    "stable a",
    "stable a\n\n",
    "stable a \n",
    "",
];

pub(crate) struct Bundle {
    pub(crate) manifest: Manifest,
    pub(crate) signed: Vec<u8>,
    pub(crate) forged: Vec<u8>,
    pub(crate) a: Vec<u8>,
    pub(crate) b: Vec<u8>,
}

struct Kit {
    running: Vec<u8>,
    twin: Vec<u8>,
    id: [u8; 32],
    foreign: Vec<u8>,
    bundles: Vec<Bundle>,
}

pub(crate) fn bundle(sequence: u32, label: &str, fill: u8, key: &[u8]) -> Bundle {
    let b = Plan::plain(Slot::B, sequence, label, fill, key)
        .build()
        .image;
    let fit = Fit::open(&b).expect("a plain image is opened");
    let a = fit.variant(&b, Slot::A).expect("the a variant is derived");
    let manifest = Manifest::describe(&b, vec![sample::bl2()]).expect("the image is described");
    Bundle {
        signed: sample::sign(&approver(), &manifest),
        forged: sample::sign(&SigningKey::from_bytes(&[0x53; 32]), &manifest),
        manifest,
        a,
        b,
    }
}

fn kit() -> &'static Kit {
    static KIT: OnceLock<Kit> = OnceLock::new();
    KIT.get_or_init(|| {
        let same = bundle(5, "run", 0x22, b"first key");
        let running = same.a.clone();
        let mut foreign = pack(
            &Own::default().child(Own::named("chosen").text("bootargs", "quiet")),
            &Shape::default(),
        );
        foreign.resize(SIZE, 0);
        Kit {
            id: same.manifest.a.id,
            twin: same.b.clone(),
            running,
            foreign,
            bundles: vec![
                bundle(6, "next", 0x11, b"first key"),
                bundle(4, "older", 0x33, b"first key"),
                bundle(7, "keys", 0x44, b"second key"),
                same,
                bundle(5, "equal", 0x55, b"first key"),
            ],
        }
    })
}

struct Board {
    guard: String,
    committed: bool,
    running: Option<[u8; 32]>,
    a: Vec<u8>,
    b: Option<Vec<u8>>,
    bl2: [[u8; 32]; 4],
    known: bool,
    coprocessors: bool,
    failing: Option<usize>,
    stuck: Option<usize>,
    corrupt: bool,
    log: Vec<(char, usize)>,
    strays: usize,
}

impl Board {
    fn staging(&mut self, slot: Slot, leb: usize) -> Option<&mut [u8]> {
        if slot != Slot::B || leb >= 4 {
            self.strays += 1;
            return None;
        }
        let held = self.b.get_or_insert_with(|| vec![0xff; SIZE]);
        Some(&mut held[leb * LEB..(leb + 1) * LEB])
    }
}

impl Flash for Board {
    fn guard(&mut self) -> io::Result<String> {
        Ok(self.guard.clone())
    }

    fn running(&mut self) -> io::Result<Option<[u8; 32]>> {
        Ok(self.running)
    }

    fn os_committed(&mut self) -> io::Result<bool> {
        Ok(self.committed)
    }

    fn loader(&mut self, slot: Slot) -> io::Result<Vec<u8>> {
        match slot {
            Slot::A => Ok(self.a.clone()),
            Slot::B => self
                .b
                .clone()
                .ok_or_else(|| io::Error::from_raw_os_error(74)),
        }
    }

    fn erase(&mut self, slot: Slot, leb: usize) -> io::Result<()> {
        self.log.push(('e', leb));
        let stuck = self.stuck == Some(leb);
        if let Some(held) = self.staging(slot, leb)
            && !stuck
        {
            held.fill(0xff);
        }
        Ok(())
    }

    fn put(&mut self, slot: Slot, leb: usize, data: &[u8]) -> io::Result<()> {
        self.log.push(('p', leb));
        if self.failing == Some(leb) {
            return Err(io::Error::other("the write failed"));
        }
        let corrupt = self.corrupt && leb == 0;
        if let Some(held) = self.staging(slot, leb) {
            held.copy_from_slice(data);
            held[7] ^= u8::from(corrupt);
        }
        Ok(())
    }

    fn misc(&mut self) -> io::Result<Vec<u8>> {
        Ok(vec![0; 4096])
    }

    fn put_misc(&mut self, _: &[u8]) -> io::Result<()> {
        self.strays += 1;
        Ok(())
    }

    fn reserve(&mut self, _: usize) -> io::Result<Vec<u8>> {
        Ok(vec![0xff; 4096])
    }

    fn erase_reserves(&mut self) -> io::Result<()> {
        self.strays += 1;
        Ok(())
    }

    fn bl2(&mut self, _: u32) -> io::Result<[[u8; 32]; 4]> {
        Ok(self.bl2)
    }

    fn bl2_is_known(&self, _: &Bl2Build) -> bool {
        self.known
    }

    fn coprocessors_match(&mut self) -> io::Result<bool> {
        Ok(self.coprocessors)
    }
}

pub fn run(data: &[u8]) {
    let kit = kit();
    let mut source = Source::new(data);
    let chosen = usize::from(source.byte()) % kit.bundles.len();
    let bundle = &kit.bundles[chosen];
    let signer = source.byte() % 8;
    let guard = match source.byte() {
        0..=127 => "stable a\n",
        byte => GUARDS[usize::from(byte) % GUARDS.len()],
    };
    let faults = source.byte();
    let held = source.byte() % 6;
    let sent = source.byte() % 8;
    let flash = source.byte();
    let fault = |bit: u8| faults & (1 << bit) != 0;
    let mut bl2 = [sample::bl2().sha256; 4];
    if fault(1) {
        bl2[usize::from(flash) % 4][31] ^= 1;
    }
    let mut running = Some(kit.id);
    if fault(4) {
        running = None;
    }
    if fault(5) {
        running = Some(bundle.manifest.b.id);
    }
    let a = match (fault(6), fault(7)) {
        (true, _) => vec![0xff; SIZE],
        (_, true) => kit.twin.clone(),
        _ => kit.running.clone(),
    };
    let before = match held {
        0 => Some(vec![0xff; SIZE]),
        1 => None,
        2 => Some(kit.foreign.clone()),
        3 => Some(vec![0; SIZE]),
        4 => Some(bundle.b.clone()),
        _ => Some(kit.bundles[1].b.clone()),
    };
    let mut board = Board {
        guard: guard.to_owned(),
        committed: !fault(0),
        running,
        a,
        b: before.clone(),
        bl2,
        known: !fault(2),
        coprocessors: !fault(3),
        failing: (200..228)
            .contains(&flash)
            .then_some(usize::from(flash) % 4),
        stuck: (172..200)
            .contains(&flash)
            .then_some(usize::from(flash) % 4),
        corrupt: flash >= 228,
        log: Vec::new(),
        strays: 0,
    };
    let mut input = match signer {
        6 => bundle.forged.clone(),
        7 => {
            let mut signed = bundle.signed.clone();
            let at = usize::from(source.u16()) % signed.len();
            signed[at] ^= 1 << (source.byte() % 8);
            signed
        }
        _ => bundle.signed.clone(),
    };
    let image = match sent {
        5 => &bundle.a,
        _ => &bundle.b,
    };
    input.extend_from_slice(image);
    let end = input.len();
    match sent {
        4 => input[end - 1 - source.u32() as usize % SIZE] ^= 1 << (source.byte() % 8),
        6 => input.truncate(end - 1 - usize::from(source.u16())),
        7 => input.push(source.byte()),
        _ => {}
    }
    let stable = matches!(guard, "stable a\n" | "stable a erased\n");
    let ready = signer < 6 && stable && faults == 0 && chosen != 1 && held != 2;
    let gates = ready && sent < 4 && matches!(chosen, 0 | 4);
    let already = held == 4;
    let kept = (172..200).contains(&flash) && matches!(held, 3 | 5);
    let wanted = gates && (already || (flash < 200 && !kept));
    let mut output = Vec::new();
    let found = receive(
        &mut board,
        &approver().verifying_key(),
        &mut &input[..],
        &mut output,
    );
    assert_eq!(found.is_ok(), wanted, "{found:?}");
    let digest: [u8; 32] = Sha256::digest(&bundle.b).into();
    let receipt = format!("opendot-uboot-staged {}\n", hex(&digest));
    let said = match (ready, wanted) {
        (false, _) => String::new(),
        (true, false) => "opendot-uboot-ready 1\n".to_owned(),
        (true, true) => format!("opendot-uboot-ready 1\n{receipt}"),
    };
    assert_eq!(String::from_utf8_lossy(&output), said);
    assert_eq!(board.strays, 0);
    if !gates || already {
        assert!(board.log.is_empty(), "a refused bundle changes the flash");
        assert!(board.b == before);
        return;
    }
    let order = [
        ('e', 0),
        ('e', 1),
        ('e', 2),
        ('e', 3),
        ('p', 3),
        ('p', 2),
        ('p', 1),
        ('p', 0),
    ];
    assert!(order.starts_with(&board.log));
    if kept {
        assert_eq!(board.log, order[..4]);
    }
    if wanted {
        assert_eq!(board.log, order);
        assert!(board.b.as_ref() == Some(&bundle.b));
    }
}
