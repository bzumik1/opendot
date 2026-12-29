use crate::api::{Outcome, Stop};
use crate::core::bytes::{hex, is_hex, random, sha, text};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::SigningKey;

fn refuse<T>(message: impl Into<String>) -> Outcome<T> {
    Err(Stop::new("E_KEYS", message))
}

pub struct Seed([u8; 32]);

impl Seed {
    pub fn from_bytes(bytes: &[u8]) -> Outcome<Seed> {
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| Stop::new("E_KEYS", "A key has the wrong length."))?;
        Ok(Seed(array))
    }

    pub fn generate() -> Seed {
        let mut raw = [0u8; 32];
        raw.copy_from_slice(&random(32));
        Seed(raw)
    }

    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn public(&self) -> [u8; 32] {
        SigningKey::from_bytes(&self.0).verifying_key().to_bytes()
    }
}

impl Drop for Seed {
    fn drop(&mut self) {
        for byte in self.0.iter_mut() {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

pub fn wipe(data: &mut [u8]) {
    for byte in data.iter_mut() {
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

pub fn normal_mac(value: &str) -> Outcome<String> {
    let digits: String = value
        .trim()
        .to_uppercase()
        .chars()
        .filter(|c| *c != ':' && *c != '-')
        .collect();
    let valid = digits.len() == 12
        && digits
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'));
    if !valid {
        return refuse("A Wi-Fi address has twelve digits from 0-9 and A-F.");
    }
    let first = u8::from_str_radix(&digits[..2], 16).unwrap_or(1);
    if first & 1 != 0 || digits.bytes().all(|b| b == b'0') {
        return refuse("This is not the address of one device.");
    }
    let pairs: Vec<&str> = (0..6).map(|i| &digits[i * 2..i * 2 + 2]).collect();
    Ok(pairs.join(":"))
}

pub fn mac_hash(nonce: &str, mac: &str) -> String {
    sha(format!("{nonce}{}", mac.to_lowercase()).as_bytes())
}

pub fn noise_key() -> Outcome<String> {
    let key = random(32);
    if key.iter().all(|byte| *byte == 0) {
        return refuse("The random source of this computer does not work.");
    }
    Ok(STANDARD.encode(key))
}

pub fn api_key_file(mac: &str, key: &str) -> Vec<u8> {
    format!("{mac} {key}\n").into_bytes()
}

pub fn read_api_key(data: &[u8]) -> Outcome<(String, String)> {
    let line = text(data)?;
    let parsed = (|| {
        let body = line.strip_suffix('\n')?;
        let (mac, key) = body.split_once(' ')?;
        let groups: Vec<&str> = mac.split(':').collect();
        let mac_ok = groups.len() == 6
            && groups
                .iter()
                .all(|g| g.len() == 2 && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')));
        let body = key.strip_suffix('=')?;
        let key_ok = body.len() == 43
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
        (mac_ok && key_ok).then(|| (mac.to_owned(), key.to_owned()))
    })();
    parsed.map_or_else(|| refuse("The saved API key is damaged."), Ok)
}

pub fn public_hex(seed: &Seed) -> String {
    hex(&seed.public())
}

fn ssh_string(data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(data);
    out
}

fn ssh_blob(key: &[u8]) -> Vec<u8> {
    let mut out = ssh_string(b"ssh-ed25519");
    out.extend(ssh_string(key));
    out
}

pub fn ssh_public(seed: &Seed) -> String {
    format!(
        "ssh-ed25519 {}\n",
        STANDARD.encode(ssh_blob(&seed.public()))
    )
}

fn armour(label: &str, data: &[u8]) -> String {
    let body = STANDARD.encode(data);
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).expect("base64 is ascii"))
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

pub fn pkcs8(seed: &Seed) -> String {
    let mut der = vec![
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    der.extend_from_slice(seed.bytes());
    let out = armour("PRIVATE KEY", &der);
    wipe(&mut der);
    out
}

pub fn pkcs8_seed(text: &str) -> Outcome<[u8; 32]> {
    let body: String = text
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let der = STANDARD.decode(body).unwrap_or_default();
    match der.last_chunk::<32>() {
        Some(seed) if der.len() == 48 => Ok(*seed),
        _ => refuse("The key file is damaged."),
    }
}

pub fn ssh_private(seed: &Seed) -> String {
    let key = seed.public();
    let check = random(4);
    let mut pair = seed.bytes().to_vec();
    pair.extend_from_slice(&key);
    let mut inner = Vec::new();
    inner.extend_from_slice(&check);
    inner.extend_from_slice(&check);
    inner.extend(ssh_string(b"ssh-ed25519"));
    inner.extend(ssh_string(&key));
    inner.extend(ssh_string(&pair));
    inner.extend(ssh_string(b""));
    wipe(&mut pair);
    let pad = (8 - inner.len() % 8) % 8;
    inner.extend((1..=pad).map(|i| i as u8));
    let none = ssh_string(b"none");
    let mut blob = b"openssh-key-v1\0".to_vec();
    blob.extend_from_slice(&none);
    blob.extend_from_slice(&none);
    blob.extend(ssh_string(b""));
    blob.extend_from_slice(&[0, 0, 0, 1]);
    blob.extend(ssh_string(&ssh_blob(&key)));
    blob.extend(ssh_string(&inner));
    wipe(&mut inner);
    let out = armour("OPENSSH PRIVATE KEY", &blob);
    wipe(&mut blob);
    out
}

pub fn check_hex_key(data: &[u8], name: &str) -> Outcome<String> {
    let value = text(data)?;
    match value.strip_suffix('\n') {
        Some(body) if is_hex(body, 64) => Ok(body.to_owned()),
        _ => refuse(format!(
            "{name} is not 64 lowercase hex digits and a newline."
        )),
    }
}

pub fn check_ssh_key(data: &[u8], name: &str) -> Outcome<String> {
    let value = text(data)?;
    let found = (|| {
        let body = value.strip_suffix('\n')?.strip_prefix("ssh-ed25519 ")?;
        let tail = body.strip_prefix("AAAAC3NzaC1lZDI1NTE5AAAAI")?;
        let good = tail.len() == 43
            && tail
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
        let decoded = STANDARD.decode(body).ok()?;
        let head = ssh_blob(&[0; 32]);
        (good && decoded.len() == 51 && decoded[..19] == head[..19]).then(|| body.to_owned())
    })();
    match found {
        Some(found) => Ok(found),
        None => refuse(format!(
            "{name} is not one ssh-ed25519 line without a comment."
        )),
    }
}

pub struct EnrolmentFiles<'a> {
    pub approver: &'a [u8],
    pub controller: &'a [u8],
    pub install: &'a [u8],
    pub control: &'a [u8],
}

pub fn check_enrolment(files: &EnrolmentFiles, device_pub: &str) -> Outcome<String> {
    let approver = check_hex_key(files.approver, "approver.pub")?;
    let controller = check_hex_key(files.controller, "controller.pub")?;
    if approver == controller {
        return refuse("The approver key and the controller key must differ.");
    }
    if approver == device_pub || controller == device_pub {
        return refuse("The key of the Echo was given as the key of somebody else.");
    }
    if check_ssh_key(files.install, "install.pub")? == check_ssh_key(files.control, "control.pub")?
    {
        return refuse("install.pub and control.pub must be different keys.");
    }
    Ok(approver)
}

pub fn check_name(value: &str) -> Outcome<()> {
    let raw = value.as_bytes();
    let edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let good = !raw.is_empty()
        && raw.len() <= 31
        && edge(raw[0])
        && edge(raw[raw.len() - 1])
        && raw.iter().all(|b| edge(*b) || *b == b'-');
    if good {
        Ok(())
    } else {
        refuse(
            "A name has 1 to 31 lowercase letters, digits and hyphens, and starts and ends with a letter or digit.",
        )
    }
}

pub fn check_settings(data: &[u8]) -> Outcome<()> {
    let lower = data.to_ascii_lowercase();
    let output = lower.split(|byte| *byte == b'\n').any(|line| {
        let start = line
            .iter()
            .position(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | 0x0b | 0x0c))
            .unwrap_or(line.len());
        line[start..].starts_with(b"--output")
    });
    if output || lower.windows(7).any(|word| word == b"speaker") {
        return refuse(
            "satellite.args sets an output. Playback is on hold, so the flasher does not take it.",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac(text: &str) -> String {
        text.replace('_', ":").replace('~', "-")
    }

    #[test]
    fn macs_are_normalised_and_checked() {
        assert_eq!(
            normal_mac(&mac(" 02~aa_bb~cc_dd~ee ")).unwrap(),
            mac("02_AA_BB_CC_DD_EE")
        );
        assert!(normal_mac(&mac("01_aa_bb_cc_dd_ee")).is_err());
        assert!(normal_mac(&mac("00_00_00_00_00_00")).is_err());
        assert!(normal_mac("02:aa:bb").is_err());
        assert!(normal_mac("02:aa:bb:cc:dd:eg").is_err());
    }

    #[test]
    fn hash_and_api_key_round_trip() {
        let key = noise_key().unwrap();
        let file = api_key_file(&mac("02_AA_BB_CC_DD_EE"), &key);
        assert_eq!(
            read_api_key(&file).unwrap(),
            (mac("02_AA_BB_CC_DD_EE"), key)
        );
        assert!(read_api_key(format!("{} short\n", mac("02_AA_BB_CC_DD_EE")).as_bytes()).is_err());
        assert_eq!(
            mac_hash("n", &mac("02_AA_BB_CC_DD_EE")),
            sha(format!("n{}", mac("02_aa_bb_cc_dd_ee")).as_bytes())
        );
    }

    #[test]
    fn private_key_files_have_the_known_shapes() {
        let seed = Seed::from_bytes(&[9u8; 32]).unwrap();
        let pem = pkcs8(&seed);
        assert!(pem.starts_with(&format!("-----BEGIN {} KEY-----\n", "PRIVATE")));
        let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let der = STANDARD.decode(body).unwrap();
        assert_eq!(der.len(), 48);
        assert_eq!(&der[16..], seed.bytes());
        let ssh = ssh_private(&seed);
        let body: String = ssh.lines().filter(|l| !l.starts_with("-----")).collect();
        let raw = STANDARD.decode(body).unwrap();
        assert!(raw.starts_with(b"openssh-key-v1\0"));
        assert!(raw.len() > 100);
        let public = ssh_public(&seed);
        assert!(check_ssh_key(public.as_bytes(), "x").is_ok());
        assert!(check_ssh_key(public.replace('\n', " me\n").as_bytes(), "x").is_err());
    }

    #[test]
    fn an_ssh_key_of_another_length_field_is_refused() {
        let public = ssh_public(&Seed::from_bytes(&[7; 32]).unwrap());
        let at = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI".len();
        for letter in ["Q", "g", "w", "/"] {
            let mut bent = public.clone();
            bent.replace_range(at..at + 1, letter);
            assert!(check_ssh_key(bent.as_bytes(), "x").is_err(), "{letter}");
        }
        for letter in ["A", "P"] {
            let mut kept = public.clone();
            kept.replace_range(at..at + 1, letter);
            assert!(check_ssh_key(kept.as_bytes(), "x").is_ok(), "{letter}");
        }
    }

    #[test]
    fn enrolment_refuses_bad_sets() {
        let a = Seed::from_bytes(&[1u8; 32]).unwrap();
        let b = Seed::from_bytes(&[2u8; 32]).unwrap();
        let hex_a = format!("{}\n", public_hex(&a));
        let hex_b = format!("{}\n", public_hex(&b));
        let ssh_a = ssh_public(&a);
        let ssh_b = ssh_public(&b);
        let files = |approver: &str, controller: &str, install: &str, control: &str| {
            check_enrolment(
                &EnrolmentFiles {
                    approver: approver.as_bytes(),
                    controller: controller.as_bytes(),
                    install: install.as_bytes(),
                    control: control.as_bytes(),
                },
                &"f".repeat(64),
            )
        };
        assert_eq!(
            files(&hex_a, &hex_b, &ssh_a, &ssh_b).unwrap(),
            public_hex(&a)
        );
        assert!(files(&hex_a, &hex_a, &ssh_a, &ssh_b).is_err());
        assert!(files(&hex_a, &hex_b, &ssh_a, &ssh_a).is_err());
        assert!(files(&hex_a, "zz\n", &ssh_a, &ssh_b).is_err());
    }

    #[test]
    fn settings_must_not_set_an_output() {
        for good in [
            "--gain=2\n",
            "--gain=1\r--output=x\n",
            "--name=--output\n",
            "\u{e9}\n",
        ] {
            assert!(check_settings(good.as_bytes()).is_ok(), "{good}");
        }
        for bad in [
            "--output=x\n",
            "--gain=1\n\t --OUTPUT x",
            "--mic=Speaker0\n",
            "--gain=1\n\r\u{b}\u{c}--output=x\n",
        ] {
            assert!(check_settings(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn names_follow_the_rule() {
        assert!(check_name("kitchen-1").is_ok());
        for bad in ["", "-a", "a-", "A", "a_b", &"a".repeat(32)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }
}
