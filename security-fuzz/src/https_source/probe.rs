use super::*;
use crate::{http_source::Origin, source::Source};

const DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn seconds(tag: u8, text: &[u8]) -> Option<u64> {
    let digits = text.strip_suffix(b"Z")?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let digits: Vec<i64> = digits.iter().map(|b| i64::from(b - b'0')).collect();
    let (year, rest) = match (tag, digits.len()) {
        (0x17, 12) => {
            let year = digits[0] * 10 + digits[1];
            (if year < 50 { 2000 + year } else { 1900 + year }, &digits[2..])
        }
        (0x18, 14) => (digits[..4].iter().fold(0, |sum, d| sum * 10 + d), &digits[4..]),
        _ => return None,
    };
    let parts: Vec<i64> = rest.chunks(2).map(|pair| pair[0] * 10 + pair[1]).collect();
    let [month, day, hour, minute, second] = parts[..] else {
        return None;
    };
    let leap = |year: i64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let length = |at: usize| DAYS[at] + i64::from(at == 1 && leap(year));
    if day < 1 || day > length(month as usize - 1) {
        return None;
    }
    if year < 1970 {
        return Some(0);
    }
    let days = (1970..year).map(|y| 365 + i64::from(leap(y))).sum::<i64>()
        + (0..month as usize - 1).map(length).sum::<i64>()
        + day
        - 1;
    u64::try_from(((days * 24 + hour) * 60 + minute) * 60 + second).ok()
}

pub fn dates(data: &[u8]) {
    let mut source = Source::new(data);
    let tag = source.pick(&[0x17, 0x18, 0x17, 0x18, 0x16]);
    let text = if source.bool() {
        let year = if tag == 0x18 {
            format!("{:04}", source.u16() % 10_000)
        } else {
            format!("{:02}", source.byte() % 100)
        };
        let mut part = |most: u8| source.byte() % most;
        format!(
            "{year}{:02}{:02}{:02}{:02}{:02}Z",
            part(14),
            part(33),
            part(25),
            part(61),
            part(61)
        )
        .into_bytes()
    } else {
        source.rest().to_vec()
    };
    assert_eq!(time(tag, &text), seconds(tag, &text), "{:?}", text.escape_ascii().to_string());
}

pub fn der(data: &[u8]) {
    let mut rest = data;
    while let Some((_, body, after)) = element(rest) {
        assert!(body.len() + after.len() < rest.len());
        rest = after;
    }
    if let Some((from, until)) = validity(data) {
        let last = 253_402_300_799;
        assert!(from <= last && until <= last);
    }
}

pub fn pem(data: &[u8]) {
    let mut source = Source::new(data);
    let mut text = source.text(&[
        "-----BEGIN CERTIFICATE-----\n",
        "-----END CERTIFICATE-----\n",
        concat!("-----BEGIN PRIVATE", " KEY-----\n"),
        "-----END PRIVATE KEY-----\n",
        "-----BEGIN ",
        "MAA=\n",
        "MIIB",
        "\n",
    ]);
    if source.bool() {
        text = String::from_utf8_lossy(source.rest()).into_owned();
    }
    if let Ok(trust) = Trust::parse(text.as_bytes()) {
        assert!((1..=MAX_AUTHORITIES).contains(&trust.chosen.len()));
        let _ = trust.roots(0);
        let _ = trust.roots(u64::MAX);
    }
}

const WORDS: [&str; 27] = [
    "https://",
    "http://",
    "ha.example",
    "example",
    "a",
    "a.b",
    "-",
    ".",
    "192.0.2.1",
    "[2001:db8::1]",
    "[::ffff:192.0.2.1]",
    "[fe80::1]",
    "0.0.0.0",
    ":8443",
    ":443",
    ":08443",
    ":0",
    ":",
    "/",
    "/",
    "/a/",
    "..",
    "%2e",
    "?",
    "#",
    "@",
    "A",
];

pub fn site(data: &[u8]) {
    let mut source = Source::new(data);
    let trust = Arc::new(Trust {
        chosen: Vec::new(),
        public: true,
    });
    let pins = ["ha.example=192.0.2.1", "example=192.0.2.2", "a.b=2001:db8::2"]
        .map(|text| Pin::parse(text).expect("a valid pin"));
    let text = if source.bool() {
        format!("https://{}", source.text(&WORDS))
    } else {
        "https://ha.example/a/".into()
    };
    if let Ok(pin) = Pin::parse(&source.text(&["a", ".", "=", "192.0.2.1", "::1", "-", "B"])) {
        assert_eq!(Pin::parse(&format!("{}={}", pin.name, pin.ip)), Ok(pin));
    }
    let Ok(site) = Site::parse(&text) else {
        return;
    };
    assert_eq!(text, format!("https://{}{}", site.authority(), site.prefix()));
    let port = format!(":{}", site.port);
    let named = site.authority().ends_with(&port);
    assert_eq!(named, site.port != DEFAULT_PORT, "a port written another way");
    let _ = check_pins(&pins, std::slice::from_ref(&site));
    let Ok(origin) = Origin::secure(&site, &pins, &trust) else {
        return;
    };
    assert!(origin.secured() && !origin.addr().ip().is_multicast());
    let url = if source.bool() {
        format!("{text}{}", source.text(&WORDS))
    } else {
        source.text(&WORDS)
    };
    if let Ok(target) = origin.admit(&url) {
        assert_eq!(url, format!("https://{}{target}", site.authority()));
        crate::http_source::probe::within(site.prefix(), target);
    }
}
