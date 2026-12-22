use super::*;
use crate::{proto::Message, source::Source};

pub fn payload(data: &[u8]) {
    let taken = Instant::now();
    let read = epoch(data);
    match Sample::parse(data, taken) {
        Some(sample) => {
            assert!(sample.epoch >= EARLIEST);
            assert_eq!(read, Ok(u32::try_from(sample.epoch).ok()));
            assert!(sample.now().as_secs() >= sample.epoch);
        }
        None => assert!(!matches!(read, Ok(Some(epoch)) if u64::from(epoch) >= EARLIEST)),
    }
}

pub fn clock(data: &[u8]) {
    let mut source = Source::new(data);
    let (clock, wake) = Clock::pair(Duration::from_secs(60)).expect("a socket pair");
    let age = Duration::from_millis(u64::from(source.u16()) * 2);
    if let Some(sent) = Instant::now().checked_sub(age) {
        let late = clock.expired(sent);
        assert!(late || age <= Duration::from_secs(60), "an old answer counts");
        assert!(!late || sent.elapsed() > Duration::from_secs(60), "a new answer is late");
    }
    let going = AtomicBool::new(true);
    let mut outstanding = false;
    let mut closed = false;
    while !source.is_empty() {
        match source.byte() % 6 {
            0 => {
                clock.lock().phase = Phase::Wanted;
                outstanding = false;
            }
            1 => outstanding |= clock.take_request(),
            2 | 3 => {
                let before = clock.lock().answer.map(|(round, _)| round);
                let value = source.u32();
                let payload = if source.bool() {
                    source.block().to_vec()
                } else {
                    Message::default().fixed32(1, value).into_bytes()
                };
                let round = clock.lock().round;
                clock.receive(&payload);
                let after = clock.lock().answer.map(|(round, _)| round);
                if outstanding {
                    assert_eq!(after, Some(round));
                    assert!(!clock.take_request());
                } else {
                    assert_eq!(after, before, "an unasked answer was taken");
                }
                outstanding = false;
            }
            4 => {
                assert_eq!(clock.sample(&going).err(), Some(Missing::Cancelled));
            }
            _ => {
                clock.close();
                closed = true;
            }
        }
        assert_eq!(clock.lock().closed, closed);
    }
    drop(wake);
}
