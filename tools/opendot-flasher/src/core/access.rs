use crate::api::{Outcome, Stop};
use crate::core::bytes::{hex, random};
use crate::core::keys::{Seed, ssh_private, ssh_public, wipe};
use crate::core::store::Store;
use sha1::{Digest as _, Sha1};

const ROUNDS: u32 = 4096;
const BLOCK: usize = 64;

fn refuse<T>(message: &str) -> Outcome<T> {
    Err(Stop::new("E_KEYS", message))
}

struct Hmac {
    inner: Sha1,
    outer: Sha1,
}

impl Hmac {
    fn new(key: &[u8]) -> Hmac {
        let mut block = [0u8; BLOCK];
        block[..key.len()].copy_from_slice(key);
        let mut inner = Sha1::new();
        inner.update(block.map(|byte| byte ^ 0x36));
        let mut outer = Sha1::new();
        outer.update(block.map(|byte| byte ^ 0x5c));
        wipe(&mut block);
        Hmac { inner, outer }
    }

    fn sign(&self, parts: &[&[u8]]) -> [u8; 20] {
        let mut inner = self.inner.clone();
        for part in parts {
            inner.update(part);
        }
        let mut outer = self.outer.clone();
        outer.update(inner.finalize());
        outer.finalize().into()
    }
}

fn pbkdf2(phrase: &[u8], salt: &[u8]) -> [u8; 32] {
    let mac = Hmac::new(phrase);
    let mut out = [0u8; 32];
    for (index, chunk) in (1u32..).zip(out.chunks_mut(20)) {
        let mut last = mac.sign(&[salt, &index.to_be_bytes()]);
        let mut sum = last;
        for _ in 1..ROUNDS {
            last = mac.sign(&[&last]);
            for (total, byte) in sum.iter_mut().zip(last) {
                *total ^= byte;
            }
        }
        chunk.copy_from_slice(&sum[..chunk.len()]);
    }
    out
}

pub fn wifi_profile(ssid: &str, phrase: &str) -> Outcome<String> {
    let name = ssid.as_bytes();
    if name.is_empty() || name.len() > 32 || name.contains(&0) {
        return refuse("the network name must have 1 to 32 bytes");
    }
    if !(8..=63).contains(&phrase.len()) || !phrase.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        return refuse("the password must have 8 to 63 ASCII characters");
    }
    let mut key = pbkdf2(phrase.as_bytes(), name);
    let text = format!(
        "ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={{\nssid={}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk={}\n}}\n",
        hex(name),
        hex(&key)
    );
    wipe(&mut key);
    Ok(text)
}

pub fn dropbear_host_key(seed: &Seed) -> Vec<u8> {
    let mut out = 11u32.to_be_bytes().to_vec();
    out.extend_from_slice(b"ssh-ed25519");
    out.extend_from_slice(&64u32.to_be_bytes());
    out.extend_from_slice(seed.bytes());
    out.extend_from_slice(&seed.public());
    out
}

pub fn random_mac() -> String {
    let mut raw = random(6);
    raw[0] = (raw[0] & 0xfc) | 0x02;
    let pairs: Vec<String> = raw.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}\n", pairs.join(":"))
}

pub struct Access {
    pub wifi: String,
    pub login_private: String,
    pub authorized_keys: String,
    pub host_key: Vec<u8>,
    pub host_public: String,
    pub wlan_mac: String,
}

impl Access {
    pub fn make(ssid: &str, phrase: &str) -> Outcome<Access> {
        let wifi = wifi_profile(ssid, phrase)?;
        let login = Seed::generate();
        let host = Seed::generate();
        Ok(Access {
            wifi,
            login_private: ssh_private(&login),
            authorized_keys: ssh_public(&login),
            host_key: dropbear_host_key(&host),
            host_public: ssh_public(&host),
            wlan_mac: random_mac(),
        })
    }

    pub fn save(&self, store: &Store, folder: &str) -> Outcome<()> {
        for (name, data) in [
            ("login", self.login_private.as_bytes()),
            ("host.pub", self.host_public.as_bytes()),
            ("access/wpa_supplicant.conf", self.wifi.as_bytes()),
            ("access/authorized_keys", self.authorized_keys.as_bytes()),
            ("access/dropbear_ed25519_host_key", &self.host_key),
            ("access/wlan-mac", self.wlan_mac.as_bytes()),
        ] {
            store.save(&format!("{folder}/{name}"), data)?;
        }
        Ok(())
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        wipe(&mut self.host_key);
    }
}
