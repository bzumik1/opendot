use opendot_speaker_dsp::{
    MAX_BYTES, Rate, Refusal, Source, Tuning, checksum_line, decibels, high_pass,
};
use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

const PRIVATE: u32 = 0o600;
const RESPONSE_RATE: f64 = 96_000.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sealed {
    pub text: String,
    pub source: Source,
    pub checksum: String,
}

pub fn name(source: Source) -> &'static str {
    match source {
        Source::Measured => "measured",
        Source::DeviceLocal => "device-local",
    }
}

pub fn read_up_to(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let file =
        File::open(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let about = file
        .metadata()
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if !about.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(bytes)
}

fn outcome(bytes: &[u8], rate: Rate) -> Result<Source, Refusal> {
    Tuning::load(Ok(bytes.to_vec()), rate).outcome()
}

pub fn seal_text(draft: &str) -> Result<Sealed, String> {
    if draft.len() > MAX_BYTES {
        return Err("the draft is larger than 16 KiB".into());
    }
    if draft.lines().any(|line| line.starts_with("sha256")) {
        return Err("the draft already has a sha256 line".into());
    }
    let mut body = draft.to_owned();
    if !body.ends_with('\n') {
        body.push('\n');
    }
    let line = checksum_line(&body);
    let checksum = line
        .trim_end()
        .strip_prefix("sha256 ")
        .unwrap_or_default()
        .to_owned();
    let text = format!("{body}{line}");
    let mut source = None;
    for rate in Rate::ALL {
        let known = outcome(text.as_bytes(), rate)
            .map_err(|reason| format!("refused at {} Hz: {reason}", rate.hz()))?;
        source = Some(known);
    }
    let source = source.ok_or("no sample rate was checked")?;
    Ok(Sealed {
        text,
        source,
        checksum,
    })
}

pub fn in_checkout(output: &Path) -> Result<bool, String> {
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = fs::canonicalize(parent)
        .map_err(|error| format!("cannot resolve the folder of the output: {error}"))?;
    for folder in parent.ancestors() {
        match fs::symlink_metadata(folder.join(".git")) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot look for .git: {error}")),
        }
    }
    Ok(false)
}

pub fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE)
        .open(path)
        .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    let done = file
        .set_permissions(Permissions::from_mode(PRIVATE))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| file.sync_all());
    if let Err(error) = done {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(format!("cannot write {}: {error}", path.display()));
    }
    Ok(())
}

pub fn seal_file(draft: &Path, output: &Path) -> Result<Sealed, String> {
    let bytes = read_up_to(draft, MAX_BYTES + 1)?;
    let text = String::from_utf8(bytes).map_err(|_| "the draft is not UTF-8 text")?;
    let sealed = seal_text(&text)?;
    if sealed.source == Source::DeviceLocal && in_checkout(output)? {
        return Err("a device-local profile must not be written inside a Git checkout".into());
    }
    write_new(output, sealed.text.as_bytes())?;
    Ok(sealed)
}

pub fn check_bytes(bytes: &[u8]) -> (bool, Vec<String>) {
    let mut lines = Vec::new();
    let mut accepted = true;
    let checksum = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.trim_end().rsplit_once("\nsha256 "))
        .map(|(_, sum)| sum.to_owned())
        .unwrap_or_default();
    for rate in Rate::ALL {
        let hz = rate.hz();
        match outcome(bytes, rate) {
            Ok(source) => lines.push(format!(
                "{hz} Hz: accepted, source {}, sha256 {checksum}",
                name(source)
            )),
            Err(reason) => {
                accepted = false;
                lines.push(format!("{hz} Hz: refused, {reason}"));
            }
        }
    }
    (accepted, lines)
}

pub fn check_file(path: &Path) -> Result<(bool, Vec<String>), String> {
    let bytes = read_up_to(path, MAX_BYTES + 1)?;
    let (accepted, mut lines) = check_bytes(&bytes);
    let mode = fs::metadata(path).map(|about| about.mode() & 0o7777);
    if mode.is_ok_and(|mode| mode != PRIVATE) {
        lines.push("note: the file mode is not 0600, the device will refuse it".into());
    }
    Ok((accepted, lines))
}

pub fn response(bytes: &[u8], percent: u8) -> Result<String, String> {
    let tuning = Tuning::load(Ok(bytes.to_vec()), Rate::Hz96000);
    match tuning.outcome() {
        Err(reason) => return Err(format!("refused: {reason}")),
        Ok(Source::DeviceLocal) => {
            return Err("refused: the response of a device-local profile is not printed".into());
        }
        Ok(Source::Measured) => {}
    }
    let pass = high_pass(RESPONSE_RATE);
    let mut text = String::from("hz,equaliser_db,with_high_pass_db\n");
    let points = (0..)
        .map(|k| 20.0 * 2f64.powf(f64::from(k) / 12.0))
        .take_while(|hz| *hz <= 20_000.0);
    for hz in points {
        let equaliser = tuning.decibels(percent, hz);
        let with_pass = equaliser
            + pass
                .iter()
                .map(|section| decibels(section.response(RESPONSE_RATE, hz)))
                .sum::<f64>();
        text.push_str(&format!("{hz:.2},{equaliser:.2},{with_pass:.2}\n"));
    }
    Ok(text)
}
