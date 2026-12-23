use crate::ring_monitor::Request;
use opendot_peripherals::{
    files::Tree,
    indicator::Outcome,
    ring::{self, Chip},
    scene::{self, State},
    sysfs_ring::PanelRing,
};
use std::num::NonZeroU8;

pub(crate) fn approved(chip: Chip) -> Option<NonZeroU8> {
    match chip {
        Chip::Lp5036 => NonZeroU8::new(26),
        Chip::Is31fl3246 => None,
    }
}

pub(crate) const UNVERIFIED: &str = "unverified LED current limit";

pub(crate) enum Ceiling {
    Unverified,
    Approved(Chip, NonZeroU8),
}

pub(crate) fn ceiling() -> Result<Ceiling, String> {
    let chip = ring::discover(&Tree::new("/sys"))
        .map_err(|e| e.to_string())?
        .chip;
    Ok(match approved(chip) {
        Some(ceiling) => Ceiling::Approved(chip, ceiling),
        None => Ceiling::Unverified,
    })
}

pub(crate) fn open() -> Result<PanelRing, String> {
    match ceiling()? {
        Ceiling::Unverified => Err(UNVERIFIED.into()),
        Ceiling::Approved(chip, ceiling) => {
            PanelRing::open(chip, ceiling).map_err(|e| e.to_string())
        }
    }
}

pub(crate) fn transfer(ring: &mut PanelRing, request: Request) -> bool {
    match request {
        Request::Probe => ring.probe().is_ok(),
        Request::Show(voice) => matches!(
            ring.show(&State {
                mute: scene::Mute::Off,
                voice,
                ..State::default()
            }),
            Ok(Outcome::Shown)
        ),
        Request::Refresh => ring.refresh().is_ok(),
        Request::Release => ring.release().is_ok(),
    }
}
