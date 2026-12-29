import pathlib, re

p = pathlib.Path("agent/src/announce/alarm_tests.rs")
text = p.read_text()
start = text.index("fn alarm_cases_that_wait_in_real_time()")
group = text[start : text.index("side_by_side(&cases);", start)]
names = re.findall(r'"(\w+)",', group)
assert len(names) == 25, len(names)
others = ", ".join(f"{name} as fn()" for name in names)
text += pathlib.Path("lab/row.rs").read_text()
text += f"""
#[test]
#[ignore]
fn lab_row_under_load() {{
    let over = AtomicBool::new(false);
    let mut sum = [0; 3];
    thread::scope(|scope| {{
        let _stop = Stop(&over);
        for case in [{others}] {{
            let over = &over;
            scope.spawn(move || {{
                while !over.load(Ordering::SeqCst) {{
                    let _ = std::panic::catch_unwind(case);
                }}
            }});
        }}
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
