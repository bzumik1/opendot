use super::{super::rejoin as step, *};

const PART: usize = 9_600;

fn patient() -> Pace {
    Pace {
        rejoin: Duration::from_secs(4),
        ..short_pace()
    }
}

fn silence(stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.read(&mut [0; 1]);
}

fn once_silent(
    sent: usize,
    first: Vec<i16>,
    then: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static,
) -> Shop {
    let asked = AtomicUsize::new(0);
    Shop::new(move |path, mut stream| {
        if path.ends_with("a.wav") && asked.fetch_add(1, Ordering::SeqCst) == 0 {
            file(&mut stream, &first[..sent]);
            silence(&mut stream);
        } else {
            then(path, &mut stream);
        }
    })
}

fn wait_until_away(rig: &Rig, shop: &Shop) {
    rig.wait("the second request", |_| shop.paths().len() == 2);
    rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
}

fn same_but_for_the_fade(heard: &[i16], source: &[i16], from: usize) {
    assert_eq!(heard.len(), source.len());
    assert_eq!(heard[..from], source[..from]);
    let steady = source.len().min(from + FADE_IN);
    assert_eq!(heard[steady..], source[steady..]);
}

#[test]
fn a_file_goes_on_at_the_sample_where_the_source_went_silent() {
    for sent in [2_400, PART, PART + 777] {
        let source = ramp(RATE);
        let whole = source.clone();
        let shop = once_silent(sent, source.clone(), move |_, stream| file(stream, &whole));
        let rig = Rig::paced(&shop, patient());
        rig.play(&shop.url("a.wav"));
        rig.idle();
        let takes = rig.booth.takes();
        assert_eq!(takes.len(), 2);
        assert!(takes[0].drained && !takes[0].discarded);
        assert_eq!(takes[0].samples.len(), sent);
        same_but_for_the_fade(&rig.booth.samples(), &source, sent);
        assert_eq!(shop.paths(), ["a.wav", "a.wav"]);
    }
}

#[test]
fn the_output_is_released_while_the_source_is_away() {
    let shop = once_silent(PART, ramp(PART), |_, stream| silence(stream));
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    wait_until_away(&rig, &shop);
    assert!(rig.player.quiet());
    assert_eq!(rig.activity(), Activity::Playing);
    rig.idle();
    assert_eq!(rig.booth.samples(), ramp(PART));
}

#[test]
fn a_server_that_is_gone_for_a_while_is_asked_until_it_is_back() {
    let source = ramp(RATE / 2);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let whole = source.clone();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        drop(listener);
        file(&mut stream, &whole[..PART]);
        thread::sleep(Duration::from_millis(1_200));
        let listener = TcpListener::bind(addr).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        file(&mut stream, &whole);
    });
    let shop = Shop {
        addr,
        paths: Arc::default(),
        open: Arc::default(),
        done: Arc::default(),
        thread: None,
    };
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.idle();
    server.join().unwrap();
    same_but_for_the_fade(&rig.booth.samples(), &source, PART);
}

#[test]
fn a_live_source_goes_on_from_now() {
    let long = RATE * 3;
    let shop = once_silent(long, vec![1_000; long], |_, stream| {
        ok(stream, RATE as u32);
        for _ in 0..70 {
            if stream.write_all(&bytes(&[2_000; RATE / 20])).is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    });
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.wait("the first part", |rig| rig.booth.count() >= long);
    rig.wait("the live part", |rig| {
        rig.booth.count() > long + FADE_IN + RATE / 2
    });
    let takes = rig.booth.takes();
    assert_eq!(takes[0].samples, vec![1_000; long]);
    assert!(takes[1].samples[FADE_IN..].iter().all(|&s| s == 2_000));
    assert!(takes[1].begun - takes[0].last < Duration::from_secs(4));
}

#[test]
fn a_source_that_goes_silent_again_without_new_sound_ends() {
    let source = ramp(PART);
    let again = source.clone();
    let shop = once_silent(PART, source.clone(), move |path, stream| {
        if path.ends_with("b.wav") {
            file(stream, &[3_000; 480]);
        } else {
            file(stream, &again);
            silence(stream);
        }
    });
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.enqueue(&shop.url("b.wav"));
    rig.idle();
    let heard = rig.booth.samples();
    assert_eq!(heard[..PART], source);
    assert_eq!(heard[PART..], [3_000; 480]);
    assert_eq!(shop.paths(), ["a.wav", "a.wav", "b.wav"]);
}

fn a_bit_more_each_time(whole: Vec<i16>) -> Shop {
    let asked = AtomicUsize::new(0);
    Shop::new(move |_, mut stream| {
        let sent = PART * (asked.fetch_add(1, Ordering::SeqCst) + 1);
        file(&mut stream, &whole[..sent.min(whole.len())]);
        if sent < whole.len() {
            silence(&mut stream);
        }
    })
}

#[test]
fn a_source_that_goes_on_may_go_silent_again_later() {
    let shop = a_bit_more_each_time(ramp(PART * 4));
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.count(), PART * 4);
    assert_eq!(shop.paths().len(), 4);
}

