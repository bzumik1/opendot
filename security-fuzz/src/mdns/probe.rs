use super::*;
use crate::source::Source;

fn advert() -> Advert {
    let mac = crate::api::Mac::parse("02:00:00:00:00:01").unwrap();
    Advert::new(&Identity::new(Some("fuzz-dot".into()), mac).unwrap(), 6053)
}

fn skip_record(packet: &[u8], at: usize) -> usize {
    let (_, next) = read_name(packet, at).expect("a record starts with a name");
    let length = usize::from(read_u16(packet, next + 8).expect("a record has a length"));
    let end = next + 10 + length;
    assert!(end <= packet.len(), "a record passes the end");
    end
}

fn answer_to(query: &Query, legacy: bool) {
    let advert = advert();
    let (answers, additionals) = select(&advert, Ipv4Addr::LOCALHOST, query, legacy);
    if answers.is_empty() {
        return;
    }
    assert!(answers.len() + additionals.len() <= 5 + usize::from(!legacy));
    let questions = if legacy { &query.questions[..] } else { &[] };
    let reply = encode(query.id, questions, &answers, &additionals, legacy);
    let mut at = 12;
    assert_eq!(read_u16(&reply, 4), Some(questions.len() as u16));
    for question in questions {
        let (name, next) = read_name(&reply, at).expect("an echoed question has a name");
        assert_eq!(name, question.name);
        assert_eq!(read_u16(&reply, next), Some(question.kind));
        at = next + 4;
    }
    let records = usize::from(read_u16(&reply, 6).unwrap())
        + usize::from(read_u16(&reply, 8).unwrap())
        + usize::from(read_u16(&reply, 10).unwrap());
    assert_eq!(records, answers.len() + additionals.len());
    for _ in 0..records {
        at = skip_record(&reply, at);
    }
    assert_eq!(at, reply.len(), "bytes after the last record");
}

pub fn packet(data: &[u8]) {
    if let Some((name, next)) = read_name(data, 0) {
        assert!(name.len() <= MAX_NAME);
        assert!(next <= data.len());
    }
    for (legacy, limit) in [(true, MAX_LEGACY_QUESTIONS), (false, MAX_QUESTIONS)] {
        if let Some(query) = parse_query(data, legacy) {
            assert!(query.questions.len() <= limit);
            answer_to(&query, legacy);
        }
    }
}

pub fn questions(data: &[u8]) {
    const NAMES: [&str; 7] = [
        "",
        SERVICES,
        SERVICE,
        "fuzz-dot._esphomelib._tcp.local",
        "FUZZ-DOT.LOCAL",
        "local",
        "a.b.c",
    ];
    let mut source = Source::new(data);
    let count = 1 + source.below(MAX_QUESTIONS + 1);
    let mut packet = source.u16().to_be_bytes().to_vec();
    packet.extend([0, 0]);
    packet.extend((count as u16).to_be_bytes());
    packet.extend([0; 6]);
    let mut starts = Vec::new();
    for _ in 0..count {
        let start = packet.len();
        match source.byte() {
            choice @ 0..=127 => {
                let name = NAMES[usize::from(choice) % NAMES.len()];
                for label in name.split('.').filter(|label| !label.is_empty()) {
                    packet.push(label.len() as u8);
                    packet.extend(label.as_bytes());
                }
                packet.push(0);
            }
            128..=191 if !starts.is_empty() => {
                let target: usize = source.pick(&starts);
                packet.extend((0xc000 | target as u16).to_be_bytes());
            }
            _ => {
                packet.push(3);
                packet.extend(source.array::<3>());
                packet.extend((0xc000 | source.u16()).to_be_bytes());
            }
        }
        starts.push(start);
        packet.extend(source.pick(&[TYPE_PTR, TYPE_SRV, TYPE_TXT, TYPE_A, TYPE_ANY, 28]).to_be_bytes());
        packet.extend(source.pick(&[CLASS_IN, CLASS_ANY, 0x8001, 3]).to_be_bytes());
    }
    super::probe::packet(&packet);
}
