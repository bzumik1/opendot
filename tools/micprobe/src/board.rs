use crate::{cpld_sysfs::SysfsCheck, frame::Sku, mute::Evidence};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

const CLIENTS: &str = "bus/i2c/devices";
const NAME_LIMIT: u64 = 64;
const TI_CONVERTER: (&str, &str) = ("tlv320adc5140", "tlv320adcx140-codec");
const TI_RING: (&str, &str) = ("lp5036", "lp50xx");
const AKM_CONVERTER: &str = "ak5704";
const CONVERTERS: [&str; 4] = [TI_CONVERTER.0, "tlv320adc5120", AKM_CONVERTER, "es7243l"];
const RINGS: [&str; 3] = [TI_RING.0, "lp5018", "is31fl3246"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardVariant {
    Tlv320Adc5140Lp5036,
    Ak5704,
    Unknown,
}

pub fn admit(evidence: Evidence, board: BoardVariant) -> Evidence {
    match board {
        BoardVariant::Tlv320Adc5140Lp5036 => evidence,
        BoardVariant::Ak5704 | BoardVariant::Unknown => Evidence::NONE,
    }
}

pub fn admitted(
    evidence: Evidence,
    claimed: Sku,
    sys: &Path,
    is_sysfs: SysfsCheck,
) -> io::Result<Evidence> {
    let refused = |why| Err(io::Error::new(io::ErrorKind::Unsupported, why));
    if !evidence.complete() {
        return refused("unverified microphone mute switch");
    }
    let board = match claimed {
        Sku::Tlv320adc5140 => detect(sys, is_sysfs),
        Sku::Ak5704 => BoardVariant::Ak5704,
    };
    let evidence = admit(evidence, board);
    if !evidence.complete() {
        return refused("unverified microphone mute switch on this board variant");
    }
    Ok(evidence)
}

pub fn detect(sys: &Path, is_sysfs: SysfsCheck) -> BoardVariant {
    let Ok(clients) = clients(sys, is_sysfs) else {
        return BoardVariant::Unknown;
    };
    let fitted = |known: &[&str]| {
        clients
            .iter()
            .filter(|(name, _)| known.contains(&name.as_str()))
            .map(|(name, driver)| (name.as_str(), driver.as_deref()))
            .collect::<Vec<_>>()
    };
    let bound = |(name, driver)| (name, Some(driver));
    match (&fitted(&CONVERTERS)[..], &fitted(&RINGS)[..]) {
        ([converter], [ring]) if *converter == bound(TI_CONVERTER) && *ring == bound(TI_RING) => {
            BoardVariant::Tlv320Adc5140Lp5036
        }
        ([(AKM_CONVERTER, _)], _) => BoardVariant::Ak5704,
        _ => BoardVariant::Unknown,
    }
}

fn clients(sys: &Path, is_sysfs: SysfsCheck) -> io::Result<Vec<(String, Option<String>)>> {
    let mut clients = Vec::new();
    for entry in fs::read_dir(sys.join(CLIENTS))? {
        let client = entry?.path();
        let file = File::open(client.join("name"))?;
        if !is_sysfs(&file)? {
            return Err(io::Error::other("not sysfs"));
        }
        let mut name = String::new();
        file.take(NAME_LIMIT).read_to_string(&mut name)?;
        let driver = match fs::canonicalize(client.join("driver")) {
            Ok(driver) => driver
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        clients.push((name.trim_end_matches('\n').to_owned(), driver));
    }
    Ok(clients)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mute_sensor::Polarity;
    use std::{
        num::NonZeroU32,
        os::unix::fs::symlink,
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
    };

    static NEXT: AtomicU32 = AtomicU32::new(0);

    const TI: [(&str, &str, &str); 2] = [
        ("3-004c", "tlv320adc5140", "tlv320adcx140-codec"),
        ("0-0031", "lp5036", "lp50xx"),
    ];

    struct Sys(PathBuf);

    impl Sys {
        fn new(clients: &[(&str, &str, &str)]) -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let sys = Self(
                std::env::temp_dir().join(format!("micprobe-board-{}-{id}", std::process::id())),
            );
            fs::create_dir_all(sys.0.join(CLIENTS)).unwrap();
            sys.client("i2c-3", "11009000.i2c", "");
            for (address, name, driver) in clients {
                sys.client(address, name, driver);
            }
            sys
        }

        fn client(&self, address: &str, name: &str, driver: &str) {
            let client = self.0.join(CLIENTS).join(address);
            fs::create_dir_all(&client).unwrap();
            fs::write(client.join("name"), format!("{name}\n")).unwrap();
            if !driver.is_empty() {
                let target = self.0.join("bus/i2c/drivers").join(driver);
                fs::create_dir_all(&target).unwrap();
                symlink(target, client.join("driver")).unwrap();
            }
        }

        fn board(&self) -> BoardVariant {
            detect(&self.0, |_| Ok(true))
        }
    }

    impl Drop for Sys {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn proof(polarity: Polarity) -> Evidence {
        Evidence {
            polarity,
            latency_bound_ms: NonZeroU32::new(120),
        }
    }

    fn proofs() -> [Evidence; 2] {
        [Polarity::SetMeansMuted, Polarity::SetMeansUnmuted].map(proof)
    }

    fn untouched(_: &File) -> io::Result<bool> {
        panic!("the board was looked up")
    }

    #[test]
    fn evidence_reaches_only_the_board_it_was_taken_on() {
        for evidence in proofs() {
            assert_eq!(admit(evidence, BoardVariant::Tlv320Adc5140Lp5036), evidence);
            assert_eq!(admit(evidence, BoardVariant::Ak5704), Evidence::NONE);
            assert_eq!(admit(evidence, BoardVariant::Unknown), Evidence::NONE);
        }
    }

    #[test]
    fn a_claimed_ak5704_is_refused_with_full_evidence_and_no_lookup() {
        let sys = Sys::new(&TI);
        for evidence in proofs() {
            let refused = admitted(evidence, Sku::Ak5704, &sys.0, untouched).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
            assert!(refused.to_string().contains("board variant"));
        }
    }

    #[test]
    fn missing_or_partial_evidence_is_refused_with_no_lookup() {
        let sys = Sys::new(&TI);
        for evidence in [
            Evidence::NONE,
            Evidence {
                latency_bound_ms: None,
                ..proof(Polarity::SetMeansMuted)
            },
            proof(Polarity::Unverified),
        ] {
            for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
                let refused = admitted(evidence, sku, &sys.0, untouched).unwrap_err();
                assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
            }
        }
    }

    #[test]
    fn a_ti_claim_is_admitted_only_when_the_board_agrees() {
        let evidence = proof(Polarity::SetMeansMuted);
        let ti = Sys::new(&TI);
        assert_eq!(ti.board(), BoardVariant::Tlv320Adc5140Lp5036);
        assert_eq!(
            admitted(evidence, Sku::Tlv320adc5140, &ti.0, |_| Ok(true)).unwrap(),
            evidence
        );
        let akm = ("3-0010", "ak5704", "ak5704");
        let unbound = ("3-0010", "ak5704", "");
        let issi = ("0-0031", "is31fl3246", "is31fl3246");
        for (clients, board) in [
            (vec![akm, TI[1]], BoardVariant::Ak5704),
            (vec![unbound, TI[1]], BoardVariant::Ak5704),
            (vec![akm, issi], BoardVariant::Ak5704),
            (vec![TI[0], TI[1], akm], BoardVariant::Unknown),
            (vec![TI[0], TI[1], unbound], BoardVariant::Unknown),
            (vec![TI[0], issi], BoardVariant::Unknown),
            (
                vec![TI[0], TI[1], ("0-0032", "is31fl3246", "")],
                BoardVariant::Unknown,
            ),
            (vec![TI[0]], BoardVariant::Unknown),
            (vec![TI[1]], BoardVariant::Unknown),
            (vec![], BoardVariant::Unknown),
            (
                vec![TI[0], ("3-004d", TI[0].1, TI[0].2), TI[1]],
                BoardVariant::Unknown,
            ),
            (vec![(TI[0].0, TI[0].1, ""), TI[1]], BoardVariant::Unknown),
            (vec![TI[0], (TI[1].0, TI[1].1, "")], BoardVariant::Unknown),
            (
                vec![(TI[0].0, TI[0].1, "dummy"), TI[1]],
                BoardVariant::Unknown,
            ),
            (
                vec![("3-004c", "tlv320adc5120", TI[0].2), TI[1]],
                BoardVariant::Unknown,
            ),
        ] {
            let sys = Sys::new(&clients);
            assert_eq!(sys.board(), board, "{clients:?}");
            let refused = admitted(evidence, Sku::Tlv320adc5140, &sys.0, |_| Ok(true)).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::Unsupported, "{clients:?}");
        }
    }

    #[test]
    fn a_board_that_cannot_be_read_is_unknown() {
        let sys = Sys::new(&TI);
        assert_eq!(detect(&sys.0, |_| Ok(false)), BoardVariant::Unknown);
        assert_eq!(
            detect(&sys.0, |_| Err(io::Error::other("statfs"))),
            BoardVariant::Unknown
        );
        assert_eq!(
            detect(&sys.0.join("absent"), |_| Ok(true)),
            BoardVariant::Unknown
        );
        fs::create_dir(sys.0.join(CLIENTS).join("3-0050")).unwrap();
        assert_eq!(sys.board(), BoardVariant::Unknown);
    }
}
