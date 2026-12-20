use super::*;
use crate::{
    encrypted_loop::{monotonic, timed_stream},
    ring_monitor::{Monitor, Request},
    voice::{Outlet, RUN_RESPONSE},
};
use opendot_peripherals::{health::STABLE, scene};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Consumer {
    pub(super) requests: Vec<Vec<u8>>,
    pub(super) samples: Vec<i16>,
}

impl Outlet for Consumer {
    fn writable(&self) -> std::io::Result<bool> {
        Ok(true)
    }

    fn send(&mut self, kind: u32, payload: &[u8]) -> std::io::Result<()> {
        match kind {
            RUN_REQUEST => self.requests.push(payload.to_vec()),
            AUDIO => self.samples.extend(decoded(&audio(payload).unwrap())),
            _ => {}
        }
        Ok(())
    }

    fn send_first(&mut self, kind: u32, payload: &[u8]) -> std::io::Result<()> {
        self.send(kind, payload)
    }
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest with the Okay Nabu model and synthetic speech"]
fn ul9_timed_ring_wake() {
    const PERIOD: usize = voice_input::alsa::PERIOD;
    const SLOT: usize = voice_input::FRAME_BYTES;
    const BLUE_DELAY: usize = 7;

    let fixture = |name| PathBuf::from(env::var_os(name).unwrap());
    let model = fixture("OPENDOT_WAKE_WORD_MODEL");
    let detector = Detector::load(&read(&model, MAX_MODEL).unwrap()).unwrap();
    assert_eq!(detector.known().phrase, "Okay Nabu");
    let speech = recording(&fixture("OPENDOT_WAKE_WORD_SPEECH")).unwrap();
    let command = recording(&fixture("OPENDOT_WAKE_WORD_COMMAND")).unwrap();
    let (source, word_end, command_end) = ul9::wake_source(&speech, &command);

    let clock = monotonic();
    let microphones = Microphones::new(clock.clone(), SEED);
    let (input, tap) = Input::ul9(
        microphones.switch(),
        POLARITY,
        0,
        policy(250),
        clock.clone(),
    )
    .unwrap();
    let source_tap = tap.clone();
    let voice = Arc::new(Voice::with_source(
        Timing {
            answer: Duration::from_secs(5),
            ..Timing::default()
        },
        Box::new(move |frames| {
            let session = source_tap.start(frames as usize * FRAME_SAMPLES)?;
            Some(Box::new(TapSource(session)))
        }),
    ));
    voice.set_ring(false);
    let link = subscribe(&voice);
    let mut capture = Capture {
        voice: voice.clone(),
        real: clock.clone(),
        clock,
        stepped: None,
        microphones,
        seen: input.state(),
        input,
        tap,
        listener: None,
        speech: Vec::new(),
        blocks: Blocks::default(),
    };

    let settled = command_end
        + capture.input.retention_frames()
        + micprobe::decimate::VOICE_TAPS
        + FRAME_SAMPLES * ul9::FACTOR;
    let mut monitor = Monitor::default();
    let mut consumer = Consumer::default();
    let (raw, first, before_blue) = timed_stream(&source, |read| {
        let mut buffer = vec![0; PERIOD * SLOT];
        let mut next = |capture: &mut Capture, buffer: &mut [u8]| {
            let end = read(buffer);
            capture.microphones.lose_frames(PERIOD as u64);
            capture.deliver(buffer, end)
        };
        for _ in 0..1100 {
            if next(&mut capture, &mut buffer) == State::Open {
                break;
            }
        }
        assert_eq!(capture.input.state(), State::Open);

        let now = Instant::now();
        let mut at = now - STABLE;
        while at <= now {
            assert!(!voice.status().ready);
            assert!(voice.listening().is_none());
            monitor.step(&voice, at, |request| {
                assert_eq!(request, Request::Probe);
                true
            });
            at += Duration::from_millis(200);
        }
        assert!(voice.status().ready);
        assert!(voice.listening().is_some());
        capture.listener = Some(Listener::new(voice.clone(), detector, capture.tap.clone()));

        let mut raw = Vec::new();
        for _ in 0..400 {
            let state = next(&mut capture, &mut buffer);
            assert_eq!(state, State::Open);
            voice.step(link.id, &mut consumer).unwrap();
            assert!(consumer.samples.is_empty());
            if voice.status().run != 0 {
                raw.extend_from_slice(&buffer);
                break;
            }
            assert!(consumer.requests.is_empty());
        }
        let settings = Message::default().float(3, 1.0).into_bytes();
        assert_eq!(
            consumer.requests,
            [Message::default()
                .bool(1, true)
                .uint(3, 1)
                .bytes(4, &settings)
                .string(5, "Okay Nabu")
                .into_bytes()]
        );
        let first = source
            .chunks_exact(SLOT)
            .position(|frame| frame == &raw[..SLOT])
            .unwrap();
        link.receive(RUN_RESPONSE, &[]).unwrap();

        for _ in 0..BLUE_DELAY {
            let state = next(&mut capture, &mut buffer);
            assert_eq!(state, State::Open);
            raw.extend_from_slice(&buffer);
            voice.step(link.id, &mut consumer).unwrap();
            assert_eq!(voice.status().phase, "streaming");
            assert!(!voice.is_confirmed());
            assert!(consumer.samples.is_empty());
        }
        let before_blue = first + raw.len() / SLOT;
        assert!(before_blue < ul9::COMMAND_START);
        let mut shown = false;
        monitor.step(&voice, Instant::now(), |request| {
            assert_eq!(request, Request::Show(scene::Voice::Ready));
            shown = true;
            true
        });
        assert!(shown && voice.is_confirmed());
        voice.step(link.id, &mut consumer).unwrap();
        assert!(
            consumer.samples.is_empty(),
            "queued PCM survived blue confirmation"
        );

        thread::sleep(Duration::from_millis(50));
        while first + raw.len() / SLOT < settled {
            assert!(first + raw.len() / SLOT < source.len() / SLOT);
            let state = next(&mut capture, &mut buffer);
            assert_eq!(state, State::Open);
            raw.extend_from_slice(&buffer);
            monitor.step(&voice, Instant::now(), |request| {
                assert_eq!(request, Request::Refresh);
                true
            });
            voice.step(link.id, &mut consumer).unwrap();
            assert_eq!(voice.status().phase, "streaming");
        }
        (raw, first, before_blue)
    });

    assert_eq!(capture.tap.dropped(), 0);
    assert_eq!(consumer.requests.len(), 1);
    assert_eq!(raw, source[first * SLOT..first * SLOT + raw.len()]);
    let reference = ul9::decimated(&raw, 0);
    assert!(consumer.samples.len() >= FRAME_SAMPLES);
    let offset = reference
        .windows(FRAME_SAMPLES)
        .position(|samples| samples == &consumer.samples[..FRAME_SAMPLES])
        .unwrap();
    assert_eq!(
        consumer.samples,
        reference[offset..offset + consumer.samples.len()]
    );
    let from = first + offset * ul9::FACTOR;
    let through = from + consumer.samples.len() * ul9::FACTOR;
    let taps = micprobe::decimate::VOICE_TAPS;
    assert!(
        from >= before_blue + taps,
        "PCM starts at {from}, blue followed {before_blue}"
    );
    assert!(from >= word_end + taps, "wake samples reached the consumer");
    assert!(
        from <= ul9::COMMAND_START,
        "the beginning of the command was discarded"
    );
    assert!(
        through >= command_end + taps,
        "the end of the command was discarded"
    );
    let command = (ul9::COMMAND_START - from) / ul9::FACTOR..(command_end - from) / ul9::FACTOR;
    assert!(peak(&consumer.samples[command]) > 1000);
}
