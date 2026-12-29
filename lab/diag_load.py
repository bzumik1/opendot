import pathlib

path = pathlib.Path("agent/src/announce/alarm_tests.rs")
text = path.read_text()


def one(old, new):
    global text
    assert text.count(old) == 1, old
    text = text.replace(old, new)


one(
    """    let early = a_bare_player(&source);
""",
    """    let early = a_bare_player(&source);
    let before = Instant::now();
""",
)
one(
    """    message_to(&early, source.addr, false).expect("refused before the deadline");""",
    """    eprintln!("DIAG message: at the door after {:?}", before.elapsed());
    let said = message_to(&early, source.addr, false);
    eprintln!("DIAG message: answered after {:?} {:?}", before.elapsed(), said);
    said.expect("refused before the deadline");""",
)
one(
    """    alarm.command_stop();
    let heard = alarm.ear.melody(0);
    assert!(heard - stopped < Duration::from_secs(1));""",
    """    alarm.command_stop();
    let commanded = stopped.elapsed();
    let heard = alarm.ear.melody(0);
    eprintln!(
        "DIAG stop: command {commanded:?}, heard {:?} after the stop, stop {:?} after the due time",
        heard - stopped,
        stopped.saturating_duration_since(due)
    );
    assert!(heard - stopped < Duration::from_secs(1));""",
)
path.write_text(text)
