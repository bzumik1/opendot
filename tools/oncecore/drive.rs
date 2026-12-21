pub(in crate::live_voice) fn e2e(
    mut config: Config,
    addr: SocketAddr,
    channel: &mut Channel,
) -> Result<(), String> {
    use std::{fs, path::Path};
    assert_eq!(addr, "127.0.0.1:1234".parse().unwrap());
    use crate::voice::{AudioSource, Capture as StateOfSource, FRAME_BYTES, Supply};
    struct Speech(VecDeque<u8>);
    impl AudioSource for Speech {
        fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
            for byte in frame {
                *byte = self.0.pop_front().unwrap_or(0);
            }
            Supply::Frame
        }

        fn capture(&self) -> StateOfSource {
            StateOfSource::Running
        }

        #[cfg(any(feature = "simulated-peripherals", feature = "ul9-ring"))]
        fn discard(&mut self) {}
    }
    let case = fs::read_to_string("case").unwrap();
    if matches!(case.as_str(), "tap" | "tapmute") {
        return period::speech(config, addr, channel, case == "tapmute");
    }
    let voice = Arc::new(if case.is_empty() {
        Voice::synthetic()
    } else {
        let samples = fs::read("/stimulus/input").unwrap();
        assert_eq!(samples.len(), 64000);
        Voice::with_source(
            Default::default(),
            Box::new(move |_| Some(Box::new(Speech(samples.clone().into())))),
        )
    });
    config.enable_voice(Arc::clone(&voice))?;
    let server = Server::bind(addr, config)?;
    thread::spawn(move || server.run());
    fs::write("bound", "").unwrap();
    let mut control = Controller {
        channel: Some(channel),
        ..Default::default()
    };
    let mut input = Fake {
        state: Some(State::Open),
        ..Default::default()
    };
    let mut panel = VecDeque::new();
    let mut subscribed = false;
    loop {
        control.tick(&voice, &mut input, &mut panel)?;
        let status = voice.status();
        assert_eq!((status.run, status.sent, input.opens), (0, 0, 0));
        if status.subscribed && !subscribed {
            fs::write("subscribed", "").unwrap();
            subscribed = true;
        }
        if Path::new("tap").exists() {
            assert!(subscribed && status.subscribed);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panel.push_back(Key::Tap);
    control.tick(&voice, &mut input, &mut panel)?;
    assert!(control.active);
    fs::write("opened", "").unwrap();
    while !control.finished {
        thread::sleep(Duration::from_millis(2));
        if let Err(error) = control.tick(&voice, &mut input, &mut panel) {
            assert!(matches!(case.as_str(), "reverse" | "silence"));
            assert!(matches!(error.as_str(), "Assist client lost" | "Assist did not complete"));
            assert!(control.channel.as_ref().unwrap().ready);
            assert_eq!((input.opens, input.closes), (1, 1));
            let status = voice.status();
            assert_eq!(status.run, 1);
            voice.close();
            assert!(voice.wait_supervised(|| channel.check()).is_err());
            fs::write("frames", status.sent.to_string()).unwrap();
            fs::write("proof", "lost").unwrap();
            return Err(error);
        }
    }
    assert!(control.channel.as_ref().unwrap().ready);
    assert_eq!((input.opens, input.closes), (1, 1));
    let status = voice.status();
    assert_eq!(status.run, 1);
    assert!(status.sent > 0);
    voice.close();
    voice.wait_supervised(|| channel.check())?;
    fs::write("frames", status.sent.to_string()).unwrap();
    fs::write("proof", "drained").unwrap();
    Ok(())
}
