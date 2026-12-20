import unittest
from collections import namedtuple

OLD = "old"
NEW = "new"
HANG = "hang"
BAD = "bad"
UNREADABLE = "unreadable"
LEBS = 4
BOOTS = ("boots-old", "boots-new")
OUTCOME = {OLD: "boots-old", NEW: "boots-new", HANG: "hang"}

Bl2 = namedtuple("Bl2", "preferred fallback")
Scenario = namedtuple("Scenario", "order new_kind bad gate")
State = namedtuple("State", "label copies")
Result = namedtuple("Result", "scenario bl2 state outcome status")

ALL_BL2 = [Bl2(p, f) for p in "AB" for f in (False, True)]
FALLBACK_BL2 = [m for m in ALL_BL2 if m.fallback]
ALL_SCENARIOS = [
    Scenario(order, kind, bad, gate)
    for order in ("AB", "BA")
    for kind in (NEW, HANG)
    for bad in ((), (0,), (1,), (0, 1))
    for gate in (False, True)
]


def pristine(lebs):
    return {name: (OLD,) * lebs for name in "AB"}


def classify(copy, new_kind):
    if BAD not in copy and all(leb == OLD for leb in copy):
        return OLD
    if BAD not in copy and all(leb == NEW for leb in copy):
        return new_kind
    return UNREADABLE


def boot(copies, bl2, new_kind):
    for name in "AB" if bl2.preferred == "A" else "BA":
        content = classify(copies[name], new_kind)
        if content != UNREADABLE:
            return OUTCOME[content]
        if not bl2.fallback:
            break
    return "none"


def run(scenario, bl2, lebs=LEBS, stop_on_mismatch=True):
    copies = pristine(lebs)
    states = [State("start", dict(copies))]
    for index, name in enumerate(scenario.order):
        for done in range(1, lebs + 1):
            last = BAD if index in scenario.bad and done == lebs else NEW
            copies[name] = (NEW,) * (done - 1) + (last,) + (OLD,) * (lebs - done)
            states.append(State(f"write {name} {done}/{lebs}", dict(copies)))
        verified = copies[name] == (NEW,) * lebs
        states.append(State(f"readback {name} {'ok' if verified else 'mismatch'}", dict(copies)))
        if not verified and stop_on_mismatch:
            return states, f"stopped: readback mismatch on {name}"
        if scenario.gate and index == 0:
            states.append(State("reset after first copy", dict(copies)))
            outcome = boot(copies, bl2, scenario.new_kind)
            if outcome != "boots-new":
                return states, f"stopped: first copy not confirmed ({outcome})"
    return states, "completed"


def evaluate(scenarios, models, lebs=LEBS, stop_on_mismatch=True):
    for scenario in scenarios:
        for bl2 in models:
            states, status = run(scenario, bl2, lebs, stop_on_mismatch)
            for state in states:
                outcome = boot(state.copies, bl2, scenario.new_kind)
                yield Result(scenario, bl2, state, outcome, status)


def stuck(scenarios, models, lebs=LEBS, stop_on_mismatch=True):
    return [r for r in evaluate(scenarios, models, lebs, stop_on_mismatch) if r.outcome not in BOOTS]


def intact_copies(copies, new_kind, lebs=LEBS):
    good = {(OLD,) * lebs}
    if new_kind == NEW:
        good.add((NEW,) * lebs)
    return [name for name, copy in copies.items() if copy in good]


def counterexamples(scenarios, models, lebs=LEBS):
    return [
        r for r in stuck(scenarios, models, lebs)
        if intact_copies(r.state.copies, r.scenario.new_kind, lebs)
    ]


def mechanism(result):
    if result.outcome == HANG:
        return "hang"
    copies = list(result.state.copies.values())
    if any(BAD in copy for copy in copies):
        return "corrupt-write"
    if any(OLD in copy and NEW in copy for copy in copies):
        return "torn-copy"
    return "other"


def key(result):
    s = result.scenario
    return (s.order, s.new_kind, s.bad, s.gate, result.state.label,
            result.bl2.preferred, result.bl2.fallback, result.outcome)


def show(copy, new_kind):
    if copy == (OLD,) * len(copy):
        return OLD
    if copy == (NEW,) * len(copy):
        return new_kind
    if BAD in copy:
        return "corrupt"
    return f"torn {copy.count(NEW)}/{len(copy)}"


def describe(result):
    s, bl2 = result.scenario, result.bl2
    copies = " ".join(f"{n}={show(c, s.new_kind)}" for n, c in result.state.copies.items())
    fallback = "with" if bl2.fallback else "no"
    gate = "gated" if s.gate else "ungated"
    return (f"order {s.order} {gate}, new loader {s.new_kind}, cut at '{result.state.label}' "
            f"({copies}), BL2 {bl2.preferred}-preferred {fallback} fallback -> {result.outcome}")


def swap_names(text):
    return text.translate(str.maketrans("AB", "BA"))


