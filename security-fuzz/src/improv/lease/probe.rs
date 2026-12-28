use super::*;
use crate::source::Source;

const WORDS: [&str; 20] = [
    "wpa_state=COMPLETED\n",
    "id=3\n",
    "ip_address=192.0.2.7\n",
    "42 1500 192.0.2.7\n",
    "wlan0\t00000000\t010200C0\t0003\t0\t0\t0\t00000000\t0\t0\t0\n",
    "wlan0\t",
    "00000000\t",
    "0003\t",
    " ",
    "\n",
    ".",
    "42",
    "0",
    "255.255.255.255",
    "127.0.0.1",
    "169.254.0.1",
    "224.0.0.1",
    "+",
    "15.00 9.00\n",
    "::1",
];

fn piece(source: &mut Source, usual: &str) -> String {
    match source.below(4) {
        0 => source.text(&WORDS),
        1 => usual.to_owned() + &source.text(&WORDS),
        _ => usual.to_owned(),
    }
}

const ADDRESSES: [&str; 12] = [
    "192.0.2.7",
    "192.0.2.7",
    "192.0.2.7",
    "192.0.2.7",
    "192.0.2.7",
    "192.0.2.7",
    "192.0.2.7",
    "169.254.0.1",
    "127.0.0.1",
    "224.0.0.1",
    "255.255.255.255",
    "0.0.0.0",
];

pub fn evidence(data: &[u8]) {
    let mut source = Source::new(data);
    let watch = Watch {
        network: 3,
        after: 1000 + u64::from(source.byte()) * 4,
        dhcp: Dhcp::Settled,
    };
    let now = 1000 + u64::from(source.byte()) * 4;
    let own = source.pick(&ADDRESSES);
    let [good_lease, good_status] =
        [WORDS[3], &WORDS[..3].concat()].map(|text| text.replace("192.0.2.7", own));
    let lease = piece(&mut source, &good_lease);
    let status = piece(&mut source, &good_status);
    let routes = piece(&mut source, WORDS[4]);
    let proof = super::evidence(&lease, &watch, 42, now, &status, &routes);
    if let Ok(proven) = proof {
        let fields: Vec<_> = lease.trim_end_matches('\n').split(' ').collect();
        let started: u64 = fields[1].parse().unwrap();
        let address: Ipv4Addr = fields[2].parse().unwrap();
        assert!(fields.len() == 3 && fields[0] == "42" && started <= now);
        assert!(!address.is_loopback() && !address.is_multicast() && !address.is_link_local());
        assert!(!address.is_unspecified() && !address.is_broadcast());
        if proven {
            assert!(started > watch.after && status.lines().any(|line| line == "id=3"));
            assert!(status.lines().any(|line| line == "wpa_state=COMPLETED"));
            let own = format!("ip_address={address}");
            assert_eq!(status.lines().filter(|line| line.starts_with("ip_address=")).count(), 1);
            assert!(status.lines().any(|line| line == own) && routes.contains("wlan0"));
        }
    }
    let usual = lease == good_lease && status == good_status && routes == WORDS[4];
    if usual && own != ADDRESSES[0] {
        assert!(proof.is_err(), "an address that no network gives");
    } else if usual && now >= 1500 {
        assert_eq!(proof.unwrap(), watch.after < 1500);
    }
    let uptime = source.text(&WORDS);
    if let Ok(found) = ticks(&uptime) {
        let (whole, rest) = uptime.split_once('.').unwrap();
        let whole: u64 = whole.parse().unwrap();
        assert_eq!(found, whole * 100 + rest[..2].parse::<u64>().unwrap());
    }
}
