
fn middle(name: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let show = |time: Duration| time.as_micros() as f64 / 1000.0;
    eprintln!("TIME {name}: {:.1} ms ({:.1}..{:.1}) n={}", show(times[times.len() / 2]), show(times[0]), show(times[times.len() - 1]), times.len());
}

fn off_after(bench: &Bench, asked: Instant) -> Duration {
    while look(bench).on {
        assert!(asked.elapsed() < Duration::from_secs(2), "still on");
        thread::sleep(Duration::from_micros(300));
    }
    asked.elapsed()
}

fn started(sound_for: usize, media: bool) -> (Bench, Player, std::net::SocketAddr, Duration) {
    let script = serve_within(Duration::from_secs(5), move |mut stream| {
        use std::io::Write;
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        chunked(&mut stream, &header(48_000, 1, None));
        sound(&mut stream, sound_for);
        thread::sleep(Duration::from_millis(1_500));
    });
    let (bench, player) = playing(script.addr);
    look(&bench).zeros_after = true;
    let asked = Instant::now();
    if media {
        player.play(&url(script.addr), Order::now()).unwrap();
    } else {
        player.announce(&url(script.addr), Order::now()).unwrap();
    }
    let wanted = if media { 1 } else { 2 };
    let first = loop {
        let first = look(&bench).first.get(wanted - 1).copied().flatten();
        if let Some(first) = first {
            break first;
        }
        assert!(asked.elapsed() < Duration::from_secs(3), "no sound");
        thread::sleep(Duration::from_micros(500));
    };
    (bench, player, script.addr, first - asked)
}

#[test]
fn lab_pace() {
    for (place, sound_for, wait) in [("music", 1_500, 400), ("silence", 300, 700), ("silence of 20 ms", 300, 390)] {
        let (mut play, mut stop, mut alarm, mut talk) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for round in 0..20u64 {
            let jitter = Duration::from_millis(wait + round % 20);
            let (bench, player, _, first) = started(sound_for, true);
            play.push(first);
            thread::sleep(jitter);
            let asked = Instant::now();
            player.stop();
            stop.push(off_after(&bench, asked));
            player.close();
            alarm.push(alarm_after(sound_for, wait + round % 20));
            let addr = music_and_speech(sound_for);
            let (bench, player) = playing(addr);
            look(&bench).zeros_after = true;
            player.play(&url(addr), Order::now()).unwrap();
            let begun = Instant::now();
            while look(&bench).first.first().copied().flatten().is_none() {
                assert!(begun.elapsed() < Duration::from_secs(3), "no music");
                thread::sleep(Duration::from_micros(500));
            }
            thread::sleep(jitter);
            let asked = Instant::now();
            player.announce(&url(addr), Order::now()).unwrap();
            thread::sleep(Duration::from_millis(600));
            let first = look(&bench).first.iter().flatten().copied().filter(|at| *at > asked).collect::<Vec<_>>();
            talk.push(*first.last().unwrap() - asked);
            player.close();
        }
        middle("play to sound", play);
        middle(&format!("{place}: stop to off"), stop);
        middle(&format!("{place}: alarm to its sound"), alarm);
        middle(&format!("{place}: announcement to its speech"), talk);
    }
    for (place, sound_for, wait) in [("answer", 1_500, 400), ("silent answer", 300, 700)] {
        let (mut play, mut stop, mut alarm) = (Vec::new(), Vec::new(), Vec::new());
        for round in 0..20u64 {
            let jitter = Duration::from_millis(wait + round % 20);
            let (bench, player, _, first) = started(sound_for, false);
            play.push(first);
            thread::sleep(jitter);
            let asked = Instant::now();
            player.stop();
            stop.push(off_after(&bench, asked));
            player.close();
            let (bench, player, _, _) = started(sound_for, false);
            thread::sleep(jitter);
            let asked = Instant::now();
            if player.chime(Sound::Finished(0), true, false).is_ok() {
                thread::sleep(Duration::from_millis(500));
                alarm.push(look(&bench).first.last().copied().flatten().unwrap() - asked);
            }
            player.close();
        }
        middle("announcement with cue to speech", play);
        middle(&format!("{place}: stop to off"), stop);
        if !alarm.is_empty() {
            middle(&format!("{place}: insisting alarm to its sound"), alarm);
        }
    }
}