class EnumerationTest(unittest.TestCase):
    def test_every_interruption_point_of_one_order(self):
        states, status = run(Scenario("AB", NEW, (), False), Bl2("A", True))
        labels = (["start"] + [f"write A {k}/4" for k in range(1, 5)] + ["readback A ok"]
                  + [f"write B {k}/4" for k in range(1, 5)] + ["readback B ok"])
        self.assertEqual([s.label for s in states], labels)
        self.assertEqual(status, "completed")
        mixed = [s for s in states
                 if any(OLD in c and NEW in c for c in s.copies.values())]
        self.assertEqual(len(mixed), 2 * (LEBS - 1))

    def test_second_copy_is_untouched_until_the_first_is_complete(self):
        states, _ = run(Scenario("AB", NEW, (), False), Bl2("A", True))
        for state in states:
            if state.copies["B"] != (OLD,) * LEBS:
                self.assertEqual(state.copies["A"], (NEW,) * LEBS)

    def test_the_two_orders_are_mirror_images(self):
        for scenario in (s for s in ALL_SCENARIOS if s.order == "AB"):
            mirrored = scenario._replace(order="BA")
            left = {(swap_names(r.state.label), swap_names(r.bl2.preferred), r.bl2.fallback, r.outcome)
                    for r in evaluate([scenario], ALL_BL2)}
            right = {(r.state.label, r.bl2.preferred, r.bl2.fallback, r.outcome)
                     for r in evaluate([mirrored], ALL_BL2)}
            self.assertEqual(left, right)


class BootModelTest(unittest.TestCase):
    def test_golden_outcomes(self):
        old, new = (OLD,) * 4, (NEW,) * 4
        torn, corrupt = (NEW, NEW, OLD, OLD), (NEW, NEW, NEW, BAD)
        a, a_fb, b = Bl2("A", False), Bl2("A", True), Bl2("B", False)
        table = [
            (old, old, a, NEW, "boots-old"),
            (torn, old, a, NEW, "none"),
            (torn, old, a_fb, NEW, "boots-old"),
            (torn, old, b, NEW, "boots-old"),
            (new, old, a, HANG, "hang"),
            (new, old, a_fb, HANG, "hang"),
            (new, old, b, HANG, "boots-old"),
            (corrupt, old, a, NEW, "none"),
            (corrupt, old, a_fb, NEW, "boots-old"),
            (new, new, b, NEW, "boots-new"),
            (torn, torn, a_fb, NEW, "none"),
        ]
        for first, second, bl2, kind, expected in table:
            with self.subTest(first=first, second=second, bl2=bl2, kind=kind):
                self.assertEqual(boot({"A": first, "B": second}, bl2, kind), expected)


class CounterexampleTest(unittest.TestCase):
    def test_one_intact_copy_does_not_ensure_a_boot(self):
        found = {key(r) for r in counterexamples(ALL_SCENARIOS, ALL_BL2)}
        expected = [
            ("AB", NEW, (), False, "write A 2/4", "A", False, "none"),
            ("AB", NEW, (), False, "write B 2/4", "B", False, "none"),
            ("BA", NEW, (), False, "write B 2/4", "B", False, "none"),
            ("BA", NEW, (), False, "write A 2/4", "A", False, "none"),
            ("AB", HANG, (), False, "readback A ok", "A", True, "hang"),
            ("BA", HANG, (), False, "readback B ok", "B", True, "hang"),
            ("AB", NEW, (0,), False, "readback A mismatch", "A", False, "none"),
            ("BA", NEW, (0,), False, "readback B mismatch", "B", False, "none"),
            ("AB", NEW, (1,), False, "readback B mismatch", "B", False, "none"),
            ("AB", HANG, (), True, "reset after first copy", "A", True, "hang"),
        ]
        for item in expected:
            with self.subTest(item=item):
                self.assertIn(item, found)

    def test_fallback_removes_unreadable_copies_but_not_a_hang(self):
        every = counterexamples(ALL_SCENARIOS, ALL_BL2)
        self.assertEqual({mechanism(r) for r in every}, {"hang", "torn-copy", "corrupt-write"})
        with_fallback = counterexamples(ALL_SCENARIOS, FALLBACK_BL2)
        self.assertEqual({mechanism(r) for r in with_fallback}, {"hang"})

    def test_no_universal_safety_for_either_order_gated_or_not(self):
        for order in ("AB", "BA"):
            for gate in (False, True):
                with self.subTest(order=order, gate=gate):
                    scenarios = [s for s in ALL_SCENARIOS if s.order == order and s.gate == gate]
                    self.assertTrue(counterexamples(scenarios, ALL_BL2))

    def test_report_concrete_counterexamples(self):
        first = {}
        for r in counterexamples(ALL_SCENARIOS, ALL_BL2):
            first.setdefault((r.scenario.order, mechanism(r)), r)
        self.assertEqual(sorted(first), [
            ("AB", "corrupt-write"), ("AB", "hang"), ("AB", "torn-copy"),
            ("BA", "corrupt-write"), ("BA", "hang"), ("BA", "torn-copy"),
        ])
        for name in sorted(first):
            print("counterexample:", describe(first[name]))


