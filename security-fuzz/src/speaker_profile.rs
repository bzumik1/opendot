use crate::source::Source;
use opendot_speaker_dsp::{Limit, MAX_FILTERS, MAX_STEPS, Profile, checksum_line};

const HEAD: &str = "opendot-speaker-profile 1\namplifier max98396\nsource measured\n";
const WORDS: [&str; 24] = [
    "\n",
    " ",
    "step ",
    "100\n",
    "50\n",
    "peak ",
    "low-shelf ",
    "high-shelf ",
    "limit ",
    "low ",
    "full ",
    "average ",
    "1000 ",
    "20000 ",
    "20 ",
    "-3 ",
    "-24 ",
    "0 ",
    "0.7\n",
    "0.1\n",
    "10\n",
    "-",
    ".",
    "sha256 ",
];

pub fn contents(data: &[u8]) {
    let mut source = Source::new(data);
    let text = match source.below(4) {
        0 => source.rest().to_vec(),
        kind => {
            let mut body = String::from(if kind == 1 { "" } else { HEAD });
            body.push_str(&source.text(&WORDS));
            if !body.ends_with('\n') {
                body.push('\n');
            }
            body.push_str(&checksum_line(&body));
            body.into_bytes()
        }
    };
    let Ok(profile) = Profile::parse(&text) else {
        return;
    };
    assert!((1..=MAX_STEPS).contains(&profile.steps.len()));
    assert!(
        profile
            .steps
            .is_sorted_by(|one, next| one.up_to < next.up_to)
    );
    assert_eq!(profile.steps.last().map(|step| step.up_to), Some(100));
    for step in &profile.steps {
        assert!(step.filters.len() <= MAX_FILTERS);
        for filter in &step.filters {
            assert!((-24.0..=0.0).contains(&filter.db), "a filter that lifts");
            assert!((20.0..=20_000.0).contains(&filter.hz));
            assert!((0.1..=10.0).contains(&filter.q));
        }
    }
    for limit in Limit::ALL {
        let db = profile.limits.decibels(limit);
        assert!((-40.0..=limit.highest()).contains(&db), "a raised limit");
    }
    let mut damaged = text;
    let at = damaged.len() / 2;
    damaged[at] ^= 1;
    assert!(
        Profile::parse(&damaged).is_err(),
        "a damaged profile passed"
    );
}
