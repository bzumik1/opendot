pub(in crate::live_voice) fn e2e(
    mut config: Config,
    addr: SocketAddr,
    channel: &mut Channel,
) -> Result<(), String> {
    use std::{fs, path::Path};
    assert_eq!(addr, "127.0.0.1:1234".parse().unwrap());
    let voice = Arc::new(Voice::synthetic());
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
        control.tick(&voice, &mut input, &mut panel)?;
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
