use std::fs;
use std::path::Path;

const ARPHRD_LOOPBACK: &str = "772";

pub fn require_only_loopback(sys: &Path) -> Result<(), String> {
    let class = sys.join("class/net");
    let entries = fs::read_dir(&class).map_err(|e| format!("{}: {e}", class.display()))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", class.display()))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    if names != ["lo"] {
        return Err(format!(
            "network interfaces {names:?}, not exactly [\"lo\"]"
        ));
    }
    let lo = class.join("lo");
    let kind =
        fs::read_to_string(lo.join("type")).map_err(|e| format!("{}/type: {e}", lo.display()))?;
    if kind.trim_end_matches('\n') != ARPHRD_LOOPBACK {
        return Err(format!(
            "{}/type is {kind:?}, not {ARPHRD_LOOPBACK:?}",
            lo.display()
        ));
    }
    if lo.join("device").symlink_metadata().is_ok() {
        return Err(format!("{} has a bus device", lo.display()));
    }
    let virtual_lo = sys.join("devices/virtual/net/lo");
    let real = fs::canonicalize(&lo).map_err(|e| format!("{}: {e}", lo.display()))?;
    let want =
        fs::canonicalize(&virtual_lo).map_err(|e| format!("{}: {e}", virtual_lo.display()))?;
    if real != want {
        return Err(format!(
            "{} is {}, not {}",
            lo.display(),
            real.display(),
            want.display()
        ));
    }
    Ok(())
}
