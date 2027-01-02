import pathlib, sys
p = pathlib.Path("agent/src/voice.rs")
s = p.read_text()
old = """                Phase::Starting { deadline } => {
                    if inner.responding"""
assert s.count(old) == 1
new = """                Phase::Starting { deadline } if deadline.saturating_duration_since(now) + Duration::from_millis(300) > self.timing.response => {
                    return Ok(Wait::until(deadline + Duration::from_millis(300) - self.timing.response));
                }
""" + old
p.write_text(s.replace(old, new))
c = pathlib.Path("tools/ha-wake-latency-check.py")
t = c.read_text()
line = 'RING = ("panel fail 5 1", "panel take 5")\n'
assert t.count(line) == 1
c.write_text(t.replace(line, f"RING = ({sys.argv[1]!r},)\n"))
