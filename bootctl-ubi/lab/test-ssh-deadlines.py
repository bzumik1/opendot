import importlib.util
import os
import unittest

_HERE = os.path.dirname(os.path.abspath(__file__))
_MODULE_PATH = os.path.join(_HERE, "ssh-install.py")


def _load():
    spec = importlib.util.spec_from_file_location("ssh_install", _MODULE_PATH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


_module = _load()
deadlines = _module.deadlines
Failure = _module.Failure
reconnects = _module.reconnects
restart_journals = _module.restart_journals

A_TIMEOUT = "LAB SSH timeout slot=a expired=300 late=refused active=b records=unchanged"
A_COMMIT = "LAB SSH commit-timeout slot=a marked=yes expired=900 reserve=refused replay=refused active=b records=unchanged"
B_TIMEOUT = "LAB SSH timeout slot=b expired=300 late=refused active=a records=unchanged"
B_COMMIT = "LAB SSH commit-timeout slot=b marked=yes expired=900 reserve=refused replay=refused active=a records=unchanged"
VALID = [A_TIMEOUT, A_COMMIT, B_TIMEOUT, B_COMMIT]

A_RECONNECT = "LAB SSH reconnect slot=a offline=285 reach=290 confirmed=295 records=unchanged reboot=committed"
B_RECONNECT = "LAB SSH reconnect slot=b offline=285 reach=290 confirmed=295 records=unchanged reboot=committed"
RECONNECTS = [A_RECONNECT, B_RECONNECT]

UNRELATED = [
    "LAB SSH reach trials=2 stale=2 refused=1 wrong_boot=1 lost=1",
    "LAB SSH slot=a interrupted=torn eof=timeout concurrent=busy retry=verified replay=writes-0 confirmed=yes rollback=yes active=b",
    "LAB sshinstall ok installs=2 interrupted=2 eof_timeouts=2 busy=2 replays=2 replay_writes=0 confirmations=2 rollbacks=2 seconds=12",
    "LAB PASSED",
    "ok: 8 SSH control sessions, 4 ordered events",
    "",
    "see LAB SSH timeout note in the log",
]


class Accepts(unittest.TestCase):
    def test_exact_sequence(self):
        self.assertIsNone(deadlines(list(VALID)))

    def test_interleaved_unrelated_lines(self):
        reports = [
            UNRELATED[0], A_TIMEOUT, UNRELATED[3], UNRELATED[5], A_COMMIT,
            UNRELATED[1], B_TIMEOUT, UNRELATED[4], UNRELATED[6], B_COMMIT, UNRELATED[2],
        ]
        self.assertIsNone(deadlines(reports))

    def test_leading_and_trailing_unrelated_lines(self):
        self.assertIsNone(deadlines(UNRELATED + VALID + UNRELATED))

    def test_line_prefixed_before_tag_is_ignored(self):
        self.assertIsNone(deadlines(["ERROR " + A_TIMEOUT] + VALID))


class Rejects(unittest.TestCase):
    def _reject(self, reports):
        with self.assertRaises(Failure):
            deadlines(reports)

    def test_empty(self):
        self._reject([])

    def test_dropped_first(self):
        self._reject([A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_dropped_middle(self):
        self._reject([A_TIMEOUT, B_TIMEOUT, B_COMMIT])

    def test_dropped_last(self):
        self._reject([A_TIMEOUT, A_COMMIT, B_TIMEOUT])

    def test_single_line(self):
        self._reject([A_TIMEOUT])

    def test_duplicate_first(self):
        self._reject([A_TIMEOUT, A_TIMEOUT, A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_duplicate_last(self):
        self._reject([A_TIMEOUT, A_COMMIT, B_TIMEOUT, B_COMMIT, B_COMMIT])

    def test_duplicate_whole_sequence(self):
        self._reject(VALID + VALID)

    def test_reordered_within_slot(self):
        self._reject([A_COMMIT, A_TIMEOUT, B_TIMEOUT, B_COMMIT])

    def test_reordered_slots(self):
        self._reject([B_TIMEOUT, B_COMMIT, A_TIMEOUT, A_COMMIT])

    def test_reordered_swapped_timeouts(self):
        self._reject([B_TIMEOUT, A_COMMIT, A_TIMEOUT, B_COMMIT])

    def test_wrong_timeout_expired(self):
        self._reject([A_TIMEOUT.replace("expired=300", "expired=301"), A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_wrong_timeout_late(self):
        self._reject([A_TIMEOUT.replace("late=refused", "late=allowed"), A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_wrong_timeout_records(self):
        self._reject([A_TIMEOUT.replace("records=unchanged", "records=changed"), A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_wrong_timeout_active(self):
        self._reject([A_TIMEOUT.replace("active=b", "active=a"), A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_wrong_timeout_slot(self):
        self._reject([A_TIMEOUT.replace("slot=a", "slot=b"), A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_wrong_commit_marked(self):
        self._reject([A_TIMEOUT, A_COMMIT.replace("marked=yes", "marked=no"), B_TIMEOUT, B_COMMIT])

    def test_wrong_commit_reserve(self):
        self._reject([A_TIMEOUT, A_COMMIT.replace("reserve=refused", "reserve=allowed"), B_TIMEOUT, B_COMMIT])

    def test_wrong_commit_replay(self):
        self._reject([A_TIMEOUT, A_COMMIT.replace("replay=refused", "replay=allowed"), B_TIMEOUT, B_COMMIT])

    def test_wrong_commit_expired(self):
        self._reject([A_TIMEOUT, A_COMMIT.replace("expired=900", "expired=901"), B_TIMEOUT, B_COMMIT])

    def test_extra_bare_prefix_line(self):
        self._reject([A_TIMEOUT, A_COMMIT, "LAB SSH timeout", B_TIMEOUT, B_COMMIT])

    def test_extra_tracked_garbage_line(self):
        self._reject([A_TIMEOUT, A_COMMIT, B_TIMEOUT, B_COMMIT, "LAB SSH commit-timeout garbage"])

    def test_extra_token_in_tag(self):
        self._reject(["LAB SSH timeout EXTRA slot=a expired=300 late=refused active=b records=unchanged", A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_truncated_line(self):
        self._reject([A_TIMEOUT.rsplit(" ", 1)[0], A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_trailing_space(self):
        self._reject([A_TIMEOUT + " ", A_COMMIT, B_TIMEOUT, B_COMMIT])

    def test_required_line_present_only_with_prefix(self):
        self._reject(["ERROR " + A_TIMEOUT, A_COMMIT, B_TIMEOUT, B_COMMIT])


class AcceptsReconnect(unittest.TestCase):
    def test_exact_sequence(self):
        self.assertIsNone(reconnects(list(RECONNECTS)))

    def test_interleaved_unrelated_lines(self):
        reports = [
            UNRELATED[0], A_TIMEOUT, A_RECONNECT, UNRELATED[5], A_COMMIT,
            UNRELATED[1], B_TIMEOUT, B_RECONNECT, UNRELATED[4], B_COMMIT, UNRELATED[2],
        ]
        self.assertIsNone(reconnects(reports))

    def test_leading_and_trailing_unrelated_lines(self):
        self.assertIsNone(reconnects(UNRELATED + RECONNECTS + UNRELATED))

    def test_line_prefixed_before_tag_is_ignored(self):
        self.assertIsNone(reconnects(["ERROR " + A_RECONNECT] + RECONNECTS))


class RejectsReconnect(unittest.TestCase):
    def _reject(self, reports):
        with self.assertRaises(Failure):
            reconnects(reports)

    def test_empty(self):
        self._reject([])

    def test_dropped_first(self):
        self._reject([B_RECONNECT])

    def test_dropped_last(self):
        self._reject([A_RECONNECT])

    def test_duplicate_first(self):
        self._reject([A_RECONNECT, A_RECONNECT, B_RECONNECT])

    def test_duplicate_whole_sequence(self):
        self._reject(RECONNECTS + RECONNECTS)

    def test_reordered_slots(self):
        self._reject([B_RECONNECT, A_RECONNECT])

    def test_wrong_offline(self):
        self._reject([A_RECONNECT.replace("offline=285", "offline=286"), B_RECONNECT])

    def test_wrong_reach(self):
        self._reject([A_RECONNECT.replace("reach=290", "reach=291"), B_RECONNECT])

    def test_wrong_confirmed(self):
        self._reject([A_RECONNECT.replace("confirmed=295", "confirmed=296"), B_RECONNECT])

    def test_wrong_records(self):
        self._reject([A_RECONNECT.replace("records=unchanged", "records=changed"), B_RECONNECT])

    def test_wrong_reboot(self):
        self._reject([A_RECONNECT.replace("reboot=committed", "reboot=pending"), B_RECONNECT])

    def test_wrong_slot(self):
        self._reject([A_RECONNECT.replace("slot=a", "slot=b"), B_RECONNECT])

    def test_extra_bare_prefix_line(self):
        self._reject([A_RECONNECT, "LAB SSH reconnect", B_RECONNECT])

    def test_extra_token_in_tag(self):
        self._reject(["LAB SSH reconnect EXTRA slot=a offline=285 reach=290 confirmed=295 records=unchanged reboot=committed", B_RECONNECT])

    def test_extra_tracked_garbage_line(self):
        self._reject(RECONNECTS + ["LAB SSH reconnect garbage"])

    def test_truncated_line(self):
        self._reject([A_RECONNECT.rsplit(" ", 1)[0], B_RECONNECT])

    def test_trailing_space(self):
        self._reject([A_RECONNECT + " ", B_RECONNECT])

    def test_required_line_present_only_with_prefix(self):
        self._reject(["ERROR " + A_RECONNECT, B_RECONNECT])


KEY = "ab" * 32
BUILDS = {
    "1.0": ("11" * 32, 131072, "22" * 32),
    "1.1": ("33" * 32, 131072, "44" * 32),
}
IDENTITIES = {version: f"{fit} {size} {system}" for version, (fit, size, system) in BUILDS.items()}
OTHER = {"1.0": "1.1", "1.1": "1.0"}
REGISTRY = (
    "opendot-ota-registry 2\n"
    f"device one {KEY} simulation:/lab/one.sock 1.1 1.0,1.1\n"
    + "".join(f"build {version} 70001 {fit} {size} {system}\n" for version, (fit, size, system) in BUILDS.items())
).encode()


def journal_job(device, request, op, version, source, identity=None):
    line = f"job {device} {request:032x} {op} {version} 4 {source or '-'} sent {KEY} {identity or IDENTITIES[version]}"
    if source:
        line += f" {IDENTITIES[source]}"
    return line + "\n"


def journal(*jobs):
    return ("opendot-ota-journal 3\nprevious one 1.0\n" + "".join(jobs) + f"done two {9:032x} install 1.1 -\n").encode()


class RestartJournals(unittest.TestCase):
    CASES = (("install", "1.1", "1.0"), ("rollback", "1.0", "1.1"), ("install", "1.1", None), ("rollback", "1.0", None))

    def test_only_the_target_of_the_open_job_changes(self):
        for op, version, source in self.CASES:
            for others in ((), (journal_job("two", 5, "install", "1.0", "1.1"),)):
                named, rebound = restart_journals(journal(journal_job("one", 3, op, version, source), *others), REGISTRY)
                other = OTHER[version]
                self.assertEqual(named, journal(journal_job("one", 3, op, other, source, IDENTITIES[version]), *others))
                self.assertEqual(rebound, journal(journal_job("one", 3, op, other, source), *others))

    def test_exactly_one_open_job_of_the_device_is_required(self):
        line = journal_job("one", 3, "install", "1.1", "1.0")
        for damaged in (
            journal(),
            journal(journal_job("two", 5, "install", "1.1", None)),
            journal(line.replace(KEY, KEY[:-2])),
            journal(line.replace(" sent ", " sent sent ")),
            journal(line.replace(" 4 ", " x ")),
            journal(line.rstrip("\n").rsplit(" ", 1)[0] + "\n"),
        ):
            with self.assertRaises(Failure):
                restart_journals(damaged, REGISTRY)


if __name__ == "__main__":
    unittest.main()
