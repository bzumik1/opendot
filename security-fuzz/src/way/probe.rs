use super::*;
use crate::source::Source;

const WORDS: [&str; 20] = [
    "https://",
    "http://",
    "ha.example",
    "192.0.2.1",
    "[2001:db8::1]",
    ":8443",
    ":0",
    SPEECH_PATH,
    MEDIA_PATH,
    "/api/",
    "a.wav",
    "/",
    "..",
    "%2e",
    "?",
    "#",
    "@",
    "\\",
    " ",
    "A",
];

fn check(state: &State) {
    match &state.named {
        Named::Secure(site) => assert_eq!(site.prefix(), SPEECH_PATH),
        _ => assert!(state.check != Check::Passed && !state.due),
    }
    let now = Instant::now();
    let way = state.wanted(now);
    if way == Way::Https {
        assert!(matches!(state.named, Named::Secure(_)));
        assert!(!matches!(state.check, Check::Refused(_)));
    }
    assert!(!state.status(way, now).is_empty());
}

pub fn named_addresses(data: &[u8]) {
    let mut source = Source::new(data);
    let mut state = State::new(false, PAUSE);
    while !source.is_empty() {
        let action = source.byte();
        let text = if action & 128 == 0 {
            let start = source.pick(&["https://ha.example", "https://", "http://", ""]);
            let path = source.pick(&PROXY_PATHS);
            format!("{start}{}{path}{}", source.text(&WORDS), source.text(&WORDS))
        } else {
            source.text(&WORDS)
        };
        if let Some(Named::Secure(site)) = named(&text) {
            assert!(text.starts_with(&format!("https://{}{SPEECH_PATH}", site.authority())));
            assert!(proxied(&text));
        }
        if proxied(&text) {
            assert!(text.starts_with("https://") && !text.contains(['@', '#', '\\', ' ']));
        }
        let before = (state.generation, state.named.clone());
        let generation = state.generation.wrapping_sub(u64::from(source.byte() & 7 == 7));
        let secure = matches!(state.named, Named::Secure(_));
        match action % 8 {
            0..=2 => {
                let _ = state.learn(&text);
            }
            3 => {
                let hinted = state.hint(&text);
                assert!(!hinted || matches!(state.named, Named::Secure(_)));
            }
            4 if secure => {
                state.checked(generation, Ok(Vec::new()));
            }
            5 if secure => {
                state.checked(generation, Err(Reason::Untrusted));
            }
            6 if secure => {
                state.lost(generation, Reason::NotDelivered, Instant::now());
            }
            _ => {
                let way = state.wanted(Instant::now());
                state.serving(way, Instant::now());
            }
        }
        assert_eq!(state.generation != before.0, state.named != before.1);
        check(&state);
    }
}
