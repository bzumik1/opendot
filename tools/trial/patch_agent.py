import pathlib

p = pathlib.Path("agent/src/voice.rs")
s = p.read_text()


def put(before, new):
    global s
    assert s.count(before) == 1, before
    s = s.replace(before, new + before)


put(
    """                Phase::Starting { deadline } => {
                    if inner.responding""",
    """                Phase::Starting { deadline }
                    if !trial().is_empty()
                        && deadline.saturating_duration_since(now) + Duration::from_millis(300)
                            > self.timing.response =>
                {
                    return Ok(Wait::until(
                        deadline + Duration::from_millis(300) - self.timing.response,
                    ));
                }
""",
)
put(
    """                Phase::Idle if inner.due().is_some() => {
                    return Ok(Wait::writable(now + self.timing.drain));""",
    """                Phase::Idle if TRIAL_OWED.swap(false, std::sync::atomic::Ordering::SeqCst) => {
                    outlet.send(RUN_REQUEST, &run_request(inner.phrase))?;
                    if trial() == "said" {
                        eprintln!("voice: run {} requested", inner.run);
                    }
                }
""",
)
head = "    fn settle(&mut self, phase: Phase, why: &str) {\n"
assert s.count(head) == 1
s = s.replace(
    head,
    head
    + """        if matches!(self.phase, Phase::Starting { .. })
            && why == "the signalling failed"
            && matches!(trial().as_str(), "silent" | "said")
        {
            TRIAL_OWED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
""",
)
s += """
static TRIAL_OWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn trial() -> String {
    std::env::var("OPENDOT_TRIAL").unwrap_or_default()
}
"""
p.write_text(s)
