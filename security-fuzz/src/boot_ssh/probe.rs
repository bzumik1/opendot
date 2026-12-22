use super::*;
use crate::source::Source;
use bootctl::confirm::SIGNED_STATEMENT_BYTES;

const VERBS: [&[u8]; 8] = [
    b"statement",
    b"retained",
    b"try",
    b"try-retained",
    b"confirm",
    b"reboot",
    b"approve",
    b"",
];

fn strict(verb: &[u8], answer: &[u8]) -> bool {
    if answer.len() > 1024 {
        return false;
    }
    let Some((b'\n', line)) = answer.split_last() else {
        return false;
    };
    if !line.iter().all(|b| (32..127).contains(b)) {
        return false;
    }
    for told in [&b"refused "[..], b"uncertain "] {
        if let Some(reason) = line.strip_prefix(told) {
            return matches!((reason.first(), reason.last()), (Some(a), Some(z)) if *a != b' ' && *z != b' ');
        }
    }
    let Some(body) = line.strip_prefix(b"ok ") else {
        return false;
    };
    match verb {
        b"statement" => {
            body.len() == 2 * SIGNED_STATEMENT_BYTES
                && body
                    .iter()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        b"retained" => {
            let value = body.iter().try_fold(0u64, |sum, b| {
                let digit = b.is_ascii_digit().then(|| u64::from(b - b'0'))?;
                sum.checked_mul(10)?.checked_add(digit)
            });
            body.first() != Some(&b'0') && value.is_some_and(|v| (1..=0xffff_fffe).contains(&v))
        }
        b"try" | b"try-retained" | b"confirm" | b"reboot" => body.is_empty(),
        _ => false,
    }
}

pub fn replies(data: &[u8]) {
    let mut source = Source::new(data);
    let verb = source.pick(&VERBS);
    let answer = match source.byte() % 6 {
        0 => [b"ok ", source.number().to_string().as_bytes(), b"\n"].concat(),
        1 => {
            let half = SIGNED_STATEMENT_BYTES + source.below(3) - 1;
            format!("ok {}\n", bootctl::identity::hex(&vec![source.byte(); half])).into_bytes()
        }
        2 => source
            .text(&["ok", " ", "\n", "refused", "uncertain", "0", "\r", "+1"])
            .into_bytes(),
        3 => [b"refused ", source.rest(), b"\n"].concat(),
        _ => source.rest().to_vec(),
    };
    let reply = control_reply(verb, &answer);
    assert_eq!(reply.is_ok(), strict(verb, &answer));
    if let Ok(reply) = reply {
        assert_eq!([reply.as_bytes(), b"\n"].concat(), answer);
    }
    let id = bootctl::identity::hex(&source.array::<16>());
    assert_eq!(
        reach_reply(&id, &answer).is_ok(),
        answer == format!("ok {id}\n").into_bytes()
    );
    assert!(reach_reply(&id, format!("ok {id}\n").as_bytes()).is_ok());
}
