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
fn a_file_plays_on_while_a_silent_source_is_asked_again() {
    let source = ramp(RATE * 3 / 2);
    let whole = source.clone();
    let shop = once_silent(RATE, source.clone(), move |_, stream| file(stream, &whole));
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    assert!(rig.booth.count() < RATE);
    rig.idle();
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 2);
    let silent = takes[1].begun - takes[0].last;
    assert!(silent < Duration::from_millis(200), "{silent:?}");
    same_but_for_the_fade(&rig.booth.samples(), &source, RATE);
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
    same_but_for_the_fade(&rig.booth.samples(), &source, PART);
    server.join().unwrap();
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
fn a_source_that_goes_silent_again_without_new_sound_ends_after_the_limit() {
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
    let rig = Rig::paced(
        &shop,
        Pace {
            rejoin: Duration::from_millis(1_500),
            ..patient()
        },
    );
    rig.play(&shop.url("a.wav"));
    rig.enqueue(&shop.url("b.wav"));
    rig.idle();
    let heard = rig.booth.samples();
    assert_eq!(heard[..PART], source);
    assert_eq!(heard[PART..], [3_000; 480]);
    let paths = shop.paths();
    assert!((4..=8).contains(&paths.len()), "{paths:?}");
    let takes = rig.booth.takes();
    let wait = takes[1].begun - takes[0].last;
    assert!(wait < Duration::from_secs(3), "{wait:?}");
}

#[test]
fn a_source_that_fails_again_during_the_return_is_asked_until_it_is_back() {
    type Answer = fn(&mut TcpStream, &[i16]);
    let answers: [(&str, Answer); 9] = [
        ("closed without an answer", |_, _| {}),
        ("silent before the head", |stream, _| silence(stream)),
        ("an empty body", |stream, _| {
            drop(stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n"))
        }),
        ("an empty chunked body", |stream, _| {
            let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
            drop(stream.write_all(head));
        }),
        ("silent before the sound", |stream, _| {
            drop(stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n"));
            silence(stream);
        }),
        ("a header without sound", |stream, _| {
            ok(stream, RATE as u32)
        }),
        ("ends before the place", |stream, whole| {
            file(stream, &whole[..PART / 2])
        }),
        ("silent before the place", |stream, whole| {
            file(stream, &whole[..PART / 2]);
            silence(stream);
        }),
        ("silent at the place", |stream, whole| {
            file(stream, &whole[..PART]);
            silence(stream);
        }),
    ];
    for (name, answer) in answers {
        let source = ramp(RATE / 2);
        let whole = source.clone();
        let returns = AtomicUsize::new(0);
        let shop = once_silent(PART, source.clone(), move |_, stream| {
            if returns.fetch_add(1, Ordering::SeqCst) < 2 {
                answer(stream, &whole);
            } else {
                file(stream, &whole);
            }
        });
        let rig = Rig::paced(&shop, patient());
        rig.play(&shop.url("a.wav"));
        rig.idle();
        assert_eq!(shop.paths().len(), 4, "{name}");
        same_but_for_the_fade(&rig.booth.samples(), &source, PART);
    }
}

#[test]
fn a_connection_cut_at_the_place_is_part_of_the_same_return() {
    let source = ramp(RATE / 2);
    let whole = source.clone();
    let asked = AtomicUsize::new(0);
    let shop = once_silent(PART, source.clone(), move |_, stream| {
        if asked.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99999\r\n\r\n");
            let _ = stream.write_all(&header(RATE as u32, 1, None));
            let _ = stream.write_all(&bytes(&whole[..PART]));
        } else {
            file(stream, &whole);
        }
    });
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(shop.paths().len(), 3);
    same_but_for_the_fade(&rig.booth.samples(), &source, PART);
}

#[test]
fn a_connection_cut_at_the_place_over_and_over_is_not_asked_without_a_pause() {
    let source = ramp(RATE / 2);
    let whole = source.clone();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let shop = once_silent(PART, source.clone(), move |_, stream| {
        let count = {
            let mut seen = seen.lock().unwrap();
            seen.push(Instant::now());
            seen.len()
        };
        let sent = if count < 6 { PART } else { whole.len() };
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99999\r\n\r\n");
        let _ = stream.write_all(&header(RATE as u32, 1, None));
        let _ = stream.write_all(&bytes(&whole[..sent]));
    });
    let retry = Duration::from_millis(150);
    let rig = Rig::paced(&shop, Pace { retry, ..patient() });
    rig.play(&shop.url("a.wav"));
    rig.idle();
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 6);
    for pair in asked.windows(2) {
        assert!(pair[1] - pair[0] >= retry, "{:?}", pair[1] - pair[0]);
    }
    same_but_for_the_fade(&rig.booth.samples(), &source, PART);
}

