import pathlib, re

p = pathlib.Path("agent/src/announce/alarm_tests.rs")
text = p.read_text()
start = text.index("fn alarm_cases_that_wait_in_real_time()")
group = text[start : text.index("side_by_side(&cases);", start)]
names = re.findall(r'"(\w+)",', group)
assert len(names) == 25, len(names)
others = ", ".join(f"(\"{name}\", {name} as fn())" for name in names)
def edit(old, new):
    global text
    assert text.count(old) == 1, old
    text = text.replace(old, new)

edit("    output: Arc<Output>,\n}", "    output: Arc<Output>,\n    record: Record,\n    probe: Probe,\n    born: Instant,\n}")
edit("        let timers = Timers::start(Parts {\n            chimer: Some(Arc::clone(&player) as Arc<dyn Chimer>),", "        let record: Record = Arc::default();\n        let probe: Probe = Arc::default();\n        let timers = Timers::start(Parts {\n            chimer: Some(Arc::new(Recording(Arc::clone(&player), Arc::clone(&record), Arc::clone(&probe)))),")
edit("            microphone,\n            output,\n        }", "            microphone,\n            output,\n            record,\n            probe,\n            born: Instant::now(),\n        }")
edit("    fn drop(&mut self) {\n        self.timers.close();", """    fn drop(&mut self) {
        if thread::panicking() {
            let name = thread::current().name().unwrap_or("?").to_string();
            let ms = |at: Instant| at.saturating_duration_since(self.born).as_secs_f64() * 1000.0;
            let mut all: Vec<(f64, String)> = self
                .record
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|(_, seen)| !matches!(seen, Seen::Sent))
                .map(|(at, seen)| (ms(*at), format!("{seen:?}")))
                .chain(lab_starts(&self.ear).into_iter().map(|at| (ms(at), "FIRST BLOCK".to_string())))
                .collect();
            all.sort_by(|a, b| a.0.total_cmp(&b.0));
            let end = ms(Instant::now());
            for (at, line) in all {
                println!("LAB DUMP {name} {at:9.1} {line}");
            }
            println!("LAB DUMP {name} {end:9.1} END");
        }
        self.timers.close();""")
edit("    let ticket = ticket();\n    let _ = alarm.player.speak(", "    let ticket = ticket();\n    alarm.record.lock().unwrap().push((Instant::now(), Seen::Message));\n    let _ = alarm.player.speak(")
text += pathlib.Path("lab/row.rs").read_text()
text += f"""
#[test]
#[ignore]
fn lab_row_under_load() {{
    let over = AtomicBool::new(false);
    let mut sum = [0; 3];
    thread::scope(|scope| {{
        let _stop = Stop(&over);
        for (name, case) in [{others}] {{
            let over = &over;
            thread::Builder::new()
                .name(name.into())
                .spawn_scoped(scope, move || {{
                    while !over.load(Ordering::SeqCst) {{
                        if std::panic::catch_unwind(case).is_err() {{
                            println!("LAB CASE {{name}} failed");
                        }}
                    }}
                }})
                .unwrap();
        }}
        let slow: usize = (0..200).map(lab_refused).sum();
        println!("LAB SLOWSUM rows 400 slow {{slow}}");
        for turn in 0..50 {{
            for (total, one) in sum.iter_mut().zip(lab_once(turn)) {{
                *total += one;
            }}
        }}
    }});
    println!("LAB SUM turns 50 failed {{}} lost {{}} other {{}}", sum[0], sum[1], sum[2]);
}}
"""
p.write_text(text)