#[test]
fn lab_same_samples() {
    for media in [true, false] {
        for gap in [0, 20, 40] {
            let script = serve_within(Duration::from_secs(5), move |mut stream| {
                use std::io::Write;
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
                chunked(&mut stream, &header(48_000, 1, None));
                let whole = wave(48 * 2_000, 1);
                let begun = Instant::now();
                for (index, piece) in whole.chunks(1_920).enumerate() {
                    chunked(&mut stream, piece);
                    if gap > 0 && index >= 5 {
                        let late = if index % 4 == 0 { gap } else { 0 };
                        let due = begun + Duration::from_millis((index as u64 - 5) * 20 + late);
                        thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                }
                let _ = stream.write_all(b"0\r\n\r\n");
            });
            let (bench, player) = playing(script.addr);
            look(&bench).zeros_after = true;
            if media {
                player.play(&url(script.addr), Order::now()).unwrap();
                wait_within(&player, Duration::from_secs(6));
            } else {
                player.announce(&url(script.addr), Order::now()).unwrap();
                finished(&player);
            }
            let amplifier = look(&bench);
            let first = amplifier.heard.iter().position(|sample| sample.abs() > 200).unwrap();
            let last = amplifier.heard.iter().rposition(|sample| *sample != 0).unwrap();
            let first = amplifier.heard[first..=last].split_inclusive(|sample| *sample != 0).scan(first, |at, part| { let from = *at; *at += part.len(); Some((from, part.len())) }).filter(|(_, length)| *length > 480).last().map_or(first, |(from, length)| from + length);
            let sum = amplifier.heard[first..=last].iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, sample| (hash ^ u64::from(sample.cast_unsigned())).wrapping_mul(0x100_0000_01b3));
            eprintln!("SAME media {media}, pieces up to {gap} ms late: {} frames, {sum:016x}, {} underruns", last - first + 1, amplifier.underruns);
        }
    }
}

#[test]
fn lab_cost() {
    let script = with_gaps(&[4_000, 1_800, 1_800, 1_800, 1_800], 0);
    let (bench, player) = playing(script.addr);
    look(&bench).zeros_after = true;
    player.play(&url(script.addr), Order::now()).unwrap();
    thread::sleep(Duration::from_millis(900));
    let before = lab_used();
    thread::sleep(Duration::from_secs(1));
    eprintln!("COST threads in a gap: {}", std::fs::read_dir("/proc/self/task").unwrap().count());
    eprintln!("COST one second of a gap: {:.1} ms of CPU", (lab_used() - before).as_secs_f64() * 1000.0);
    player.close();
}

fn music_and_speech(sound_for: usize) -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for (turn, stream) in listener.incoming().take(2).enumerate() {
            let mut stream = stream.unwrap();
            thread::spawn(move || {
                use std::io::Write;
                crate::http_source::tests::read_request(&mut stream);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
                chunked(&mut stream, &header(48_000, 1, None));
                sound(&mut stream, if turn == 0 { sound_for } else { 300 });
                if turn == 0 {
                    thread::sleep(Duration::from_millis(1_500));
                }
                let _ = stream.write_all(b"0\r\n\r\n");
            });
        }
    });
    addr
}

#[test]
fn lab_cost_of_music() {
    let script = serve_within(Duration::from_secs(5), move |mut stream| {
        use std::io::Write;
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        chunked(&mut stream, &header(48_000, 1, None));
        sound(&mut stream, 4_000);
        let _ = stream.write_all(b"0\r\n\r\n");
    });
    let (bench, player) = playing(script.addr);
    look(&bench).zeros_after = true;
    player.play(&url(script.addr), Order::now()).unwrap();
    thread::sleep(Duration::from_millis(900));
    let before = lab_used();
    thread::sleep(Duration::from_secs(1));
    eprintln!("COST threads while music plays: {}", std::fs::read_dir("/proc/self/task").unwrap().count());
    eprintln!("COST one second of music: {:.1} ms of CPU", (lab_used() - before).as_secs_f64() * 1000.0);
    player.close();
}

fn lab_used() -> Duration {
    let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &raw mut usage) };
    let time = |at: libc::timeval| Duration::from_secs(at.tv_sec as u64) + Duration::from_micros(at.tv_usec as u64);
    time(usage.ru_utime) + time(usage.ru_stime)
}
