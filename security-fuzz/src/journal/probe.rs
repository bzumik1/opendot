use super::*;
use crate::{
    common::{device_key, identity},
    source::Source,
};

fn accepted(entries: &Entries, text: &str) {
    assert_eq!(entries.format(), text, "a journal line was read leniently");
    for (at, job) in entries.jobs.iter().enumerate() {
        assert!(job.op.is_update() && is_name(&job.device) && is_request(&job.request));
        assert!(entries.jobs[..at].iter().all(|j| j.device != job.device));
        assert_eq!(entries.job(&job.device), Some(job));
    }
}

pub fn text(data: &[u8]) {
    let mut source = Source::new(data);
    let text = if source.bool() {
        String::from_utf8_lossy(source.rest()).into_owned()
    } else {
        let mut text = format!(
            "{}\n",
            source.pick(&[IDLE_HEADER, OPEN_HEADER, "opendot-ota-journal 1"])
        );
        let request = "0123456789abcdef0123456789abcdef";
        let build = identity_text(&identity([source.byte(); 8]));
        let key = hex(&device_key(1).verifying_key().to_bytes());
        text.push_str(&source.text(&[
            " ",
            "\n",
            "previous",
            "job",
            "done",
            "echo",
            "sent",
            "-",
            "install",
            "rollback",
            "abandon",
            request,
            &build,
            &key,
            "failed",
        ]));
        text
    };
    match Entries::read(&text) {
        Ok(entries) => accepted(&entries, &text),
        Err(JournalError::Unbound) => assert!(text.starts_with(IDLE_HEADER)),
        Err(_) => {}
    }
}

fn word(source: &mut Source) -> String {
    let length = 1 + source.below(64);
    let word: String = (0..length)
        .map(|_| char::from(source.pick(b"aZ09")))
        .collect();
    assert!(is_name(&word));
    word
}

pub fn entries(data: &[u8]) {
    let mut source = Source::new(data);
    let mut entries = Entries::default();
    for _ in 0..source.below(12) {
        let device = source.pick(&["kitchen", "office", "hall"]).to_owned();
        let request = hex(&[source.byte(); 16]);
        match source.byte() % 3 {
            0 => {
                entries.previous.insert(device, word(&mut source));
            }
            1 if entries.job(&device).is_none() => entries.jobs.push(Job {
                device,
                key: source.array(),
                request,
                op: source.pick(&[Op::Install, Op::Rollback]),
                version: word(&mut source),
                build: identity(source.array()),
                attempts_before: source.number() as usize,
                from: source
                    .bool()
                    .then(|| (word(&mut source), identity(source.array()))),
                sent: source.bool(),
            }),
            _ => {
                for _ in 0..1 + source.below(80) {
                    entries.finish(Done {
                        device: device.clone(),
                        request: request.clone(),
                        op: source.pick(&Op::ALL),
                        version: "one".to_owned(),
                        error: source.bool().then(|| "device_refused:busy".to_owned()),
                    });
                }
                assert!(entries.jobs.iter().all(|j| j.request != request));
            }
        }
    }
    for device in ["kitchen", "office", "hall"] {
        let kept = entries.done.iter().filter(|d| d.device == device).count();
        assert!(kept <= KEPT_PER_DEVICE);
    }
    let text = entries.format();
    assert_eq!(Entries::read(&text).expect("what was written"), entries);
}
