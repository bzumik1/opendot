use core::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::chosen::{BootInfo, ChosenError};
use crate::record::BuildId;
use crate::slot::Slot;

pub type BootId = [u8; 16];
pub type Sha256 = [u8; 32];

pub const FIT_SHA256: &str = "opendot,fit-sha256";
pub const CHOSEN_DIR: &str = "/sys/firmware/devicetree/base/chosen";
pub const BOOT_ID_FILE: &str = "/proc/sys/kernel/random/boot_id";
pub const RUNNING_SYSTEM_FILE: &str = "/etc/opendot/running-system";

const BLOCK_BYTES: u32 = 4096;
const MAX_LENGTH_DIGITS: usize = 9;
const MAX_FILE_BYTES: u64 = 4096;

#[derive(Debug)]
pub enum IdentityError {
    Chosen(ChosenError),
    NoFitIdentity,
    MalformedFitIdentity,
    NoStage1Identity,
    MalformedStage1Identity,
    MalformedManifest,
    MalformedBootId,
    StaleStage1Identity,
    SlotMismatch { uboot: Slot, stage1: Slot },
    NotBoundToUboot,
    Io(PathBuf, io::Error),
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IdentityError::Io(path, e) => write!(f, "{}: {e}", path.display()),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for IdentityError {}

impl From<ChosenError> for IdentityError {
    fn from(e: ChosenError) -> Self {
        IdentityError::Chosen(e)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemId {
    pub bytes: u32,
    pub sha256: Sha256,
}

impl SystemId {
    pub fn build_id(&self) -> BuildId {
        let mut id = [0; 8];
        id.copy_from_slice(&self.sha256[..8]);
        id
    }

    fn from_lines(bytes: &str, sha256: &str) -> Option<SystemId> {
        let bytes = bytes.strip_prefix("bytes ")?;
        if bytes.len() > MAX_LENGTH_DIGITS
            || bytes.starts_with('0')
            || !bytes.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let bytes = bytes.parse().ok()?;
        if bytes % BLOCK_BYTES != 0 {
            return None;
        }
        Some(SystemId {
            bytes,
            sha256: unhex(sha256.strip_prefix("sha256 ")?)?,
        })
    }

    pub fn from_manifest(text: &str) -> Result<SystemId, IdentityError> {
        let [format, policy, bytes, sha256] =
            lines(text).ok_or(IdentityError::MalformedManifest)?;
        if format != "format 1" {
            return Err(IdentityError::MalformedManifest);
        }
        if policy != "slot-policy uboot" {
            return Err(IdentityError::NotBoundToUboot);
        }
        SystemId::from_lines(bytes, sha256).ok_or(IdentityError::MalformedManifest)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildIdentity {
    pub fit_sha256: Sha256,
    pub system: SystemId,
}

impl BuildIdentity {
    pub fn is_complete(&self) -> bool {
        self.fit_sha256 != [0; 32] && self.system.build_id() != [0; 8] && self.system.bytes != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunningSystem {
    boot: BootInfo,
    boot_id: BootId,
    build: BuildIdentity,
}

impl RunningSystem {
    pub fn from_parts<'a, F>(
        chosen: F,
        boot_id: &str,
        stage1: &str,
    ) -> Result<RunningSystem, IdentityError>
    where
        F: Fn(&str) -> Option<&'a [u8]>,
    {
        let boot = BootInfo::from_chosen(&chosen)?;
        let boot_id = parse_boot_id(boot_id).ok_or(IdentityError::MalformedBootId)?;
        let (stage1_boot_id, slot, system) = parse_stage1(stage1)?;
        if stage1_boot_id != boot_id {
            return Err(IdentityError::StaleStage1Identity);
        }
        if slot != boot.slot {
            return Err(IdentityError::SlotMismatch {
                uboot: boot.slot,
                stage1: slot,
            });
        }
        let fit: Sha256 = chosen(FIT_SHA256)
            .ok_or(IdentityError::NoFitIdentity)?
            .try_into()
            .map_err(|_| IdentityError::MalformedFitIdentity)?;
        if fit == [0; 32] {
            return Err(IdentityError::MalformedFitIdentity);
        }
        Ok(RunningSystem {
            boot,
            boot_id,
            build: BuildIdentity {
                fit_sha256: fit,
                system,
            },
        })
    }

    pub fn read_from(
        chosen_dir: &Path,
        boot_id_file: &Path,
        stage1_file: &Path,
    ) -> Result<RunningSystem, IdentityError> {
        let mut props = Vec::new();
        for entry in fs::read_dir(chosen_dir)
            .map_err(|e| IdentityError::Io(chosen_dir.to_owned(), e))?
            .flatten()
        {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with("opendot,") {
                props.push((name, read_small(&entry.path())?));
            }
        }
        let boot_id = read_text(boot_id_file)?;
        let stage1 = match read_text(stage1_file) {
            Err(IdentityError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound => {
                return Err(IdentityError::NoStage1Identity);
            }
            other => other?,
        };
        RunningSystem::from_parts(
            |name| {
                props
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| v.as_slice())
            },
            &boot_id,
            &stage1,
        )
    }

    pub fn read() -> Result<RunningSystem, IdentityError> {
        RunningSystem::read_from(
            Path::new(CHOSEN_DIR),
            Path::new(BOOT_ID_FILE),
            Path::new(RUNNING_SYSTEM_FILE),
        )
    }

    pub(crate) fn claimed(boot: BootInfo, boot_id: BootId, build: BuildIdentity) -> RunningSystem {
        RunningSystem {
            boot,
            boot_id,
            build,
        }
    }

    pub fn boot(&self) -> &BootInfo {
        &self.boot
    }

    pub fn boot_id(&self) -> &BootId {
        &self.boot_id
    }

    pub fn build(&self) -> &BuildIdentity {
        &self.build
    }
}

fn read_small(path: &Path) -> Result<Vec<u8>, IdentityError> {
    let io = |e| IdentityError::Io(path.to_owned(), e);
    let mut data = Vec::new();
    File::open(path)
        .map_err(io)?
        .take(MAX_FILE_BYTES)
        .read_to_end(&mut data)
        .map_err(io)?;
    Ok(data)
}

fn read_text(path: &Path) -> Result<String, IdentityError> {
    String::from_utf8(read_small(path)?).map_err(|_| {
        IdentityError::Io(path.to_owned(), io::Error::from(io::ErrorKind::InvalidData))
    })
}

pub(crate) fn lines<const N: usize>(text: &str) -> Option<[&str; N]> {
    text.strip_suffix('\n')?
        .split('\n')
        .collect::<Vec<_>>()
        .try_into()
        .ok()
}

fn parse_stage1(text: &str) -> Result<(BootId, Slot, SystemId), IdentityError> {
    const BAD: IdentityError = IdentityError::MalformedStage1Identity;
    let [format, boot_id, slot, policy, bytes, sha256] = lines(text).ok_or(BAD)?;
    if format != "format 1" {
        return Err(BAD);
    }
    let boot_id = boot_id
        .strip_prefix("boot-id ")
        .and_then(parse_uuid)
        .ok_or(BAD)?;
    let slot = slot
        .strip_prefix("slot ")
        .and_then(Slot::from_letter)
        .ok_or(BAD)?;
    if policy != "slot-policy uboot" {
        return Err(IdentityError::NotBoundToUboot);
    }
    let system = SystemId::from_lines(bytes, sha256).ok_or(BAD)?;
    Ok((boot_id, slot, system))
}

fn parse_boot_id(text: &str) -> Option<BootId> {
    parse_uuid(text.strip_suffix('\n').unwrap_or(text))
}

pub(crate) fn parse_uuid(text: &str) -> Option<BootId> {
    let groups: Vec<&str> = text.split('-').collect();
    if groups.iter().map(|g| g.len()).ne([8, 4, 4, 4, 12]) {
        return None;
    }
    unhex(&groups.concat())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != 2 * N || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}