class ConfirmationTest(unittest.TestCase):
    def test_readback_success_is_not_a_confirmed_boot(self):
        verdicts = {}
        for kind in (NEW, HANG):
            states, status = run(Scenario("AB", kind, (), False), Bl2("A", True))
            self.assertEqual(status, "completed")
            final = states[-1]
            verdicts[kind] = (final.label, final.copies == {"A": (NEW,) * LEBS, "B": (NEW,) * LEBS})
        self.assertEqual(verdicts[NEW], verdicts[HANG])
        self.assertEqual(verdicts[HANG], ("readback B ok", True))
        for bl2 in ALL_BL2:
            with self.subTest(bl2=bl2):
                states, _ = run(Scenario("AB", HANG, (), False), bl2)
                self.assertEqual(boot(states[-1].copies, bl2, HANG), "hang")
                states, _ = run(Scenario("AB", NEW, (), False), bl2)
                self.assertEqual(boot(states[-1].copies, bl2, NEW), "boots-new")

    def test_a_boot_confirms_the_new_copy_only_if_bl2_selected_it(self):
        scenario = Scenario("AB", NEW, (), True)
        states, status = run(scenario, Bl2("A", False))
        self.assertEqual(status, "completed")
        self.assertIn("write B 1/4", [s.label for s in states])
        states, status = run(scenario, Bl2("B", False))
        self.assertEqual(status, "stopped: first copy not confirmed (boots-old)")
        self.assertNotIn("write B 1/4", [s.label for s in states])
        self.assertEqual(states[-1].copies["B"], (OLD,) * LEBS)

    def test_a_gate_does_not_help_when_bl2_selects_a_hanging_copy(self):
        scenario = Scenario("AB", HANG, (), True)
        states, status = run(scenario, Bl2("A", True))
        self.assertEqual(status, "stopped: first copy not confirmed (hang)")
        self.assertEqual(intact_copies(states[-1].copies, HANG), ["B"])
        self.assertEqual(boot(states[-1].copies, Bl2("A", True), HANG), "hang")


class ReadbackMismatchTest(unittest.TestCase):
    def test_mismatch_stops_before_the_next_copy(self):
        states, status = run(Scenario("AB", NEW, (0,), False), Bl2("A", False))
        self.assertEqual(status, "stopped: readback mismatch on A")
        self.assertEqual(states[-1].label, "readback A mismatch")
        self.assertTrue(all(s.copies["B"] == (OLD,) * LEBS for s in states))

    def test_stopping_matters_when_the_fault_persists(self):
        scenario = Scenario("AB", NEW, (0, 1), False)
        self.assertEqual(stuck([scenario], FALLBACK_BL2), [])
        self.assertTrue(stuck([scenario], FALLBACK_BL2, stop_on_mismatch=False))

    def test_stopping_does_not_make_the_stopped_state_bootable(self):
        scenario = Scenario("AB", NEW, (0,), False)
        final = [r for r in evaluate([scenario], ALL_BL2) if r.state.label == "readback A mismatch"]
        outcomes = {(r.bl2.preferred, r.bl2.fallback): r.outcome for r in final}
        self.assertEqual(outcomes, {
            ("A", False): "none", ("A", True): "boots-old",
            ("B", False): "boots-old", ("B", True): "boots-old",
        })


class RestrictedAssumptionTest(unittest.TestCase):
    def test_atomic_copies_with_a_loader_that_boots_are_safe_without_fallback(self):
        scenarios = [s for s in ALL_SCENARIOS if s.new_kind == NEW and s.bad == ()]
        self.assertEqual(stuck(scenarios, ALL_BL2, lebs=1), [])
        self.assertTrue(stuck(scenarios, ALL_BL2, lebs=LEBS))

    def test_atomic_copies_do_not_remove_a_hanging_loader(self):
        scenarios = [s for s in ALL_SCENARIOS if s.new_kind == HANG and s.bad == ()]
        self.assertTrue(counterexamples(scenarios, ALL_BL2, lebs=1))

    def test_known_fallback_with_a_loader_that_boots_is_safe_with_four_lebs(self):
        scenarios = [s for s in ALL_SCENARIOS if s.new_kind == NEW]
        self.assertEqual(stuck(scenarios, FALLBACK_BL2), [])
        self.assertTrue(stuck(scenarios, [m for m in ALL_BL2 if not m.fallback]))

    def test_known_fallback_does_not_cover_a_hanging_loader(self):
        scenarios = [s for s in ALL_SCENARIOS if s.new_kind == HANG]
        self.assertTrue(counterexamples(scenarios, FALLBACK_BL2))

    def test_without_fallback_only_the_preferred_copy_window_is_exposed(self):
        for order in ("AB", "BA"):
            for preferred in "AB":
                with self.subTest(order=order, preferred=preferred):
                    scenario = Scenario(order, NEW, (), False)
                    labels = {r.state.label for r in stuck([scenario], [Bl2(preferred, False)])}
                    self.assertEqual(labels, {f"write {preferred} {k}/4" for k in range(1, LEBS)})


if __name__ == "__main__":
    unittest.main(verbosity=2)
