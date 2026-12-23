use bootctl::{
    chosen::{BootInfo, BootReason},
    confirm::SigningKey,
    identity::{BootId, BuildIdentity, RunningSystem, Sha256, SystemId, hex},
    record::BuildId,
};

pub fn device_key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

pub fn identity(build: BuildId) -> BuildIdentity {
    let mut sha256: Sha256 = [0; 32];
    for (at, byte) in sha256.iter_mut().enumerate() {
        *byte = build[at % build.len()];
    }
    BuildIdentity {
        fit_sha256: sha256.map(|b| b ^ 0xa5),
        system: SystemId {
            bytes: 73_728,
            sha256,
        },
    }
}

pub fn uuid(id: &BootId) -> String {
    let h = hex(id);
    [&h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]].join("-")
}

pub fn chosen(boot: &BootInfo, fit: &Sha256) -> [(&'static str, Vec<u8>); 6] {
    [
        ("opendot,slot", format!("{}\0", boot.slot).into_bytes()),
        (
            "opendot,boot-reason",
            format!("{}\0", boot.reason.name()).into_bytes(),
        ),
        (
            "opendot,trial",
            u32::from(boot.trial).to_be_bytes().to_vec(),
        ),
        ("opendot,fail-count", boot.fail_count.to_be_bytes().to_vec()),
        ("opendot,record-seq", boot.record_seq.to_be_bytes().to_vec()),
        ("opendot,fit-sha256", fit.to_vec()),
    ]
}

pub fn stage1(boot: &BootInfo, id: &BootId, system: &SystemId) -> String {
    format!(
        "format 1\nboot-id {}\nslot {}\nslot-policy uboot\nbytes {}\nsha256 {}\n",
        uuid(id),
        boot.slot,
        system.bytes,
        hex(&system.sha256)
    )
}

pub fn running(boot: &BootInfo, id: &BootId, build: &BuildIdentity) -> RunningSystem {
    let properties = chosen(boot, &build.fit_sha256);
    RunningSystem::from_parts(
        |name| {
            properties
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, value)| value.as_slice())
        },
        &format!("{}\n", uuid(id)),
        &stage1(boot, id, &build.system),
    )
    .expect("a consistent running system")
}

pub fn supervisor_text(running: &RunningSystem) -> String {
    let boot = running.boot();
    format!(
        "format 2\nboot-id {}\nslot {}\ntrial {}\nchecked 200.00\nalive 1\nnetwork 1\nfeed 1\n\
         keepalive ok\nkeepalive-failures 0\nfed 200.01\ndeadline 300\nconfirmed {}\n\
         commit-deadline {}\ncommitted never\nexpired 0\nend\n",
        uuid(running.boot_id()),
        boot.slot,
        u8::from(boot.trial),
        if boot.trial { "26.10" } else { "never" },
        if boot.reason == BootReason::Trial {
            "900"
        } else {
            "none"
        }
    )
}