fn slowly(stream: &mut TcpStream, samples: &[i16]) {
    for part in samples.chunks(RATE / 20) {
        if stream.write_all(&bytes(part)).is_err() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_slow_file_that_began_again_goes_on_at_its_new_place() {
    let first = RATE * 5 / 2;
    let source: Vec<i16> = (0..RATE * 7 / 2).map(|at| (at / 24) as i16).collect();
    let whole = source.clone();
    let asked = AtomicUsize::new(0);
    let shop = Shop::new(
        move |_, mut stream| match asked.fetch_add(1, Ordering::SeqCst) {
            0 => {
                file(&mut stream, &whole[..first]);
                silence(&mut stream);
            }
            1 => {
                ok(&mut stream, RATE as u32);
                slowly(&mut stream, &whole);
            }
            2 => {
                file(&mut stream, &whole[..RATE]);
                silence(&mut stream);
            }
            _ => file(&mut stream, &whole),
        },
    );
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.wait("the first part", |rig| rig.booth.count() >= first);
    rig.wait("the last part", |rig| rig.booth.takes().len() == 3);
    rig.idle();
    let takes = rig.booth.takes();
    assert_eq!(takes[0].samples, source[..first]);
    same_but_for_the_fade(&takes[1].samples, &source[..RATE], 0);
    same_but_for_the_fade(&takes[2].samples, &source[RATE..], 0);
}

#[test]
fn a_slow_file_that_always_goes_silent_at_the_same_place_begins_again_only_once() {
    let first = RATE * 5 / 2;
    let source: Vec<i16> = (0..first).map(|at| (at / 24) as i16).collect();
    let whole = source.clone();
    let asked = AtomicUsize::new(0);
    let shop = Shop::new(move |_, mut stream| {
        if asked.fetch_add(1, Ordering::SeqCst) == 1 {
            ok(&mut stream, RATE as u32);
            slowly(&mut stream, &whole);
        } else {
            file(&mut stream, &whole);
        }
        silence(&mut stream);
    });
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.wait("the second part", |rig| rig.booth.takes().len() == 2);
    rig.idle();
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 2);
    assert_eq!(takes[0].samples, source);
    same_but_for_the_fade(&takes[1].samples, &source, 0);
    assert_eq!(shop.paths().len(), 3);
}

#[test]
fn a_live_source_that_goes_silent_twice_at_the_same_byte_goes_on() {
    let first = RATE * 5 / 2;
    let asked = AtomicUsize::new(0);
    let shop = Shop::new(
        move |_, mut stream| match asked.fetch_add(1, Ordering::SeqCst) {
            0 => {
                file(&mut stream, &vec![1_000; first]);
                silence(&mut stream);
            }
            1 => {
                ok(&mut stream, RATE as u32);
                slowly(&mut stream, &vec![2_000; first]);
            }
            2 => {
                file(&mut stream, &vec![2_000; first]);
                silence(&mut stream);
            }
            _ => live(&mut stream, 3_000, 10),
        },
    );
    let rig = Rig::paced(&shop, patient());
    rig.play(&shop.url("a.wav"));
    rig.wait("the first part", |rig| rig.booth.count() >= first);
    rig.wait("the second part", |rig| rig.booth.takes().len() == 2);
    rig.wait("its end", |rig| rig.booth.count() >= 2 * first);
    heard_again(&rig, 3_000);
    assert_eq!(rig.booth.takes().len(), 3);
    assert_eq!(shop.paths().len(), 4);
}

fn at(position: u64) -> step::Place {
    step::Place { position, print: 0 }
}

#[test]
fn only_the_same_sound_up_to_the_same_place_twice_in_a_row_ends_the_item() {
    let format = Format {
        rate: 48_000,
        channels: 1,
    };
    let minute = 60 * 96_000;
    let mut returns = step::Returns::default();
    let mut stalled =
        |turn: u64, place| returns.loss(Refusal::Stalled, format, minute * turn, place);
    assert!(stalled(1, at(500)).is_some());
    assert!(stalled(1, at(500)).is_some_and(|loss| loss.again));
    assert!(stalled(2, at(502)).is_some());
    assert!(stalled(3, at(500)).is_some());
    let other = step::Place {
        print: 1,
        ..at(500)
    };
    assert!(stalled(4, other).is_some());
    assert!(stalled(5, other).is_none());
}

#[test]
fn a_place_depends_on_the_sound_and_not_on_its_blocks() {
    let sound = bytes(&ramp(480));
    let place = |blocks: &[&[u8]]| {
        let mut place = step::Place::default();
        blocks.iter().for_each(|block| place.add(block));
        place
    };
    let whole = place(&[&sound]);
    assert_eq!(whole.position, sound.len() as u64);
    assert_eq!(place(&[&sound[..2], &[], &sound[2..]]), whole);
    let mut other = sound.clone();
    other[100] ^= 1;
    assert_ne!(place(&[&other]), whole);
    assert_ne!(place(&[&sound[2..], &sound[..2]]), whole);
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
    let mut stalled = |heard| returns.loss(Refusal::Stalled, format, heard, at(heard));
    for turn in 1..=20 {
        assert!(stalled(minute * turn).is_some());
    }
    let last = minute * 20;
    assert!(stalled(last + 2).is_some());
    assert!(stalled(last + 4).is_some());
    assert!(stalled(last + 6).is_none());
    assert!(stalled(last + 6 + minute).is_some());
}

#[test]
fn a_failure_without_new_sound_keeps_the_first_limit() {
    let format = Format {
        rate: 48_000,
        channels: 1,
    };
    let mut returns = step::Returns::default();
    assert!(returns.loss(Refusal::Io, format, 96, at(96)).is_none());
    let first = returns.loss(Refusal::Stalled, format, 96, at(96)).unwrap();
    assert!(!first.again);
    let more = step::Loss {
        again: true,
        ..first
    };
    for refusal in [Refusal::Stalled, Refusal::Io, Refusal::BadResponse] {
        for _ in 0..5 {
            assert_eq!(returns.loss(refusal, format, 96, at(96)), Some(more));
        }
    }
    assert!(
        returns
            .loss(Refusal::Cancelled, format, 96, at(96))
            .is_none()
    );
    assert!(returns.loss(Refusal::Io, format, 192, at(192)).is_none());
}

#[test]
fn an_answer_that_is_no_stream_ends_the_item_and_the_next_one_plays() {
    type Answer = fn(&mut TcpStream);
    let answers: [Answer; 4] = [
        |stream| drop(stream.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n")),
        |stream| drop(stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /x\r\n\r\n")),
        |stream| drop(stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nno sound in here")),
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
fn a_file_that_became_shorter_ends_after_the_limit_without_a_repeat() {
    let source = ramp(PART);
    let shorter = source[..PART / 2].to_vec();
    let shop = once_silent(PART, source.clone(), move |_, stream| {
        file(stream, &shorter)
    });
    let rig = Rig::paced(
        &shop,
        Pace {
            rejoin: Duration::from_millis(1_000),
            ..patient()
        },
    );
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.samples(), source);
    let asked = shop.paths().len();
    assert!((3..=11).contains(&asked), "{asked}");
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

const LONG: usize = 1_600 * 1024;
const SHORT_REST: Duration = Duration::from_millis(400);

fn resting() -> Pace {
    Pace {
        rested: SHORT_REST,
        ..patient()
    }
}

fn cut_after(stream: &mut TcpStream, sound: &[u8]) {
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n");
    let _ = stream.write_all(&header(96_000, 2, None));
    let _ = stream.write_all(sound);
}

fn whole_file(stream: &mut TcpStream, sound: &[u8]) {
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
    let _ = stream.write_all(&header(96_000, 2, None));
    let _ = stream.write_all(sound);
}

fn cut_once_at(place: usize, whole: &[i16]) -> Shop {
    let whole = bytes(whole);
    let asked = AtomicUsize::new(0);
    Shop::new(
        move |_, mut stream| match asked.fetch_add(1, Ordering::SeqCst) {
            0 => cut_after(&mut stream, &whole[..place]),
            _ => whole_file(&mut stream, &whole),
        },
    )
}

struct Listened {
    sound: Vec<u8>,
    gaps: usize,
    last: Event,
}

fn listen_with_a_rest(shop: &Shop, rest: Duration, repeatable: bool) -> Listened {
    let rig = Rig::paced(shop, resting());
    let url = shop.url("a.wav");
    let mut entry = rig.player.admit_media(&url, Order::now()).unwrap();
    entry.repeatable = repeatable;
    let feed = Feed::start(&entry, &rig.player.desk, &rig.player.shared).unwrap();
    let mut heard = Listened {
        sound: Vec::new(),
        gaps: 0,
        last: Event::Gap,
    };
    let mut rest = Some(rest);
    loop {
        match feed.next(Duration::from_secs(5)).unwrap() {
            Event::Block(block) => {
                heard.sound.extend(block);
                if let Some(rest) = rest.take() {
                    thread::sleep(rest);
                }
            }
            Event::Gap => heard.gaps += 1,
            last @ (Event::End | Event::Failed(_)) => {
                heard.last = last;
                return heard;
            }
            _ => {}
        }
    }
}

#[test]
fn a_file_whose_connection_was_cut_during_a_rest_goes_on_at_the_next_sample() {
    let whole = ramp(LONG);
    let shop = cut_once_at(LONG, &whole);
    let heard = listen_with_a_rest(&shop, SHORT_REST * 2, true);
    assert!(
        heard.sound == bytes(&whole),
        "samples were lost or repeated"
    );
    assert_eq!(heard.gaps, 1);
    assert!(matches!(heard.last, Event::End));
    assert_eq!(shop.paths(), ["a.wav"; 2]);
}

#[test]
fn a_cut_after_a_short_rest_or_of_music_assistant_ends_the_item() {
    for (rest, repeatable) in [(SHORT_REST / 4, true), (SHORT_REST * 2, false)] {
        let whole = ramp(LONG);
        let shop = cut_once_at(LONG, &whole);
        let heard = listen_with_a_rest(&shop, rest, repeatable);
        assert!(heard.sound == bytes(&whole)[..LONG]);
        assert!(matches!(heard.last, Event::Failed(_)));
        assert_eq!(shop.paths(), ["a.wav"], "{rest:?}");
    }
}

#[test]
fn a_file_that_really_ends_early_is_asked_for_once_after_a_rest() {
    let sound = bytes(&ramp(LONG / 2));
    let sent = sound.clone();
    let shop = Shop::new(move |_, mut stream| cut_after(&mut stream, &sent));
    let heard = listen_with_a_rest(&shop, SHORT_REST * 2, true);
    assert!(heard.sound == sound);
    assert!(matches!(heard.last, Event::Failed(_)));
    assert_eq!(shop.paths(), ["a.wav"; 2]);
}

#[test]
fn a_server_that_cuts_again_without_a_rest_ends_the_item() {
    let whole = bytes(&ramp(LONG));
    let sent = whole.clone();
    let asked = AtomicUsize::new(0);
    let shop = Shop::new(move |_, mut stream| {
        let more = asked.fetch_add(1, Ordering::SeqCst) * 9_600;
        cut_after(&mut stream, &sent[..LONG + more]);
    });
    let heard = listen_with_a_rest(&shop, SHORT_REST * 2, true);
    assert!(heard.sound == whole[..LONG + 9_600]);
    assert!(matches!(heard.last, Event::Failed(_)));
    assert_eq!(shop.paths(), ["a.wav"; 2]);
}

fn goes_on_after(quiet: impl Fn(&Rig), again: impl Fn(&Rig)) {
    let whole = ramp(LONG / 2 + RATE * 2);
    let shop = cut_once_at(LONG, &whole);
    let rig = Rig::paced(&shop, resting());
    rig.play(&shop.url("a.wav"));
    rig.sounds(FADE_IN);
    quiet(&rig);
    rig.silent(SHORT_REST * 3 / 2);
    again(&rig);
    rig.wait("the cut", |rig| rig.booth.count() >= LONG / 2);
    rig.idle();
    let heard = rig.booth.samples();
    assert_eq!(heard.len(), whole.len());
    assert!(heard.iter().zip(&whole).all(|(heard, sent)| heard <= sent));
    assert_eq!(
        heard[LONG / 2 + 4 * FADE_IN..],
        whole[LONG / 2 + 4 * FADE_IN..]
    );
    assert_eq!(shop.paths(), ["a.wav"; 2]);
}

#[test]
fn a_person_can_play_on_after_a_pause_that_cut_the_connection() {
    goes_on_after(
        |rig| {
            rig.player.transport(Transport::Pause);
            rig.wait("the pause", |rig| rig.player.quiet());
        },
        |rig| rig.player.transport(Transport::Play),
    );
}

#[test]
fn music_goes_on_after_a_voice_run_that_cut_the_connection() {
    goes_on_after(Rig::listen, Rig::release);
}

#[test]
fn only_a_cut_within_a_minute_of_sound_after_a_rest_is_asked_again() {
    let format = Format {
        rate: 48_000,
        channels: 1,
    };
    let minute = 60 * 96_000;
    let after = |more: u64, refusal| {
        let mut returns = step::Returns::default();
        returns.rested(1_000);
        returns.loss(refusal, format, 1_000 + more, at(1_000 + more))
    };
    for refusal in [Refusal::Io, Refusal::BadResponse] {
        assert!(after(0, refusal).is_some_and(|loss| !loss.again));
        assert!(after(minute, refusal).is_some());
        assert!(after(minute + 2, refusal).is_none());
    }
    assert!(after(0, Refusal::Cancelled).is_none());
    assert!(after(minute + 2, Refusal::Stalled).is_some());
}

#[test]
fn a_rest_excuses_one_cut_and_only_with_new_sound() {
    let format = Format {
        rate: 48_000,
        channels: 1,
    };
    let mut returns = step::Returns::default();
    let mut cut = |rested: bool, heard: u64| {
        if rested {
            returns.rested(heard);
        }
        returns.loss(Refusal::Io, format, heard, at(heard))
    };
    assert!(cut(true, 1_000).is_some());
    assert!(cut(false, 1_000).is_none());
    assert!(cut(false, 2_000).is_none());
    assert!(cut(true, 3_000).is_some());
    assert!(cut(true, 4_000).is_some());
    assert!(cut(true, 5_000).is_none());
}

#[test]
fn a_cut_that_follows_a_silence_is_still_part_of_the_same_return() {
    let format = Format {
        rate: 48_000,
        channels: 1,
    };
    let mut returns = step::Returns::default();
    returns.rested(1_000);
    assert!(
        returns
            .loss(Refusal::Io, format, 1_000, at(1_000))
            .is_some()
    );
    let silent = returns.loss(Refusal::Stalled, format, 2_000, at(2_000));
    assert!(silent.is_some());
    let cut = returns.loss(Refusal::Io, format, 2_000, at(2_000));
    assert!(cut.is_some_and(|loss| loss.again));
}

#[test]
fn a_silence_that_follows_a_cut_is_still_part_of_the_same_return() {
    let format = Format {
        rate: 48_000,
        channels: 1,
    };
    let mut returns = step::Returns::default();
    returns.rested(1_000);
    let cut = returns.loss(Refusal::Io, format, 1_000, at(1_000)).unwrap();
    let silent = returns.loss(Refusal::Stalled, format, 1_000, at(1_000));
    assert!(silent.is_some_and(|loss| loss.again && loss.since == cut.since));
}

#[test]
fn a_rest_is_half_a_minute() {
    assert_eq!(Pace::default().rested, Duration::from_secs(30));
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
    let feed = Feed::start(&entry, &rig.player.desk, &rig.player.shared).unwrap();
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
fn a_pause_during_the_wait_counts_from_the_press() {
    let shop = once_silent(PART, ramp(PART), |_, stream| {
        thread::sleep(Duration::from_millis(500));
        file(stream, &ramp(RATE));
    });
    let rig = Rig::paced(
        &shop,
        Pace {
            pause: Duration::from_millis(800),
            ..patient()
        },
    );
    rig.play(&shop.url("a.wav"));
    wait_until_away(&rig, &shop);
    rig.player.transport(Transport::Pause);
    let pressed = Instant::now();
    rig.idle();
    let lasted = pressed.elapsed();
    assert!(lasted >= Duration::from_millis(790), "{lasted:?}");
    assert!(lasted < Duration::from_millis(1_100), "{lasted:?}");
    assert_eq!(rig.booth.samples(), ramp(PART));
}

#[test]
fn a_wait_longer_than_a_hold_does_not_end_the_item() {
    let source = ramp(RATE / 2);
    let whole = source.clone();
    let shop = once_silent(PART, source.clone(), move |_, stream| {
        thread::sleep(Duration::from_millis(350));
        file(stream, &whole);
    });
    let rig = Rig::paced(
        &shop,
        Pace {
            hold: Duration::from_millis(200),
            ..patient()
        },
    );
    rig.play(&shop.url("a.wav"));
    wait_until_away(&rig, &shop);
    rig.engaged.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(100));
    rig.release();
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

fn awake() -> Pace {
    Pace {
        revive: Duration::from_secs(8),
        ..short_pace()
    }
}

fn once_heard(
    first: usize,
    then: impl Fn(usize, &str, &mut TcpStream) + Send + Sync + 'static,
) -> Shop {
    let asked = AtomicUsize::new(0);
    Shop::new(
        move |path, mut stream| match asked.fetch_add(1, Ordering::SeqCst) {
            0 => file(&mut stream, &vec![1_000; first]),
            count => then(count, path, &mut stream),
        },
    )
}

fn live(stream: &mut TcpStream, sample: i16, seconds: usize) {
    ok(stream, RATE as u32);
    let _ = stream.write_all(&bytes(&vec![sample; RATE]));
    slowly(stream, &vec![sample; RATE * seconds]);
}

fn heard_again(rig: &Rig, sample: i16) {
    rig.wait("the live source", |rig| {
        rig.booth
            .takes()
            .iter()
            .any(|take| take.samples.last() == Some(&sample))
    });
}

#[test]
fn a_live_source_that_closed_the_connection_goes_on() {
    let shop = once_heard(PART, |_, _, stream| live(stream, 2_000, 10));
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    heard_again(&rig, 2_000);
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 2);
    assert!(takes[0].drained && !takes[0].discarded);
    assert_eq!(takes[0].samples, vec![1_000; PART]);
    assert_eq!(rig.activity(), Activity::Playing);
    assert_eq!(shop.paths(), ["a.wav"; 3]);
}

#[test]
fn a_live_source_that_first_sends_much_at_once_goes_on() {
    let much = bytes(&vec![2_000; RATE * 80]);
    let shop = once_heard(PART, move |_, _, stream| {
        ok(stream, RATE as u32);
        let _ = stream.write_all(&much);
        slowly(stream, &vec![2_000; RATE * 10]);
    });
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    heard_again(&rig, 2_000);
    assert_eq!(rig.booth.takes().len(), 2);
}

#[test]
fn a_live_source_goes_on_from_the_beginning_of_a_new_connection() {
    let shop = once_heard(PART, |count, _, stream| {
        live(stream, 1_000 + 1_000 * count as i16, 10);
    });
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    heard_again(&rig, 3_000);
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 2);
    assert!(takes[1].samples[FADE_IN..].iter().all(|&s| s == 3_000));
    assert_eq!(shop.paths().len(), 3);
}

type Second = fn(&mut TcpStream);

fn relay(silent: bool, second: Second) -> Shop {
    relay_then(silent, second, |_, stream| {
        ok(stream, RATE as u32);
        slowly(stream, &vec![3_000; RATE * 10]);
    })
}

fn relay_then(silent: bool, second: Second, then: fn(&str, &mut TcpStream)) -> Shop {
    let first = if silent { RATE * 5 / 2 } else { PART };
    let asked = AtomicUsize::new(0);
    let replaced = AtomicBool::new(false);
    Shop::new(
        move |path, mut stream| match asked.fetch_add(1, Ordering::SeqCst) {
            0 => {
                if silent {
                    ok(&mut stream, RATE as u32);
                    slowly(&mut stream, &vec![1_000; first]);
                    silence(&mut stream);
                } else {
                    file(&mut stream, &vec![1_000; first]);
                }
            }
            1 => {
                ok(&mut stream, RATE as u32);
                let part = bytes(&[2_000; RATE / 20]);
                while !replaced.load(Ordering::SeqCst) && stream.write_all(&part).is_ok() {
                    thread::sleep(Duration::from_millis(50));
                }
            }
            2 => {
                replaced.store(true, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(100));
                second(&mut stream);
            }
            _ => then(path, &mut stream),
        },
    )
}

fn lasting() -> Pace {
    Pace {
        rejoin: Duration::from_secs(20),
        revive: Duration::from_secs(20),
        ..short_pace()
    }
}

#[test]
fn a_live_source_whose_new_connection_fails_is_asked_again() {
    let seconds: [(&str, Second); 4] = [
        ("closed without an answer", |_| {}),
        ("a header without sound", |stream| ok(stream, RATE as u32)),
        ("silent after the header", |stream| {
            ok(stream, RATE as u32);
            silence(stream);
        }),
        ("no WAV stream", |stream| {
            drop(stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nno sound at all, only some words here"));
        }),
    ];
    thread::scope(|scope| {
        for (name, second) in seconds {
            for silent in [false, true] {
                scope.spawn(move || asked_again(name, second, silent));
            }
        }
    });
}

fn asked_again(name: &str, second: Second, silent: bool) {
    let shop = relay(silent, second);
    let rig = Rig::paced(&shop, lasting());
    rig.play(&shop.url("a.wav"));
    wait_for_the_end_of_the_first_part(&rig);
    rig.wait("the new connection", |_| shop.paths().len() == 3);
    rig.wait("the next request", |_| shop.paths().len() == 4);
    heard_again(&rig, 3_000);
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 2, "{name}, silent: {silent}");
    let later = &takes[1].samples[FADE_IN..];
    assert!(later.iter().all(|&s| s == 3_000), "{name}");
    assert_eq!(shop.paths().len(), 4, "{name}, silent: {silent}");
}

#[test]
fn a_live_source_goes_on_without_a_new_connection_when_it_is_refused() {
    for silent in [false, true] {
        let asked = AtomicUsize::new(0);
        let shop = Shop::new(
            move |_, mut stream| match asked.fetch_add(1, Ordering::SeqCst) {
                0 if silent => {
                    file(&mut stream, &vec![1_000; RATE * 5 / 2]);
                    silence(&mut stream);
                }
                0 => file(&mut stream, &vec![1_000; PART]),
                1 => {
                    ok(&mut stream, RATE as u32);
                    slowly(&mut stream, &vec![2_000; RATE * 10]);
                }
                _ => drop(stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")),
            },
        );
        let rig = Rig::paced(&shop, lasting());
        rig.play(&shop.url("a.wav"));
        wait_for_the_end_of_the_first_part(&rig);
        heard_again(&rig, 2_000);
        assert_eq!(rig.booth.takes().len(), 2, "silent: {silent}");
        assert_eq!(shop.paths().len(), 3, "silent: {silent}");
    }
}

fn wait_for_the_end_of_the_first_part(rig: &Rig) {
    rig.wait("the end of the first part", |rig| {
        rig.booth.takes().first().is_some_and(|take| take.drained)
    });
}

#[test]
fn a_new_connection_that_fails_late_leaves_time_for_another_request() {
    thread::scope(|scope| {
        for silent in [false, true] {
            scope.spawn(move || {
                let shop = relay(silent, silence);
                let pace = Pace {
                    rejoin: Duration::from_secs(4),
                    revive: Duration::from_secs(4),
                    spare: Duration::from_secs(8),
                    ..short_pace()
                };
                let rig = answering_within(&shop, pace, 3);
                rig.play(&shop.url("a.wav"));
                wait_for_the_end_of_the_first_part(&rig);
                rig.wait("the new connection", |_| shop.paths().len() == 3);
                rig.wait("the next request", |_| shop.paths().len() == 4);
                heard_again(&rig, 3_000);
                assert_eq!(rig.booth.takes().len(), 2, "silent: {silent}");
                assert_eq!(shop.paths().len(), 4, "silent: {silent}");
            });
        }
    });
}

#[test]
fn a_new_connection_without_an_answer_is_given_up_after_ten_seconds() {
    let second: Second = |stream| {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
        let _ = stream.read(&mut [0; 1]);
    };
    let shop = relay(false, second);
    let rig = answering_within(&shop, lasting(), Limits::media().response.as_secs());
    rig.play(&shop.url("a.wav"));
    rig.wait("the live source", |_| shop.paths().len() == 2);
    rig.wait("the new connection", |_| shop.paths().len() == 3);
    thread::sleep(Duration::from_secs(8));
    assert_eq!(shop.paths().len(), 3);
    rig.wait("the next request", |_| shop.paths().len() == 4);
    heard_again(&rig, 3_000);
}

#[test]
fn a_source_found_at_the_end_of_the_search_still_gets_a_new_connection() {
    thread::scope(|scope| {
        for silent in [false, true] {
            scope.spawn(move || {
                let second: Second = |stream| {
                    thread::sleep(Duration::from_millis(1_500));
                    ok(stream, RATE as u32);
                    slowly(stream, &vec![3_000; RATE * 10]);
                };
                let shop = relay(silent, second);
                let pace = Pace {
                    rejoin: Duration::from_secs(3),
                    revive: Duration::from_secs(3),
                    ..short_pace()
                };
                let rig = slow_to_answer(&shop, pace);
                rig.play(&shop.url("a.wav"));
                wait_for_the_end_of_the_first_part(&rig);
                let lost = Instant::now();
                heard_again(&rig, 3_000);
                let spent = lost.elapsed();
                assert!(spent > Duration::from_secs(3), "{silent}: {spent:?}");
                assert_eq!(rig.booth.takes().len(), 2, "silent: {silent}");
                assert_eq!(shop.paths().len(), 3, "silent: {silent}");
            });
        }
    });
}

#[test]
fn a_new_connection_that_fails_makes_the_search_longer_only_once() {
    let seconds: [(&str, Second); 2] = [
        ("no answer", silence),
        ("silent after the header", |stream| {
            ok(stream, RATE as u32);
            silence(stream);
        }),
    ];
    thread::scope(|scope| {
        for (name, second) in seconds {
            for silent in [false, true] {
                scope.spawn(move || {
                    let shop = relay_then(silent, second, |_, stream| {
                        ok(stream, RATE as u32);
                        silence(stream);
                    });
                    let pace = Pace {
                        rejoin: Duration::from_secs(4),
                        revive: Duration::from_secs(4),
                        ..short_pace()
                    };
                    let rig = answering_within(&shop, pace, 2);
                    rig.play(&shop.url("a.wav"));
                    wait_for_the_end_of_the_first_part(&rig);
                    let lost = Instant::now();
                    rig.wait("the next request", |_| shop.paths().len() > 3);
                    rig.idle();
                    let spent = lost.elapsed().as_secs_f64();
                    assert!((5.0..9.0).contains(&spent), "{name}, {silent}: {spent}");
                    assert_eq!(rig.booth.takes().len(), 1, "{name}, {silent}");
                });
            }
        }
    });
}

#[test]
fn what_comes_in_the_longer_search_does_not_wait_for_its_end() {
    type Action = fn(&Rig, &Shop);
    let actions: [(&str, Action, Option<usize>); 6] = [
        ("stop", |rig, _| rig.player.stop(), Some(0)),
        (
            "next item",
            |rig, shop| rig.enqueue(&shop.url("b.wav")),
            Some(480),
        ),
        (
            "other item",
            |rig, shop| rig.play(&shop.url("b.wav")),
            Some(480),
        ),
        (
            "item by voice",
            |rig, shop| {
                rig.engaged.store(true, Ordering::SeqCst);
                rig.enqueue(&shop.url("b.wav"));
                rig.silent(Duration::from_millis(200));
                rig.release();
            },
            Some(480),
        ),
        (
            "announcement",
            |rig, shop| {
                let before = rig.booth.count();
                let url = shop.url("b.wav");
                rig.player.announce(&url, Order::now()).unwrap();
                rig.wait("the announcement", |rig| {
                    rig.booth.count() >= before + 480 && rig.activity() == Activity::Playing
                });
                rig.player.stop();
            },
            None,
        ),
        (
            "pause",
            |rig, _| {
                rig.player.transport(Transport::Pause);
                rig.silent(Duration::from_millis(200));
                assert_eq!(rig.activity(), Activity::Paused);
                rig.player.transport(Transport::Play);
                rig.wait("the search", |rig| rig.activity() == Activity::Playing);
                rig.player.stop();
            },
            Some(0),
        ),
    ];
    thread::scope(|scope| {
        for (silent, (name, action, more)) in [false, true]
            .into_iter()
            .flat_map(|silent| actions.map(|action| (silent, action)))
        {
            if silent && ["next item", "item by voice"].contains(&name) {
                continue;
            }
            scope.spawn(move || {
                let shop = relay_then(silent, silence, |path, stream| {
                    if path.ends_with("b.wav") {
                        file(stream, &[3_000; 480]);
                    } else {
                        silence(stream);
                    }
                });
                let pace = Pace {
                    rejoin: Duration::from_secs(4),
                    revive: Duration::from_secs(4),
                    spare: Duration::from_secs(20),
                    ..short_pace()
                };
                let rig = answering_within(&shop, pace, 2);
                rig.play(&shop.url("a.wav"));
                wait_for_the_end_of_the_first_part(&rig);
                let lost = Instant::now();
                rig.wait("the next request", |_| shop.paths().len() == 4);
                rig.silent(Duration::from_millis(4_300).saturating_sub(lost.elapsed()));
                assert_eq!(rig.activity(), Activity::Playing, "{name}, {silent}");
                let before = rig.booth.count();
                let asked = Instant::now();
                action(&rig, &shop);
                rig.idle();
                let spent = asked.elapsed();
                assert!(
                    spent < Duration::from_secs(1),
                    "{name}, {silent}: {spent:?}"
                );
                let heard = rig.booth.count() - before;
                assert!(
                    more.is_none_or(|more| heard == more),
                    "{name}, {silent}: {heard}"
                );
            });
        }
    });
}

#[test]
fn a_source_that_is_slow_to_start_is_not_asked_for_a_new_connection() {
    thread::scope(|scope| {
        for silent in [false, true] {
            scope.spawn(move || {
                let first = if silent { RATE * 5 / 2 } else { PART };
                let asked = AtomicUsize::new(0);
                let shop = Shop::new(move |_, mut stream| {
                    if asked.fetch_add(1, Ordering::SeqCst) == 0 {
                        file(&mut stream, &vec![1_000; first]);
                        if silent {
                            silence(&mut stream);
                        }
                    } else {
                        thread::sleep(Duration::from_millis(10_200));
                        ok(&mut stream, RATE as u32);
                        slowly(&mut stream, &vec![2_000; RATE * 10]);
                    }
                });
                let limits = Limits {
                    response: Duration::from_secs(15),
                    ..quick()
                };
                let rig = limited(&shop, lasting(), limits);
                rig.play(&shop.url("a.wav"));
                wait_for_the_end_of_the_first_part(&rig);
                let lost = Instant::now();
                while lost.elapsed() < Duration::from_secs(11) {
                    thread::sleep(Duration::from_millis(50));
                }
                heard_again(&rig, 2_000);
                assert_eq!(rig.booth.takes().len(), 2, "silent: {silent}");
                assert_eq!(shop.paths().len(), 2, "silent: {silent}");
            });
        }
    });
}

fn away(feed: &Feed) -> usize {
    let mut heard = 0;
    loop {
        match feed.next(Duration::from_secs(5)).unwrap() {
            Event::Gap => return heard / 2,
            Event::Block(block) => heard += block.len(),
            Event::Format(_) => {}
            Event::Heard(_) | Event::Over | Event::End | Event::Failed(_) => panic!("ended"),
        }
    }
}

#[test]
fn a_long_file_that_becomes_slow_on_the_way_goes_on_from_there() {
    const LOW: usize = 8_000;
    let first = bytes(&vec![1_000; LOW * 105]);
    let fast = bytes(&vec![2_000; LOW * 100]);
    let slow = bytes(&[3_000; LOW / 20]);
    let asked = AtomicUsize::new(0);
    let shop = Shop::new(move |_, mut stream| {
        ok(&mut stream, LOW as u32);
        if asked.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = stream.write_all(&first);
            silence(&mut stream);
            return;
        }
        let _ = stream.write_all(&fast);
        while stream.write_all(&slow).is_ok() {
            thread::sleep(Duration::from_millis(50));
        }
    });
    let rig = Rig::paced(&shop, lasting());
    let entry = rig.player.admit_media(&shop.url("a.wav"), Order::now());
    let feed = Feed::start(&entry.unwrap(), &rig.player.desk, &rig.player.shared).unwrap();
    assert_eq!(away(&feed), LOW * 105);
    let Some(Event::Block(block)) = feed.next(Duration::from_secs(10)) else {
        panic!("no sound");
    };
    assert!(block == bytes(&vec![3_000; block.len() / 2]));
    assert_eq!(shop.paths().len(), 2);
}

#[test]
fn only_a_refusal_before_the_source_answers_leaves_the_first_connection_alone() {
    let alone = [
        Refusal::NotApproved,
        Refusal::Connect,
        Refusal::Redirect,
        Refusal::Status(400),
        Refusal::Status(503),
        #[cfg(feature = "announce-https")]
        Refusal::Tls(crate::https_source::Fault::NoTime),
        #[cfg(feature = "announce-https")]
        Refusal::Tls(crate::https_source::Fault::Handshake),
        #[cfg(feature = "announce-https")]
        Refusal::Tls(crate::https_source::Fault::HandshakeTimeout),
    ];
    for refusal in alone {
        assert!(step::left_the_first_alone(refusal), "{refusal:?}");
    }
    let reached = [
        Refusal::ResponseTimeout,
        Refusal::Stalled,
        Refusal::BadResponse,
        Refusal::Io,
        Refusal::Cancelled,
    ];
    for refusal in reached {
        assert!(!step::left_the_first_alone(refusal), "{refusal:?}");
    }
}

#[test]
fn a_stop_ends_the_wait_for_the_new_connection() {
    let shop = once_heard(PART, |count, _, stream| {
        if count == 1 {
            live(stream, 2_000, 10);
        } else {
            silence(stream);
        }
    });
    let rig = slow_to_answer(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.wait("the new connection", |_| shop.paths().len() == 3);
    rig.player.stop();
    let asked = Instant::now();
    rig.idle();
    assert!(asked.elapsed() < Duration::from_secs(1));
    assert_eq!(rig.booth.count(), PART);
}

#[test]
fn a_live_source_is_asked_until_it_is_back() {
    type Answer = fn(&mut TcpStream);
    let answers: [(&str, Answer); 5] = [
        ("closed without an answer", |_| {}),
        ("an empty body", |stream| {
            drop(stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n"))
        }),
        ("a header without sound", |stream| ok(stream, RATE as u32)),
        ("silent before the sound", |stream| {
            ok(stream, RATE as u32);
            silence(stream);
        }),
        ("ends after 10 s of sound", |stream| {
            file(stream, &vec![2_000; RATE * 10])
        }),
    ];
    for (name, answer) in answers {
        let shop = once_heard(PART, move |count, _, stream| {
            if count < 3 {
                answer(stream);
            } else {
                live(stream, 2_000, 10);
            }
        });
        let rig = Rig::paced(&shop, awake());
        rig.play(&shop.url("a.wav"));
        heard_again(&rig, 2_000);
        assert_eq!(shop.paths().len(), 5, "{name}");
    }
}

#[test]
fn a_file_that_ended_is_not_played_again() {
    for slow in [false, true] {
        let shop = once_heard(PART, move |_, _, stream| {
            if slow {
                live(stream, 1_000, 10);
            } else {
                file(stream, &vec![1_000; PART]);
            }
        });
        let rig = Rig::paced(&shop, awake());
        rig.play(&shop.url("a.wav"));
        rig.wait("the end", |rig| rig.booth.count() == PART);
        let asked = Instant::now();
        rig.idle();
        assert!(asked.elapsed() < Duration::from_secs(1), "slow: {slow}");
        assert_eq!(rig.booth.count(), PART, "slow: {slow}");
        assert_eq!(shop.paths().len(), 2, "slow: {slow}");
    }
}

#[test]
fn a_file_with_another_beginning_is_not_played_again() {
    for (seconds, slower) in [(40, 0), (60, 0), (120, 0), (100, 5)] {
        let other = bytes(&vec![2_000; RATE * seconds]);
        let shop = once_heard(PART, move |_, _, stream| {
            ok(stream, RATE as u32);
            let _ = stream.write_all(&other);
            slowly(stream, &vec![2_000; RATE * slower]);
        });
        let rig = Rig::paced(&shop, awake());
        rig.play(&shop.url("a.wav"));
        rig.idle();
        assert_eq!(rig.booth.samples(), vec![1_000; PART], "{seconds} s");
        assert_eq!(shop.paths().len(), 2, "{seconds} s");
    }
}

#[test]
fn a_source_that_ended_is_asked_again_only_when_all_of_it_was_heard() {
    let shop = once_heard(RATE, |_, _, stream| file(stream, &vec![1_000; RATE]));
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    assert_eq!(rig.booth.count(), RATE);
    rig.idle();
    assert_eq!(rig.booth.count(), RATE);
}

#[test]
fn an_item_that_comes_after_the_last_read_and_before_the_last_sound_is_the_next_one() {
    let shop = once_heard(RATE, |_, _, stream| file(stream, &[3_000; 480]));
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.sounds(1);
    rig.wait("the last read", |_| shop.open() == 0);
    thread::sleep(Duration::from_millis(300));
    assert!(rig.booth.count() < RATE);
    rig.enqueue(&shop.url("b.wav"));
    rig.idle();
    assert_eq!(rig.booth.count(), RATE + 480);
    assert_eq!(shop.paths(), ["a.wav", "b.wav"]);
}

#[test]
fn a_stop_or_a_new_item_during_the_last_sound_takes_effect_at_once() {
    for stops in [true, false] {
        let shop = once_heard(RATE, |_, _, stream| file(stream, &[3_000; 480]));
        let rig = Rig::paced(&shop, awake());
        rig.play(&shop.url("a.wav"));
        rig.sounds(1);
        rig.wait("the last read", |_| shop.open() == 0);
        thread::sleep(Duration::from_millis(300));
        let asked = Instant::now();
        if stops {
            rig.player.stop();
        } else {
            rig.play(&shop.url("b.wav"));
        }
        rig.idle();
        assert!(asked.elapsed() < Duration::from_millis(300));
        let after = if stops { vec![] } else { vec![3_000; 480] };
        assert_eq!(
            rig.booth.samples()[rig.booth.takes()[0].samples.len()..],
            after
        );
        assert_eq!(shop.paths().len(), if stops { 1 } else { 2 });
    }
}

#[test]
fn a_source_that_played_only_shortly_is_not_asked_again() {
    let shop = once_heard(PART - 1, |_, _, stream| live(stream, 2_000, 10));
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.count(), PART - 1);
    assert_eq!(shop.paths(), ["a.wav"]);
}

#[test]
fn a_source_with_a_next_item_is_not_asked_again() {
    let shop = once_heard(PART, |_, _, stream| file(stream, &[3_000; 480]));
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.enqueue(&shop.url("b.wav"));
    rig.idle();
    assert_eq!(rig.booth.count(), PART + 480);
    assert_eq!(shop.paths(), ["a.wav", "b.wav"]);
}

#[test]
fn an_item_that_comes_during_the_wait_plays_at_once() {
    let shop = once_heard(PART, |_, path, stream| {
        if path.ends_with("b.wav") {
            file(stream, &[3_000; 480]);
        }
    });
    let pace = Pace {
        retry: Duration::from_secs(3),
        ..awake()
    };
    let rig = Rig::paced(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
    let asked = Instant::now();
    rig.enqueue(&shop.url("b.wav"));
    rig.idle();
    assert!(asked.elapsed() < Duration::from_secs(1));
    assert_eq!(rig.booth.count(), PART + 480);
    assert_eq!(shop.paths(), ["a.wav", "a.wav", "b.wav"]);
}

fn slow_to_answer(shop: &Shop, pace: Pace) -> Rig {
    let limits = Limits {
        response: Duration::from_secs(10),
        ..quick()
    };
    limited(shop, pace, limits)
}

fn answering_within(shop: &Shop, pace: Pace, seconds: u64) -> Rig {
    let limits = Limits {
        response: Duration::from_secs(seconds),
        ..quick()
    };
    limited(shop, pace, limits)
}

fn limited(shop: &Shop, pace: Pace, limits: Limits) -> Rig {
    with_limits(Rig::paced(shop, pace), pace, limits)
}

fn with_limits(mut rig: Rig, pace: Pace, limits: Limits) -> Rig {
    let engaged = Arc::clone(&rig.engaged);
    let desk = Desk {
        origins: Vec::new(),
        limits,
        pace,
        engaged: Box::new(move || engaged.load(Ordering::SeqCst)),
    };
    Arc::get_mut(&mut rig.player).unwrap().desk = Arc::new(desk);
    rig
}

#[test]
fn a_request_without_an_answer_does_not_hold_up_what_comes_next() {
    for repeats in [false, true] {
        let shop = once_heard(PART, |_, path, stream| {
            if path.ends_with("b.wav") {
                file(stream, &[3_000; 480]);
            } else {
                silence(stream);
            }
        });
        let pace = Pace {
            repeat: Duration::from_secs(60),
            ..awake()
        };
        let rig = slow_to_answer(&shop, pace);
        rig.play(&shop.url("a.wav"));
        rig.wait("the second request", |_| shop.paths().len() == 2);
        rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
        rig.silent(Duration::from_millis(200));
        let asked = Instant::now();
        if repeats {
            rig.player.transport(Transport::RepeatOne);
        } else {
            rig.enqueue(&shop.url("b.wav"));
        }
        rig.idle();
        assert!(asked.elapsed() < Duration::from_secs(1));
        assert_eq!(rig.booth.count(), PART + if repeats { 0 } else { 480 });
    }
}

#[test]
fn an_item_that_comes_while_the_speed_is_measured_plays_at_once() {
    let shop = once_heard(PART, |_, path, stream| {
        if path.ends_with("b.wav") {
            file(stream, &[3_000; 480]);
        } else {
            live(stream, 2_000, 10);
        }
    });
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
    rig.silent(Duration::from_millis(500));
    rig.enqueue(&shop.url("b.wav"));
    rig.idle();
    let expected = [vec![1_000; PART], vec![3_000; 480]].concat();
    assert_eq!(rig.booth.samples(), expected);
    assert_eq!(shop.paths(), ["a.wav", "a.wav", "b.wav"]);
}

#[test]
fn an_item_that_comes_during_a_pause_plays_before_a_source_that_is_back() {
    let shop = once_heard(PART, |_, path, stream| {
        if path.ends_with("b.wav") {
            file(stream, &[3_000; 480]);
        } else {
            live(stream, 2_000, 10);
        }
    });
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
    rig.player.transport(Transport::Pause);
    rig.silent(Duration::from_secs(4));
    rig.enqueue(&shop.url("b.wav"));
    rig.player.transport(Transport::Play);
    rig.idle();
    let expected = [vec![1_000; PART], vec![3_000; 480]].concat();
    assert_eq!(rig.booth.samples(), expected);
}

#[test]
fn an_item_that_comes_by_voice_during_the_search_waits_for_the_settle() {
    let shop = once_heard(PART, |_, path, stream| {
        if path.ends_with("b.wav") {
            file(stream, &[3_000; 480]);
        } else {
            silence(stream);
        }
    });
    let settle = Duration::from_millis(400);
    let rig = slow_to_answer(&shop, Pace { settle, ..awake() });
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
    rig.engaged.store(true, Ordering::SeqCst);
    rig.enqueue(&shop.url("b.wav"));
    rig.silent(Duration::from_millis(200));
    let released = Instant::now();
    rig.release();
    rig.idle();
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 2);
    assert_eq!(takes[1].samples, vec![3_000; 480]);
    assert!(takes[1].begun - released >= settle);
    assert_eq!(shop.paths(), ["a.wav", "a.wav", "b.wav"]);
}

#[test]
fn an_announcement_during_the_search_plays_and_the_live_source_follows() {
    let shop = once_heard(PART, |_, path, stream| {
        if path.ends_with("speech.wav") {
            file(stream, &[3_000; 4_800]);
        } else {
            live(stream, 2_000, 10);
        }
    });
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
    rig.player
        .announce(&shop.url("speech.wav"), Order::now())
        .unwrap();
    heard_again(&rig, 2_000);
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 4, "music, cue, speech, music");
    assert_eq!(takes[2].samples, vec![3_000; 4_800]);
    assert_eq!(shop.paths(), ["a.wav", "a.wav", "speech.wav", "a.wav"]);
    assert_eq!(rig.activity(), Activity::Playing);
}

#[test]
fn a_request_without_an_answer_does_not_make_the_search_longer() {
    let shop = once_heard(PART, |_, _, stream| silence(stream));
    let pace = Pace {
        revive: Duration::from_millis(500),
        ..awake()
    };
    let rig = slow_to_answer(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.wait("the released output", |rig| {
        rig.booth.takes().first().is_some_and(|take| take.drained)
    });
    let begun = Instant::now();
    rig.idle();
    assert!(begun.elapsed() > Duration::from_millis(300));
    assert!(begun.elapsed() < Duration::from_millis(1_500));
    assert_eq!(shop.paths().len(), 2);
}

#[test]
fn an_item_that_comes_while_the_search_is_paused_waits_for_play() {
    let shop = once_heard(PART, |_, path, stream| {
        if path.ends_with("b.wav") {
            file(stream, &[3_000; 480]);
        } else {
            silence(stream);
        }
    });
    let rig = slow_to_answer(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
    rig.player.transport(Transport::Pause);
    rig.enqueue(&shop.url("b.wav"));
    rig.silent(Duration::from_millis(300));
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::Play);
    rig.idle();
    assert_eq!(rig.booth.count(), PART + 480);
}

#[test]
fn a_pause_during_the_search_is_kept_after_its_end() {
    let shop = once_heard(PART, |_, _, stream| silence(stream));
    let pace = Pace {
        revive: Duration::from_millis(500),
        ..awake()
    };
    let rig = slow_to_answer(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.wait("the released output", |rig| {
        rig.booth.takes().first().is_some_and(|take| take.drained)
    });
    rig.player.transport(Transport::Pause);
    rig.silent(Duration::from_secs(1));
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::Play);
    rig.idle();
    assert_eq!(rig.booth.count(), PART);
}

#[test]
fn a_live_source_that_closed_during_a_pause_goes_on_after_it() {
    let shop = once_heard(RATE, |_, _, stream| live(stream, 2_000, 10));
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.sounds(1);
    rig.player.transport(Transport::Pause);
    rig.wait("the pause", |rig| rig.booth.takes()[0].drained);
    rig.silent(Duration::from_millis(300));
    assert_eq!(shop.paths(), ["a.wav"]);
    rig.player.transport(Transport::Play);
    heard_again(&rig, 2_000);
    assert_eq!(shop.paths(), ["a.wav"; 3]);
}

#[test]
fn a_live_source_that_stays_away_ends_like_a_file() {
    let shop = once_heard(PART, |_, _, _| {});
    let pace = Pace {
        revive: Duration::from_millis(300),
        ..awake()
    };
    let rig = Rig::paced(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.wait("the end", |rig| rig.booth.count() == PART);
    let begun = Instant::now();
    rig.idle();
    assert!(begun.elapsed() < Duration::from_secs(1));
    assert_eq!(rig.booth.count(), PART);
    assert!(shop.paths().len() > 2);
}

#[test]
fn an_error_after_the_end_ends_the_item() {
    let shop = once_heard(PART, |_, _, stream| {
        drop(stream.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n"))
    });
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.count(), PART);
    assert_eq!(shop.paths().len(), 2);
}

#[test]
fn a_stop_ends_the_wait_for_a_live_source() {
    let shop = once_heard(PART, |_, _, stream| silence(stream));
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("a.wav"));
    rig.wait("the second request", |_| shop.paths().len() == 2);
    rig.wait("the released output", |rig| rig.booth.takes()[0].drained);
    rig.player.stop();
    let asked = Instant::now();
    rig.idle();
    assert!(asked.elapsed() < Duration::from_millis(200));
}

#[test]
fn only_a_source_that_was_live_may_end_soon_again() {
    let format = Format {
        rate: 48_000,
        channels: 1,
    };
    let minute = 60 * 96_000;
    let ended =
        |returns: &mut step::Returns, heard| returns.ended(format, heard, Duration::from_secs(60));
    let mut returns = step::Returns::default();
    assert!(!ended(&mut returns, minute - 2));
    assert!(ended(&mut returns, minute));
    assert!(!ended(&mut returns, minute + 2));
    returns.revived();
    assert!(ended(&mut returns, minute + 4));
    assert!(ended(&mut returns, minute + 6));
    assert!(!ended(&mut returns, minute + 8));
    for turn in 3..=20 {
        assert!(ended(&mut returns, minute * turn));
    }
}

#[test]
fn a_source_of_music_assistant_that_ended_is_not_asked_again() {
    let shop = Shop::new(|path, mut stream| {
        if path.ends_with("other.wav") {
            endless(stream);
        } else {
            file(&mut stream, &vec![1_000; PART]);
        }
    });
    let rig = Rig::paced(&shop, awake());
    rig.play(&shop.url("other.wav"));
    rig.sounds(1);
    let mut entry = rig
        .player
        .admit_media(&shop.url("a.wav"), Order::now())
        .unwrap();
    entry.repeatable = false;
    let feed = Feed::start(&entry, &rig.player.desk, &rig.player.shared).unwrap();
    let last = loop {
        match feed.next(Duration::from_secs(5)).unwrap() {
            Event::Format(_) | Event::Block(_) => {}
            last => break last,
        }
    };
    assert!(matches!(last, Event::End));
    assert_eq!(shop.paths(), ["other.wav", "a.wav"]);
}

#[test]
fn an_item_that_repeats_is_not_asked_for_live_sound() {
    let shop = once_heard(PART, |_, _, stream| live(stream, 2_000, 10));
    let pace = Pace {
        repeat: Duration::from_secs(60),
        ..awake()
    };
    let rig = Rig::paced(&shop, pace);
    rig.player.transport(Transport::RepeatOne);
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.count(), PART);
    assert_eq!(shop.paths(), ["a.wav"]);
}

#[test]
fn the_search_for_a_live_source_needs_a_minute_of_sound_and_lasts_a_minute() {
    assert_eq!(Pace::default().listened, Duration::from_secs(60));
    assert_eq!(Pace::default().revive, Duration::from_secs(60));
}

#[test]
fn the_search_for_a_lost_source_ends_after_five_minutes() {
    assert_eq!(Pace::default().rejoin, Duration::from_secs(300));
}

#[test]
fn the_pause_between_two_requests_is_a_second() {
    assert_eq!(Pace::default().retry, Duration::from_secs(1));
}

#[cfg(all(
    feature = "announce-https",
    any(feature = "simulated-output", not(feature = "speaker-output"))
))]
mod over_tls {
    use super::*;
    use crate::{
        announce::Outcome,
        https_source::tests::{
            AROUND_NOW, CA, Home, LOCAL, Tls, address_leaf, authority, leaf, trust,
        },
        session_time::{
            Clock,
            tests::{NOW, answered_long_ago, answering, answering_in_turn, closing_with_answer},
        },
    };

    const FOR_TWO_SECONDS: [&str; 2] = ["300101000000Z", "300317174641Z"];
    const PAST_TWO_SECONDS: Duration = Duration::from_millis(2_100);

    fn wave(tls: &mut Tls, samples: &[i16]) -> bool {
        let head = header(RATE as u32, 1, None);
        let parts: [&[u8]; 3] = [b"HTTP/1.1 200 OK\r\n\r\n", &head, &bytes(samples)];
        tls.write_all(&parts.concat())
            .and_then(|()| tls.flush())
            .is_ok()
    }

    fn wave_then_silence(tls: &mut Tls, samples: &[i16]) -> bool {
        wave(tls, samples);
        let _ = tls.read(&mut [0; 1]);
        false
    }

    fn silent_once_with(leaf: Vec<u8>, whole: Vec<i16>) -> Home {
        Home::with(leaf, move |tls, asked| match asked {
            0 => wave_then_silence(tls, &whole[..PART]),
            _ => wave(tls, &whole),
        })
    }

    fn silent_once(whole: Vec<i16>) -> Home {
        silent_once_with(address_leaf(AROUND_NOW), whole)
    }

    fn at(clock: &Arc<Clock>) -> Order {
        Order {
            clock: Some(Arc::clone(clock)),
            ..Order::now()
        }
    }

    fn rig(origin: Origin, pace: Pace) -> Rig {
        Rig::over(origin, pace, Arc::default(), Box::new(|| false))
    }

    fn play(home: &Home, clock: &Arc<Clock>) -> Rig {
        let rig = rig(home.usual_origin(), patient());
        rig.player.play(&home.url("a.wav"), at(clock)).unwrap();
        rig
    }

    fn read(rig: &Rig, home: &Home, clock: &Arc<Clock>) -> Feed {
        let entry = rig.player.admit_media(&home.url("a.wav"), at(clock));
        Feed::start(&entry.unwrap(), &rig.player.desk, &rig.player.shared).unwrap()
    }

    fn refused(feed: &Feed) -> String {
        match feed.next(Duration::from_secs(5)) {
            Some(Event::Failed(reason)) => reason,
            Some(_) => panic!("another event"),
            None => panic!("no end"),
        }
    }

    #[test]
    fn a_file_goes_on_while_the_clock_is_open() {
        let source = ramp(RATE / 2);
        let home = silent_once(source.clone());
        let rig = play(&home, &answering(NOW));
        rig.idle();
        assert_eq!(home.connections(), 2);
        same_but_for_the_fade(&rig.booth.samples(), &source, PART);
    }

    #[test]
    fn a_source_that_ended_is_asked_again_only_while_the_clock_is_open() {
        for closes in [false, true] {
            let whole = ramp(RATE);
            let home = Home::with(address_leaf(AROUND_NOW), move |tls, _| wave(tls, &whole));
            let clock = answering(NOW);
            let rig = rig(home.usual_origin(), awake());
            rig.player.play(&home.url("a.wav"), at(&clock)).unwrap();
            rig.sounds(1);
            if closes {
                clock.close();
            }
            rig.idle();
            assert_eq!(home.connections(), if closes { 1 } else { 2 });
            assert_eq!(rig.booth.count(), RATE);
        }
    }

    fn sent_slowly(tls: &mut Tls, sample: i16, seconds: usize) -> bool {
        let sent = wave(tls, &[]);
        sent && (0..seconds * 20).all(|_| {
            thread::sleep(Duration::from_millis(50));
            tls.write_all(&bytes(&[sample; RATE / 20])).is_ok()
        })
    }

    fn live_home() -> Home {
        live_home_with(|tls| sent_slowly(tls, 3_000, 4))
    }

    type TlsSecond = fn(&mut Tls) -> bool;

    fn live_home_with(second: TlsSecond) -> Home {
        Home::with(address_leaf(AROUND_NOW), move |tls, asked| match asked {
            0 => wave(tls, &[1_000; PART]),
            1 => sent_slowly(tls, 2_000, 3),
            2 => second(tls),
            _ => sent_slowly(tls, 4_000, 4),
        })
    }

    fn play_live(home: &Home, clock: &Arc<Clock>, handshake: Duration) -> Rig {
        let limits = Limits {
            handshake,
            response: Duration::from_secs(10),
            ..quick()
        };
        let rig = with_limits(rig(home.usual_origin(), lasting()), lasting(), limits);
        rig.player.play(&home.url("a.wav"), at(clock)).unwrap();
        rig
    }

    #[test]
    fn a_live_source_goes_on_from_a_new_connection() {
        let home = live_home();
        let rig = play_live(&home, &answering(NOW), Duration::from_secs(8));
        rig.wait("the live source", |_| home.requests().len() == 2);
        thread::sleep(Duration::from_secs(3));
        rig.wait("the new connection", |_| home.requests().len() == 3);
        heard_again(&rig, 3_000);
        let takes = rig.booth.takes();
        assert_eq!(takes.len(), 2);
        assert!(takes[1].samples[FADE_IN..].iter().all(|&s| s == 3_000));
        assert_eq!(home.connections(), 3);
    }

    #[test]
    fn a_live_source_whose_new_connection_fails_after_the_request_is_asked_again() {
        let seconds: [(&str, TlsSecond); 2] = [
            ("closed without an answer", |_| true),
            ("a header without sound", |tls| wave(tls, &[])),
        ];
        for (name, second) in seconds {
            let home = live_home_with(second);
            let rig = play_live(&home, &answering(NOW), Duration::from_secs(8));
            rig.wait("the live source", |_| home.requests().len() == 2);
            thread::sleep(Duration::from_secs(3));
            rig.wait("the new connection", |_| home.requests().len() >= 3);
            rig.wait("the next request", |_| home.requests().len() == 4);
            heard_again(&rig, 4_000);
            let takes = rig.booth.takes();
            assert_eq!(takes.len(), 2, "{name}");
            let later = &takes[1].samples[FADE_IN..];
            assert!(later.iter().all(|&s| s == 4_000), "{name}");
        }
    }

    #[test]
    fn a_live_source_goes_on_when_the_new_handshake_gets_no_answer() {
        let home = live_home();
        let rig = play_live(&home, &answering(NOW), Duration::from_millis(400));
        heard_again(&rig, 2_000);
        assert_eq!(rig.booth.takes().len(), 2);
        assert_eq!(home.requests().len(), 2);
    }

    #[test]
    fn a_live_source_goes_on_when_there_is_no_time_for_the_new_certificate() {
        let home = live_home();
        let asked = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&asked);
        let clock = answering_in_turn(move |turn| {
            seen.store(turn + 1, Ordering::SeqCst);
            (turn < 2).then_some(NOW)
        });
        let rig = play_live(&home, &clock, Duration::from_millis(400));
        heard_again(&rig, 2_000);
        assert_eq!(rig.booth.takes().len(), 2);
        assert_eq!(asked.load(Ordering::SeqCst), 3);
        assert_eq!(home.connections(), 2);
    }

    #[test]
    fn a_handshake_that_is_cut_is_tried_again() {
        let source = ramp(RATE / 2);
        let home = silent_once(source.clone());
        let rig = play(&home, &answering(NOW));
        rig.sounds(1);
        home.unanswered(3);
        rig.idle();
        assert_eq!(home.connections(), 5);
        same_but_for_the_fade(&rig.booth.samples(), &source, PART);
    }

    #[test]
    fn a_file_goes_on_when_the_clock_closed_before_the_wait() {
        let source = ramp(RATE / 2);
        let home = silent_once(source.clone());
        let clock = answering(NOW);
        let rig = play(&home, &clock);
        rig.sounds(1);
        clock.close();
        rig.idle();
        assert_eq!(home.connections(), 2);
        same_but_for_the_fade(&rig.booth.samples(), &source, PART);
    }

    #[test]
    fn a_file_goes_on_when_the_clock_closes_during_the_wait() {
        let source = ramp(RATE / 2);
        let home = silent_once(source.clone());
        let clock = answering(NOW);
        let rig = play(&home, &clock);
        rig.sounds(1);
        home.unanswered(usize::MAX);
        rig.wait("three requests", |_| home.connections() >= 3);
        clock.close();
        let before = home.connections();
        rig.wait("more requests", |_| home.connections() >= before + 3);
        home.unanswered(0);
        rig.idle();
        same_but_for_the_fade(&rig.booth.samples(), &source, PART);
    }

    #[test]
    fn a_file_goes_on_when_the_clock_closes_during_a_request_for_the_time() {
        let source = ramp(RATE / 2);
        let home = silent_once(source.clone());
        let asked = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&asked);
        let clock = answering_in_turn(move |turn| {
            seen.store(turn + 1, Ordering::SeqCst);
            (turn == 0).then_some(NOW)
        });
        let rig = play(&home, &clock);
        rig.wait("the second request for the time", |_| {
            asked.load(Ordering::SeqCst) == 2
        });
        clock.close();
        rig.idle();
        assert_eq!(home.connections(), 2);
        same_but_for_the_fade(&rig.booth.samples(), &source, PART);
    }

    #[test]
    fn a_certificate_or_authority_that_expired_meanwhile_is_refused() {
        for (leaf, ca, reason) in [
            (FOR_TWO_SECONDS, AROUND_NOW, "the certificate has expired"),
            (
                AROUND_NOW,
                FOR_TWO_SECONDS,
                "no CA certificate is valid at this time",
            ),
        ] {
            let home = silent_once_with(address_leaf(leaf), ramp(RATE / 2));
            let rig = rig(home.origin(&trust(&[authority(CA, ca)])), patient());
            let clock = answering(NOW);
            let begun = Instant::now();
            let feed = read(&rig, &home, &clock);
            home.unanswered(0);
            rig.wait("the first request", |_| home.requests().len() == 1);
            home.unanswered(usize::MAX);
            clock.close();
            assert_eq!(away(&feed), PART);
            thread::sleep(PAST_TWO_SECONDS.saturating_sub(begun.elapsed()));
            home.unanswered(0);
            assert_eq!(refused(&feed), reason);
            assert!(begun.elapsed() < Duration::from_secs(4));
            assert_eq!(home.requests().len(), 1);
        }
    }

    #[test]
    fn another_name_or_authority_at_the_return_is_refused() {
        for (leaf, reason) in [
            (
                leaf(CA, AROUND_NOW, (0x87, &[127, 0, 0, 2])),
                "the certificate is for another name",
            ),
            (
                leaf(("Another CA", 2), AROUND_NOW, (0x87, LOCAL)),
                "the certificate is not from the chosen CA",
            ),
        ] {
            let home = silent_once(ramp(RATE / 2));
            let rig = rig(home.usual_origin(), patient());
            let clock = answering(NOW);
            let feed = read(&rig, &home, &clock);
            rig.wait("the first request", |_| home.requests().len() == 1);
            home.present(leaf);
            clock.close();
            assert_eq!(away(&feed), PART);
            assert_eq!(refused(&feed), reason);
            assert_eq!((home.connections(), home.requests().len()), (2, 1));
        }
    }

    #[test]
    fn a_newer_time_replaces_the_older_one_although_its_handshake_was_cut() {
        let home = silent_once_with(address_leaf(FOR_TWO_SECONDS), ramp(RATE / 2));
        let pace = Pace {
            retry: Duration::from_millis(200),
            ..patient()
        };
        let rig = rig(home.usual_origin(), pace);
        let clock = answering_in_turn(|turn| Some(if turn == 0 { NOW } else { NOW + 10 }));
        let begun = Instant::now();
        let feed = read(&rig, &home, &clock);
        rig.wait("the first request", |_| home.requests().len() == 1);
        home.unanswered(1);
        assert_eq!(away(&feed), PART);
        rig.wait("the cut handshake", |_| home.connections() == 2);
        clock.close();
        assert_eq!(refused(&feed), "the certificate has expired");
        assert!(begun.elapsed() < Duration::from_millis(1_900));
        assert_eq!((home.connections(), home.requests().len()), (3, 1));
    }

    #[test]
    fn an_open_clock_that_fails_is_not_replaced_by_the_kept_time() {
        for (second, reason) in [
            (Some(60), "invalid time from Home Assistant"),
            (None, "stream stalled"),
        ] {
            let home = silent_once(ramp(RATE / 2));
            let pace = Pace {
                rejoin: Duration::from_millis(1_500),
                ..patient()
            };
            let rig = rig(home.usual_origin(), pace);
            let clock = answering_in_turn(move |turn| if turn == 0 { Some(NOW) } else { second });
            let feed = read(&rig, &home, &clock);
            assert_eq!(away(&feed), PART);
            assert_eq!(refused(&feed), reason);
            assert_eq!(home.connections(), 1);
        }
    }

    #[test]
    fn an_answer_that_comes_with_the_close_counts_before_the_kept_time() {
        for (epoch, reason, connections) in [
            (60, "invalid time from Home Assistant", 1),
            (NOW + 10, "the certificate has expired", 2),
        ] {
            let home = silent_once_with(address_leaf(FOR_TWO_SECONDS), ramp(RATE / 2));
            let rig = rig(home.usual_origin(), patient());
            let begun = Instant::now();
            let feed = read(&rig, &home, &closing_with_answer(1, epoch));
            assert_eq!(away(&feed), PART);
            assert_eq!(refused(&feed), reason);
            assert!(begun.elapsed() < Duration::from_millis(1_900));
            assert_eq!(
                (home.connections(), home.requests().len()),
                (connections, 1)
            );
        }
    }

    #[test]
    fn an_answer_that_comes_with_the_close_is_not_for_the_first_request() {
        let home = silent_once(ramp(RATE / 2));
        let rig = rig(home.usual_origin(), patient());
        let feed = read(&rig, &home, &closing_with_answer(0, NOW));
        assert_eq!(refused(&feed), "no time from Home Assistant");
        assert_eq!(home.connections(), 0);
    }

    #[test]
    fn a_return_uses_the_kept_time_for_less_than_a_day() {
        let day = Duration::from_secs(24 * 3600);
        for (age, returns) in [(day - Duration::from_secs(60), true), (day, false)] {
            let home = silent_once(ramp(RATE / 2));
            let rig = rig(home.usual_origin(), patient());
            let clock = answered_long_ago(age);
            let feed = read(&rig, &home, &clock);
            rig.wait("the first request", |_| home.requests().len() == 1);
            clock.close();
            assert_eq!(away(&feed), PART);
            if returns {
                rig.wait("the second request", |_| home.requests().len() == 2);
            } else {
                assert_eq!(refused(&feed), "stream stalled");
                assert_eq!(home.connections(), 1);
            }
        }
    }

    #[test]
    fn a_return_does_not_renew_the_kept_time() {
        let whole = ramp(RATE / 2);
        let home = Home::with(address_leaf(FOR_TWO_SECONDS), move |tls, asked| {
            wave_then_silence(tls, &whole[..PART * (asked + 1)])
        });
        let rig = rig(home.usual_origin(), patient());
        let clock = answering(NOW);
        let begun = Instant::now();
        let feed = read(&rig, &home, &clock);
        rig.wait("the first request", |_| home.requests().len() == 1);
        clock.close();
        assert_eq!(away(&feed), PART);
        rig.wait("the second request", |_| home.requests().len() == 2);
        assert!(begun.elapsed() < Duration::from_millis(1_500));
        home.unanswered(usize::MAX);
        assert_eq!(away(&feed), PART);
        thread::sleep(PAST_TWO_SECONDS.saturating_sub(begun.elapsed()));
        home.unanswered(0);
        assert_eq!(refused(&feed), "the certificate has expired");
        assert_eq!(home.requests().len(), 2);
    }

    #[test]
    fn the_kept_time_does_not_make_the_wait_longer() {
        let home = silent_once(ramp(RATE / 2));
        let pace = Pace {
            rejoin: Duration::from_millis(600),
            ..patient()
        };
        let rig = rig(home.usual_origin(), pace);
        let clock = answering(NOW);
        let feed = read(&rig, &home, &clock);
        rig.wait("the first request", |_| home.requests().len() == 1);
        home.unanswered(usize::MAX);
        clock.close();
        assert_eq!(away(&feed), PART);
        let lost = Instant::now();
        assert_eq!(refused(&feed), "stream stalled");
        assert!(lost.elapsed() < Duration::from_millis(900));
        let connections = home.connections();
        assert!(connections > 3, "{connections}");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(home.connections(), connections);
    }

    #[test]
    fn a_stop_ends_a_wait_with_the_kept_time_at_once() {
        let home = silent_once(ramp(RATE / 2));
        let clock = answering(NOW);
        let rig = play(&home, &clock);
        rig.sounds(1);
        home.unanswered(usize::MAX);
        clock.close();
        rig.wait("three requests", |_| home.connections() >= 3);
        rig.player.stop();
        let asked = Instant::now();
        rig.idle();
        assert!(asked.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn the_kept_time_is_not_for_the_queue_a_repeat_or_an_announcement() {
        let source = ramp(RATE + RATE / 4);
        let home = silent_once(source.clone());
        let clock = answering(NOW);
        let rig = play(&home, &clock);
        rig.player.transport(Transport::RepeatOne);
        rig.player.enqueue(&home.url("b.wav"), at(&clock)).unwrap();
        rig.sounds(1);
        clock.close();
        rig.idle();
        same_but_for_the_fade(&rig.booth.samples(), &source, PART);
        let no_time = "no time from Home Assistant";
        assert_eq!(refused(&read(&rig, &home, &clock)), no_time);
        rig.player.announce(&home.url("c.wav"), at(&clock)).unwrap();
        rig.wait("the end of the announcement", |rig| {
            rig.player.shared.lock().last.is_some()
        });
        let announced = rig.player.shared.lock().last.take().unwrap();
        assert_eq!(announced.outcome, Outcome::Failed(no_time.into()));
        assert_eq!(home.connections(), 2);
        let paths = home.requests();
        assert!(paths.iter().all(|(_, head)| head.contains("a.wav")));
    }
}
