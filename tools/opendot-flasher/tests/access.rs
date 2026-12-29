use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use opendot_flasher::core::access::{Access, dropbear_host_key, random_mac, wifi_profile};
use opendot_flasher::core::bytes::{hex, nonce};
use opendot_flasher::core::keys::{Seed, check_ssh_key, normal_mac, ssh_public};
use opendot_flasher::core::store::Store;

fn profile(name: &str, key: &str) -> String {
    format!(
        "ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={{\nssid={name}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk={key}\n}}\n"
    )
}

#[test]
fn profiles_are_those_of_make_access() {
    let long = "x".repeat(32);
    let phrase = "y".repeat(63);
    for (ssid, phrase, name, key) in [
        (
            "IEEE",
            "password",
            "49454545",
            "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e",
        ),
        (
            "test network",
            "correct horse",
            "74657374206e6574776f726b",
            "e28378582c531fb09740b8325b2ce61bf707c1571e3e332424062c34cc385d0f",
        ),
        (
            "Žluťoučká síť",
            "  spaces  inside ",
            "c5bd6c75c5a56f75c48d6bc3a12073c3adc5a5",
            "b5eb97ca5809165926d31e6a25aa3ffc919635796a135baec472ab2de3883af4",
        ),
        (
            "Дом 2.4",
            "~!@#$%^&*()_+{}|:\"<>?",
            "d094d0bed0bc20322e34",
            "241de0db52357c15603d173c88e56b0532f5c2206523abe50576dbe44fbf9420",
        ),
        (
            &long,
            &phrase,
            "7878787878787878787878787878787878787878787878787878787878787878",
            "c47779ac4d36d233665867dab7ce8864030f26d00168c7d00ea568722ef85f2a",
        ),
        (
            " ",
            "8 chars!",
            "20",
            "aa8b3cffdcb505656a9835f4c6d95fe7ac58436420705ecd5044a7aac69d7c99",
        ),
    ] {
        assert_eq!(
            wifi_profile(ssid, phrase).unwrap(),
            profile(name, key),
            "{ssid}"
        );
    }
}

#[test]
fn bad_networks_are_refused() {
    let network = "the network name must have 1 to 32 bytes";
    let password = "the password must have 8 to 63 ASCII characters";
    for (ssid, phrase, text) in [
        ("", "12345678", network),
        (&"x".repeat(33), "12345678", network),
        (&"ž".repeat(17), "12345678", network),
        ("a\0b", "12345678", network),
        ("net", "1234567", password),
        ("net", &"1".repeat(64), password),
        ("net", "pässwords", password),
        ("net", "1234567\n", password),
        ("net", "1234\t5678", password),
    ] {
        let stop = wifi_profile(ssid, phrase).unwrap_err();
        assert_eq!((stop.code.as_str(), stop.text.as_str()), ("E_KEYS", text));
    }
}

#[test]
fn files_have_the_forms_that_the_tool_takes() {
    let access = Access::make("net", "12345678").unwrap();
    let store = Store::open_session(&std::env::temp_dir().join(format!("access-{}", nonce())));
    let store = store.unwrap();
    access.save(&store, "made").unwrap();
    let load = |name: &str| store.load(&format!("made/{name}"), None).unwrap();

    let wifi = String::from_utf8(load("access/wpa_supplicant.conf")).unwrap();
    assert!(wifi.ends_with("}\n") && !wifi.contains(['\r', '\0']));
    assert!(!wifi.contains("12345678"));

    let keys = load("access/authorized_keys");
    assert_eq!(keys.len(), 81);
    check_ssh_key(&keys, "authorized_keys").unwrap();

    let host = load("access/dropbear_ed25519_host_key");
    assert_eq!(host.len(), 83);
    assert_eq!(hex(&host[..19]), "0000000b7373682d6564323535313900000040");
    let seed = Seed::from_bytes(&host[19..51]).unwrap();
    assert_eq!(host[51..], seed.public());
    assert_eq!(load("host.pub"), ssh_public(&seed).into_bytes());
    assert_eq!(dropbear_host_key(&seed), host);
    assert_ne!(load("host.pub"), keys);

    let login = String::from_utf8(load("login")).unwrap();
    let body: String = login.lines().filter(|l| !l.starts_with("-----")).collect();
    let raw = STANDARD.decode(body).unwrap();
    assert!(raw.starts_with(b"openssh-key-v1\0"));
    let line = String::from_utf8(keys).unwrap();
    let public = STANDARD.decode(line.split_whitespace().nth(1).unwrap());
    let public = public.unwrap();
    assert!(raw.windows(public.len()).any(|window| window == public));

    let mac = String::from_utf8(load("access/wlan-mac")).unwrap();
    assert_eq!(mac, access.wlan_mac);

    let other = Access::make("net", "12345678").unwrap();
    assert_ne!(other.host_key, access.host_key);
    assert_ne!(other.authorized_keys, access.authorized_keys);
}

#[test]
fn the_mac_is_one_local_station_in_lower_case() {
    for _ in 0..200 {
        let mac = random_mac();
        assert_eq!(mac.len(), 18);
        let line = mac.strip_suffix('\n').unwrap();
        assert!(
            line.bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b':'))
        );
        assert_eq!(line.split(':').count(), 6);
        assert_eq!(u8::from_str_radix(&line[..2], 16).unwrap() & 3, 2);
        normal_mac(line).unwrap();
    }
}
