def sub(p, o, n):
    t = open(p).read()
    assert t.count(o) == 1, (p, o[:60], t.count(o))
    open(p, 'w').write(t.replace(o, n))
p = 'agent/src/announce/alarm_tests.rs'
sub(p, '        let running: Vec<_> = cases\n            .iter()\n', '        let only = std::env::var("ONLY").unwrap_or_default();\n        let running: Vec<_> = cases\n            .iter()\n            .filter(|case| only.is_empty() || case.0 == only)\n')
p = 'agent/src/timers.rs'
sub(p, '        state.heard(id, heard, now);\n', '        eprintln!("TRACE heard {id} {heard:?} {:?}", state.melody.map(|m| (m.pass, m.awaiting.map(|a| a.0), m.held.elapsed())));\n        state.heard(id, heard, now);\n')
sub(p, '        match chimer.chime(call.sound, call.insist, !call.insist && busy()) {', '        let answer = chimer.chime(call.sound, call.insist, !call.insist && busy());\n        eprintln!("TRACE chime {:?} {:?}", call.sound, answer);\n        match answer {')
