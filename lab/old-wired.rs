#[test]
fn the_wired_alarm_waits_for_a_command_and_not_for_what_is_left_of_one() {
    let deadline = Instant::now() + Duration::from_secs(60);
    for (phase, responding, waits) in [
        (
            Phase::Draining {
                deadline,
                heard: false,
            },
            false,
            false,
        ),
        (Phase::Retiring { deadline }, false, false),
        (Phase::Idle, true, false),
        (Phase::AwaitingEnd { deadline }, false, true),
    ] {
        let source = silent();
        let ear = Arc::new(Ear::default());
        let rig = rig_with(
            &[&source],
            Box::new(Earpiece(Arc::clone(&ear))),
            Arc::new(Speakers::default()),
        );
        let timers =
            crate::keep_timers("memory", &rig.voice, Some(Arc::clone(&rig.player))).unwrap();
        let name = phase.name();
        let mut inner = rig.voice.lock();
        inner.phase = phase;
        inner.responding = responding;
        drop(inner);
        ring(&timers);
        if waits {
            thread::sleep(Duration::from_secs(1));
            assert_eq!(ear.melodies(), 0, "{name}");
            let mut inner = rig.voice.lock();
            inner.phase = Phase::Idle;
            drop(inner);
        }
        let left = Instant::now();
        ear.melody(0);
        assert!(left.elapsed() < Duration::from_secs(1), "{name}");
        timers.close();
        rig.player.close();
    }
}

