#[test]
fn speech_that_starts_just_after_5_s_of_silence_does_not_hold_the_alarm() {
    let late = engine(Duration::from_millis(5120), 10_000);
    let alarm = Alarm::new(vec![origin(late.addr)], patient());
    let said = Instant::now();
    let speech = say(&alarm, late.addr);
    thread::sleep((said + Duration::from_millis(4960)).saturating_duration_since(Instant::now()));
    let rang = Instant::now();
    ring(&alarm.timers);
    alarm.pass_between(rang, "speech just after 5 s", Duration::ZERO, SOON);
    assert_eq!(speech.played(), Some(false));
    assert!(alarm.ear.speech.lock().unwrap().is_none());
}

#[test]
fn the_alarm_gets_a_third_worker_when_two_are_still_ending() {
    let audible = engine(Duration::ZERO, 2000);
    let source = hanging(false);
    let alarm = Alarm::new(vec![origin(audible.addr), origin(source.addr)], patient());
    alarm.ear.stalled.store(true, Ordering::SeqCst);
    say(&alarm, audible.addr);
    let started = Instant::now();
    while alarm.ear.speech.lock().unwrap().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        pause(5);
    }
    say(&alarm, source.addr);
    pause(6000);
    let before = alarm.player.generation();
    let rang = Instant::now();
    ring(&alarm.timers);
    while alarm.player.generation() == before && rang.elapsed() < Duration::from_secs(1) {
        pause(5);
    }
    let admitted = alarm.player.generation() != before;
    let third = alarm
        .player
        .speak(&[&url_of(source.addr)], Order::now(), ticket().completion());
    alarm.ear.stalled.store(false, Ordering::SeqCst);
    assert!(admitted, "the alarm got no worker");
    assert!(third.is_err(), "speech took the alarm's worker");
}
