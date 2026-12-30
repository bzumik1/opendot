def ap(name="home", channel=6, **more):
    return dict(name=name, channel=channel, **more)


def net(name="home", *lines, **more):
    return dict(name=name, lines=list(lines), **more)


CASES = {}
for name, other in [("early", {"subnet": True}), ("early-quiet", {"subnet": True, "quiet": True}), ("early-shared", {})]:
    CASES[name] = dict(aps=dict(apA=ap("old", 11), apB=ap(at=10000, **other)), networks=[net()], fallback=[net("old")], moved_to="198.51.100." if other else "192.0.2.", watch=115)
GROUPS = {"lease": list(CASES), "early": ["early"]}

GROUPS["roam"] = ["shared", "shared-absent", "shared-outage", "new", "new-absent", "backoff-stay", "backoff-new"]
for name in GROUPS["roam"]:
    other = {"subnet": True} if "new" in name else {}
    CASES[name] = dict(aps=dict(apA=ap("old", 11), apB=ap(at=10000, **other)), networks=[net()], fallback=[net("old")],
                       roam=True, split=name.startswith("backoff") or name == "shared-outage",
                       backoff=name.startswith("backoff"), stay=name == "backoff-stay",
                       absent=name.endswith("absent") or name == "shared-outage")