#[test]
fn a_source_that_goes_silent_over_and_over_ends() {
    let shop = a_bit_more_each_time(ramp(PART * 9));
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.count(), PART * 4);
    assert_eq!(shop.paths().len(), 4);
}

#[test]
fn a_minute_of_new_sound_allows_more_returns() {
    let format = Format {
        rate: 48_000,
        channels: 1,
    };
    let minute = 60 * 96_000;
    let mut returns = step::Returns::default();
    for turn in 1..=20 {
        assert!(returns.allow(format, minute * turn));
    }
    let last = minute * 20;
    assert!(returns.allow(format, last + 2));
    assert!(returns.allow(format, last + 4));
    assert!(!returns.allow(format, last + 6));
    assert!(returns.allow(format, last + 6 + minute));
    assert!(!returns.allow(format, last + 6 + minute));
}

#[test]
fn an_answer_that_is_no_stream_ends_the_item_and_the_next_one_plays() {
    type Answer = fn(&mut TcpStream);
    let answers: [Answer; 4] = [
        |stream| drop(stream.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n")),
        |stream| drop(stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /x\r\n\r\n")),
        |stream| drop(stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nno sound")),
        |stream| ok(stream, 44_100),
    ];
    for answer in answers {
        let shop = once_silent(PART, ramp(PART), move |path, stream| {
            if path.ends_with("b.wav") {
                file(stream, &[3_000; 480]);
            } else {
                answer(stream);
            }
        });
        let rig = Rig::paced(&shop, patient());
        rig.play(&shop.url("a.wav"));
        rig.enqueue(&shop.url("b.wav"));
        rig.idle();
        assert_eq!(rig.booth.count(), PART + 480);
        assert_eq!(shop.paths(), ["a.wav", "a.wav", "b.wav"]);
    }
}

#[test]
fn a_file_that_became_shorter_ends_without_a_repeat() {
    let source = ramp(PART);
    let shorter = source[..PART / 2].to_vec();
    let shop = once_silent(PART, source.clone(), move |_, stream| {
        file(stream, &shorter)
    });
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.samples(), source);
    assert_eq!(shop.paths(), ["a.wav", "a.wav"]);
}

#[test]
fn a_cut_connection_is_not_asked_again() {
    let shop = Shop::new(|_, mut stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99999\r\n\r\n");
        let _ = stream.write_all(&header(RATE as u32, 1, None));
        let _ = stream.write_all(&bytes(&ramp(PART)));
    });
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.samples(), ramp(PART));
    assert_eq!(shop.paths(), ["a.wav"]);
}

#[test]
fn a_source_of_music_assistant_is_not_asked_again() {
    let shop = once_silent(PART, ramp(PART), |_, stream| file(stream, &ramp(RATE)));
    let rig = Rig::paced(&shop, patient());
    let mut entry = rig
        .player
        .admit_media(&shop.url("a.wav"), Order::now())
        .unwrap();
    entry.repeatable = false;
    let feed = Feed::start(&entry, &rig.player.desk).unwrap();
    let last = loop {
        match feed.next(Duration::from_secs(5)).unwrap() {
            Event::Format(_) | Event::Block(_) => {}
            last => break last,
        }
    };
    assert!(matches!(last, Event::Failed(reason) if reason == "stream stalled"));
    assert_eq!(shop.paths(), ["a.wav"]);
}

#[test]
fn a_stop_ends_the_wait_at_once() {
    let shop = once_silent(PART, ramp(PART), |_, stream| silence(stream));
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    wait_until_away(&rig, &shop);
    rig.player.stop();
    let asked = Instant::now();
    rig.idle();
    assert!(asked.elapsed() < Duration::from_millis(200));
    assert_eq!(rig.booth.samples(), ramp(PART));
}

#[test]
fn a_pause_during_the_wait_is_kept() {
    let source = ramp(RATE / 2);
    let whole = source.clone();
    let shop = once_silent(PART, source.clone(), move |_, stream| {
        thread::sleep(Duration::from_millis(200));
        file(stream, &whole);
    });
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    wait_until_away(&rig, &shop);
    rig.player.transport(Transport::Pause);
    rig.silent(Duration::from_millis(500));
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::Play);
    rig.idle();
    same_but_for_the_fade(&rig.booth.samples(), &source, PART);
}

#[test]
fn an_announcement_during_the_wait_plays_and_the_music_follows() {
    let source = ramp(RATE / 2);
    let whole = source.clone();
    let shop = once_silent(PART, source.clone(), move |path, stream| {
        if path.ends_with("speech.wav") {
            file(stream, &[3_000; 4_800]);
        } else {
            thread::sleep(Duration::from_millis(250));
            file(stream, &whole);
        }
    });
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    wait_until_away(&rig, &shop);
    rig.player
        .announce(&shop.url("speech.wav"), Order::now())
        .unwrap();
    rig.idle();
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 4, "music, cue, speech, music");
    assert_eq!(takes[2].samples, vec![3_000; 4_800]);
    let heard = [takes[0].samples.clone(), takes[3].samples.clone()].concat();
    same_but_for_the_fade(&heard, &source, PART);
}

#[test]
fn the_search_for_a_lost_source_ends_after_five_minutes() {
    assert_eq!(Pace::default().rejoin, Duration::from_secs(300));
}
