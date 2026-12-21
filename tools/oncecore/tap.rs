struct SpeechCapture {
    core: input::Core,
    time: Arc<AtomicU64>,
    due: Option<Instant>,
    stimulus: VecDeque<i16>,
    released: Vec<u8>,
    spoken: usize,
    cued: bool,
    interrupt: bool,
    muted: bool,
    parked: bool,
}

impl Capture for SpeechCapture {
    fn idle(&mut self) -> Result<MuteReading, String> {
        Ok(MuteReading::Unmuted)
    }

    fn start(&mut self, mut current: impl FnMut() -> bool) -> Result<bool, String> {
        assert!(self.due.replace(Instant::now()).is_none());
        Ok(current())
    }

    fn next(&mut self) -> Result<super::State, String> {
        assert!(!self.parked && !self.muted);
        let due = self.due.as_mut().unwrap();
        *due += TICK;
        thread::sleep(due.saturating_duration_since(Instant::now()));
        let mono_ns = self.time.fetch_add(20_000_000, Ordering::SeqCst) + 20_000_000;
        let mut block = vec![vec![0; (UL9_RATE / 50) as usize]; UL9_CHANNELS];
        for mic in &mut block[..3] {
            mic.fill(1 << 16);
        }
        if self.cued {
            for group in block[0].chunks_exact_mut(6) {
                let sample = self.stimulus.pop_front().unwrap_or_default();
                if sample != 0 {
                    group.fill(i32::from(sample) << 16);
                }
            }
            self.spoken += 1;
            self.muted = self.interrupt && self.spoken == 45;
            if self.muted {
                assert!(block[0].iter().any(|x| x.unsigned_abs() > 100 << 16));
            }
        }
        let reading = if self.muted {
            MuteReading::Muted
        } else {
            MuteReading::Unmuted
        };
        let state = self.core.process(
            &block,
            input::Captured {
                mono_ns,
                uncertainty_ns: 0,
            },
            |samples| {
                self.released
                    .extend(samples.iter().flat_map(|&x| tap::pcm(x).to_le_bytes()))
            },
            |pipeline, _, _| {
                pipeline.observe(TimedReading {
                    reading,
                    taken_ns: mono_ns,
                });
                Ok((Status::Ok, Some(mono_ns)))
            },
        );
        assert_eq!(
            self.muted,
            state == State::Closed(Reason::Gate(Closed::Muted))
        );
        Ok(match state {
            State::Open => super::State::Open,
            State::Rearming => super::State::Rearming,
            State::Closed(Reason::Gate(reason)) => {
                super::State::Closed(super::Reason::Gate(reason))
            }
            _ => panic!("unexpected capture fault"),
        })
    }

    fn park(&mut self) -> Result<(), String> {
        assert!(!self.parked);
        self.parked = true;
        Ok(())
    }
}

pub(super) fn speech(
    mut config: Config,
    addr: SocketAddr,
    channel: &mut Channel,
    interrupt: bool,
) -> Result<(), String> {
    use std::{fs, path::Path};
    let time = Arc::new(AtomicU64::new(1_000_000_000));
    let clock = Arc::clone(&time);
    let (core, tap) = input::Core::new(
        Layout::ul9(Sku::Tlv320adc5140),
        0,
        Policy::synthetic(UL9_RATE),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    )
    .unwrap();
    let bytes = fs::read("/stimulus/input").unwrap();
    assert_eq!(bytes.len(), 64000);
    let mut input = SpeechCapture {
        core,
        time,
        due: None,
        stimulus: bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(i16::from_le_bytes)
            .collect(),
        released: Vec::new(),
        spoken: 0,
        cued: false,
        interrupt,
        muted: false,
        parked: false,
    };
    let voice = Arc::new(adapter::voice(tap.clone()));
    config.enable_voice(Arc::clone(&voice))?;
    let server = Server::bind(addr, config)?;
    thread::spawn(move || server.run());
    fs::write("bound", "").unwrap();
    let mut control = Controller {
        channel: Some(channel),
        ..Default::default()
    };
    let mut panel = VecDeque::new();
    loop {
        control.tick(&voice, &mut input, &mut panel)?;
        let status = voice.status();
        assert_eq!((status.run, status.sent, input.due), (0, 0, None));
        if status.subscribed && !Path::new("subscribed").exists() {
            fs::write("subscribed", "").unwrap();
        }
        if Path::new("tap").exists() {
            assert!(status.subscribed);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    panel.push_back(Key::Tap);
    let result = loop {
        if voice.needs_audio() {
            assert_eq!(tap.dropped(), 0);
        }
        let result = control.tick(&voice, &mut input, &mut panel);
        if panel.is_empty() && !Path::new("opened").exists() {
            assert!(input.due.is_some());
            fs::write("opened", "").unwrap();
        }
        if result.is_err() || control.finished {
            break result;
        }
        if !input.cued
            && control.channel.as_ref().unwrap().ready
            && fs::read_to_string("diag").unwrap().contains("Speak now.")
        {
            input.cued = true;
            fs::write("cue_ms", start.elapsed().as_millis().to_string()).unwrap();
        }
        if control.finishing {
            thread::sleep(Duration::from_millis(2));
        }
    };
    assert!(input.cued && input.parked && !voice.needs_audio());
    assert_eq!(input.muted, interrupt);
    let status = voice.status();
    assert_eq!(status.run, 1);
    assert!(status.sent > 0);
    assert_eq!(control.finished, !interrupt);
    assert!(!interrupt || !control.active);
    if interrupt && Path::new("hold").exists() {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !Path::new("observed").exists() {
            assert!(Instant::now() < deadline);
            channel.check()?;
            thread::sleep(Duration::from_millis(5));
        }
    }
    voice.close();
    let delivery = voice.wait_supervised(|| channel.check());
    fs::write("skip", tap.skipped_samples_since(20_000_000).to_string()).unwrap();
    fs::write("released", input.released).unwrap();
    fs::write("frames", status.sent.to_string()).unwrap();
    if interrupt {
        assert_eq!(result.as_ref().unwrap_err(), "Action cancelled");
        fs::write("delivery", delivery.unwrap_err()).unwrap();
        fs::write("proof", "lost").unwrap();
        return result;
    }
    result?;
    delivery?;
    fs::write("proof", "drained").unwrap();
    Ok(())
}
