#!/usr/bin/env python3
import array
import atexit
import hashlib
import os
import re
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import wave

TOOLS = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(TOOLS, "speaker-first-test.sh")
GENERATOR = os.path.join(TOOLS, "speaker-test-wav.py")


def slurp(path, mode="r"):
    with open(path, mode) as handle:
        return handle.read()


def default_signals():
    for number in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM):
        signal.signal(number, signal.SIG_DFL)


def find_shell():
    busybox = shutil.which("busybox")
    if busybox:
        return [busybox, "ash", "-c", 'cat() { "$FAKE_BIN/cat" "$@"; }; . "$0"']
    for name in ("dash", "sh"):
        path = shutil.which(name)
        if path:
            return [path]
    raise RuntimeError("no shell found")


SHELL = find_shell()
REAL_CAT = shutil.which("cat")
_GOLDEN = []


def golden():
    if not _GOLDEN:
        base = tempfile.mkdtemp(prefix="speaker-golden-")
        atexit.register(shutil.rmtree, base, True)
        out = os.path.join(base, "out")
        proc = subprocess.run([sys.executable, "-I", GENERATOR, out], capture_output=True,
                              text=True, check=True)
        _GOLDEN.append((out, proc.stdout))
    return _GOLDEN[0]


def pinned_in_script():
    text = slurp(SCRIPT)
    match = re.search(r"pinned_sums\(\) \{\n\tcat <<'EOF'\n(.*?)\nEOF\n", text, re.S)
    return match.group(1) + "\n"

FAKE_CAT = """#!/bin/sh
if [ -n "$FAKE_LOST_READS" ] && [ "${1##*/}" = speaker_pvdd_mv ]; then
	read -r reads 2>/dev/null < "$FAKE_STATE/reads" || reads=0
	reads=$((reads + 1))
	echo "$reads" > "$FAKE_STATE/reads"
	if [ "$reads" -ge "${FAKE_LOST_READS%%-*}" ] && [ "$reads" -le "${FAKE_LOST_READS#*-}" ]; then
		echo "cat: read error: Input/output error" >&2
		exit 1
	fi
fi
if [ -d "$1" ] && [ -e "$1/.enodata" ]; then
	if [ "$FAKE_CAT_STYLE" = coreutils ]; then
		echo "cat: $1: No data available" >&2
	else
		echo "cat: read error: No data available" >&2
	fi
	exit 1
fi
exec %s "$@"
""" % REAL_CAT

FAKE_AMIXER = r"""#!/bin/sh
S=$FAKE_STATE
if [ "$1" = -q ]; then
	shift
fi
shift 2
cmd=$1
name=${2#iface=MIXER,name=}
val=$3
f=$S/mixer/$name
[ -f "$f" ] || exit 1
case $cmd in
cget)
	echo "numid=1,iface=MIXER,name='$name'"
	echo "  ; type=INTEGER,access=rw---R--,values=1,min=0,max=127,step=0"
	echo "  : values=$(cat "$f")"
	echo "  | dBscale-min=-63.50dB,step=0.50dB,mute=0"
	;;
cset)
	echo "amixer-cset $name=$val silence=$(cat "$FAKE_AMP/speaker_silence" 2>/dev/null)" >> "$S/log"
	if [ ! -e "$S/ro/$name" ]; then
		echo "$val" > "$f"
	fi
	if [ -n "$FAKE_SWAP" ] && [ "$name" = "O05 I41 Switch" ] && [ "$val" = on ]; then
		echo tampered >> "$FAKE_SWAP"
	fi
	if [ -n "$FAKE_FAULT_ON_STOP" ] && [ "$name" = "Digital Volume" ] && [ "$val" = 0 ]; then
		echo 1 > "$FAKE_AMP/speaker_fault"
	fi
	;;
*)
	exit 1
	;;
esac
"""

FAKE_APLAY = r"""#!/bin/sh
S=$FAKE_STATE
A=$FAKE_AMP
echo "aplay-start $$ $*" >> "$S/log"
finish() {
	if [ -z "$FAKE_KEEP_ON" ]; then
		rm -rf "$A/speaker_pvdd_mv"
		mkdir "$A/speaker_pvdd_mv"
		if [ -z "$FAKE_END_UNKNOWN" ]; then
			: > "$A/speaker_pvdd_mv/.enodata"
		fi
	fi
}
trap 'echo "aplay-term $$ silence=$(cat "$A/speaker_silence")" >> "$S/log"; finish; exit 143' TERM
rm -rf "$A/speaker_pvdd_mv"
echo 12000 > "$A/speaker_pvdd_mv"
echo 4000 > "$A/speaker_vbat_mv"
echo 40000 > "$A/speaker_temp_mc"
tick=0
while [ "$tick" -lt "${FAKE_DUR:-20}" ]; do
	if [ -f "$S/plan" ]; then
		while read -r t n v; do
			if [ "$t" = "$tick" ]; then
				if [ "$v" = REMOVE ]; then
					rm -rf "$A/$n"
					mkdir "$A/$n"
					: > "$A/$n/.enodata"
				else
					rm -rf "$A/$n"
					echo "$v" > "$A/$n"
				fi
			fi
		done < "$S/plan"
	fi
	sleep 0.1 &
	wait $!
	tick=$((tick + 1))
done
finish
exit "${FAKE_RC:-0}"
"""


class Result:
    def __init__(self, rc, out, err, log, elapsed):
        self.rc = rc
        self.out = out
        self.err = err
        self.log = log
        self.elapsed = elapsed

    def aplay_starts(self):
        return [line.split()[1] for line in self.log if line.startswith("aplay-start ")]

    def aplay_terms(self):
        return [line for line in self.log if line.startswith("aplay-term ")]

    def csets(self):
        return [line for line in self.log if line.startswith("amixer-cset ")]


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="speaker-first-test-")
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.root = os.path.join(self.tmp, "root")
        self.state = os.path.join(self.tmp, "state")
        self.bin = os.path.join(self.tmp, "bin")
        self.media = os.path.join(self.tmp, "media")
        self.amp = os.path.join(self.root, "sys/bus/i2c/devices/2-0038")
        for path in (self.state, self.bin, self.media, self.amp,
                     os.path.join(self.state, "mixer"), os.path.join(self.state, "ro"),
                     os.path.join(self.root, "proc/device-tree/sound")):
            os.makedirs(path)
        self.put(os.path.join(self.root, "proc/device-tree/sound/opendot,playback-enabled"), "")
        self.put(os.path.join(self.amp, "speaker_fault"), "0\n")
        self.put(os.path.join(self.amp, "speaker_silence"), "0\n")
        self.put(os.path.join(self.amp, "speaker_vbat_mv"), "4000\n")
        self.put(os.path.join(self.amp, "speaker_temp_mc"), "40000\n")
        self.make_off()
        for pcm in ("pcm0p", "pcm0c", "pcm1p"):
            self.put(os.path.join(self.root, "proc/asound/card0", pcm, "sub0/status"), "closed\n")
        for name, value in (("Digital Volume", "20"), ("Speaker Volume", "0"),
                            ("Safe Mode Switch", "on"), ("Ramp Up Switch", "on"),
                            ("Ramp Down Switch", "on"), ("O04 I40 Switch", "off"),
                            ("O05 I41 Switch", "off")):
            self.put(os.path.join(self.state, "mixer", name), value + "\n")
        self.put(os.path.join(self.bin, "amixer"), FAKE_AMIXER, 0o755)
        self.put(os.path.join(self.bin, "aplay"), FAKE_APLAY, 0o755)
        self.put(os.path.join(self.bin, "cat"), FAKE_CAT, 0o755)
        self.audio = os.path.join(self.media, "tone-36.wav")
        shutil.copy(os.path.join(golden()[0], "tone-36.wav"), self.audio)
        self.decoy = subprocess.Popen(["sleep", "120"])
        self.addCleanup(self.kill_proc, self.decoy)

    @staticmethod
    def kill_proc(proc):
        proc.kill()
        proc.wait()

    def put(self, path, content, mode=None):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as handle:
            handle.write(content)
        if mode:
            os.chmod(path, mode)

    def make_off(self, marked=True):
        path = self.amp_file("speaker_pvdd_mv")
        if os.path.isdir(path):
            shutil.rmtree(path)
        elif os.path.exists(path):
            os.remove(path)
        os.mkdir(path)
        if marked:
            self.put(os.path.join(path, ".enodata"), "")

    def amp_file(self, name):
        return os.path.join(self.amp, name)

    def mixer(self, name, value):
        self.put(os.path.join(self.state, "mixer", name), value + "\n")

    def plan(self, *lines):
        self.put(os.path.join(self.state, "plan"), "".join(line + "\n" for line in lines))

    def env(self, **extra):
        env = dict(os.environ)
        env["ROOT"] = self.root
        env["PATH"] = self.bin + os.pathsep + env["PATH"]
        env["FAKE_BIN"] = self.bin
        env["FAKE_STATE"] = self.state
        env["FAKE_AMP"] = self.amp
        env.update(extra)
        return env

    def read_log(self):
        path = os.path.join(self.state, "log")
        if not os.path.exists(path):
            return []
        return slurp(path).splitlines()

    def start(self, args, **extra):
        return subprocess.Popen(SHELL + [SCRIPT] + list(args), env=self.env(**extra),
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True, preexec_fn=default_signals)

    def finish(self, proc, began):
        out, err = proc.communicate(timeout=40)
        return Result(proc.returncode, out, err, self.read_log(), time.time() - began)

    def run_script(self, *args, **extra):
        began = time.time()
        return self.finish(self.start(args, **extra), began)

    def play(self, volume="10", **extra):
        return self.run_script("play", volume, self.audio, **extra)

    def silence_value(self):
        path = self.amp_file("speaker_silence")
        if not os.path.isfile(path):
            return ""
        return slurp(path).strip()

    def assert_refused(self, result):
        self.assertEqual(result.rc, 1, result.err)
        self.assertEqual(len([l for l in result.err.splitlines() if l.strip()]), 1, result.err)
        self.assertEqual(result.out, "")
        self.assertEqual(result.log, [])
        self.assertNotEqual(self.silence_value(), "1")

    def assert_emergency(self, result, reason, killed):
        self.assertEqual(result.rc, 2, result.out + result.err)
        self.assertIn("STOP: ", result.out)
        self.assertNotIn("UNPLUG", result.out)
        self.assertRegex(result.out, reason)
        self.assertEqual(self.silence_value(), "1")
        starts = result.aplay_starts()
        terms = result.aplay_terms()
        if killed:
            self.assertEqual(len(starts), 1)
            self.assertEqual(len(terms), 1, result.log)
            match = re.match(r"aplay-term (\d+) silence=1$", terms[0])
            self.assertIsNotNone(match, "silence write must precede the kill: %s" % terms)
            self.assertEqual(match.group(1), starts[0])
            after = result.log[result.log.index(terms[0]) + 1:]
            self.assertTrue(after)
            for line in after:
                if line.startswith("amixer-cset "):
                    self.assertIn("silence=1", line)
            self.assertIn("amixer-cset Digital Volume=0 silence=1", after)
            self.assertIn("amixer-cset O04 I40 Switch=off silence=1", after)
            self.assertIn("amixer-cset O05 I41 Switch=off silence=1", after)
        else:
            self.assertEqual(terms, [])
        self.assertIsNone(self.decoy.poll())


class CheckTests(Fixture):
    def test_check_ok(self):
        result = self.run_script("check")
        self.assertEqual((result.rc, result.out), (0, "check ok\n"), result.err)
        self.assertEqual(result.log, [])

    def test_safe_mode_one_is_accepted(self):
        self.mixer("Safe Mode Switch", "1")
        self.assertEqual(self.run_script("check").rc, 0)

    def test_unknown_command_and_arity(self):
        self.assertEqual(self.run_script("bogus").rc, 1)
        self.assertEqual(self.run_script().rc, 1)
        self.assertEqual(self.run_script("check", "x").rc, 1)
        self.assertEqual(self.run_script("play", "5").rc, 1)

    def refuse_case(self, mutate):
        mutate()
        self.assert_refused(self.run_script("check"))

    def test_refuse_playback_flag_missing(self):
        self.refuse_case(lambda: os.remove(os.path.join(
            self.root, "proc/device-tree/sound/opendot,playback-enabled")))

    def test_refuse_amplifier_directory_missing(self):
        self.refuse_case(lambda: shutil.rmtree(self.amp))

    def test_refuse_each_attribute_missing(self):
        for name in ("speaker_fault", "speaker_silence", "speaker_pvdd_mv",
                     "speaker_vbat_mv", "speaker_temp_mc"):
            with self.subTest(name=name):
                path = self.amp_file(name)
                saved = os.path.join(self.tmp, "saved-" + name)
                os.rename(path, saved)
                self.assert_refused(self.run_script("check"))
                os.rename(saved, path)

    def test_refuse_fault_set(self):
        self.refuse_case(lambda: self.put(self.amp_file("speaker_fault"), "1\n"))

    def test_refuse_fault_unreadable(self):
        def mutate():
            os.remove(self.amp_file("speaker_fault"))
            os.mkdir(self.amp_file("speaker_fault"))
        self.refuse_case(mutate)

    def test_refuse_pvdd_readable(self):
        def mutate():
            shutil.rmtree(self.amp_file("speaker_pvdd_mv"))
            self.put(self.amp_file("speaker_pvdd_mv"), "12000\n")
        self.refuse_case(mutate)

    def test_refuse_pvdd_unknown_error(self):
        self.make_off(marked=False)
        result = self.run_script("check")
        self.assert_refused(result)
        self.assertIn("ENODATA", result.err)
        self.assertIn("Is a directory", result.err)

    def test_check_accepts_both_enodata_wordings(self):
        for style in ("busybox", "coreutils"):
            with self.subTest(style=style):
                result = self.run_script("check", FAKE_CAT_STYLE=style)
                self.assertEqual((result.rc, result.out), (0, "check ok\n"), result.err)

    def test_refuse_pcm_not_closed(self):
        self.refuse_case(lambda: self.put(os.path.join(
            self.root, "proc/asound/card0/pcm1p/sub0/status"), "RUNNING\n"))

    def test_refuse_pcm_status_missing(self):
        self.refuse_case(lambda: shutil.rmtree(os.path.join(self.root, "proc/asound")))

    def test_refuse_mixer_values(self):
        cases = (("Digital Volume", "68"), ("Digital Volume", "20,68"), ("Digital Volume", "x"),
                 ("Speaker Volume", "2"), ("Safe Mode Switch", "off"),
                 ("Ramp Up Switch", "off"), ("Ramp Down Switch", "off"))
        for name, value in cases:
            with self.subTest(name=name, value=value):
                old = slurp(os.path.join(self.state, "mixer", name))
                self.mixer(name, value)
                self.assert_refused(self.run_script("check"))
                self.put(os.path.join(self.state, "mixer", name), old)

    def test_refuse_mixer_control_missing(self):
        for name in ("Digital Volume", "Speaker Volume", "Safe Mode Switch",
                     "Ramp Up Switch", "Ramp Down Switch"):
            with self.subTest(name=name):
                path = os.path.join(self.state, "mixer", name)
                saved = os.path.join(self.tmp, "saved-mixer")
                os.rename(path, saved)
                self.assert_refused(self.run_script("check"))
                os.rename(saved, path)


class PlayTests(Fixture):
    def test_success(self):
        self.plan("5 speaker_pvdd_mv 12500", "6 speaker_vbat_mv 4100", "7 speaker_temp_mc 41000")
        result = self.play("10", FAKE_DUR="25")
        self.assertEqual(result.rc, 0, result.out + result.err)
        self.assertRegex(result.out.strip().splitlines()[-1],
                         r"^played %s volume 10 pvdd 12000\.\.12500 vbat 4000\.\.4100 "
                         r"temp 40000\.\.41000 fault 0$" % re.escape(self.audio))
        self.assertEqual(self.silence_value(), "0")
        self.assertEqual(result.aplay_terms(), [])
        self.assertEqual(len(result.aplay_starts()), 1)
        self.assertIn("-q -D hw:0,1 " + self.audio, [l for l in result.log if "aplay-start" in l][0])
        sets = result.csets()
        self.assertEqual(sets[0].split(" silence")[0], "amixer-cset Digital Volume=10")
        self.assertEqual(sets[1].split(" silence")[0], "amixer-cset Speaker Volume=0")
        self.assertEqual([s.split(" silence")[0] for s in sets[2:4]],
                         ["amixer-cset O04 I40 Switch=on", "amixer-cset O05 I41 Switch=on"])
        self.assertEqual([s.split(" silence")[0] for s in sets[-3:]],
                         ["amixer-cset O04 I40 Switch=off", "amixer-cset O05 I41 Switch=off",
                          "amixer-cset Digital Volume=0"])
        self.assertTrue(os.path.isdir(self.amp_file("speaker_pvdd_mv")))

    def test_volume_bounds_accepted(self):
        for volume in ("0", "67"):
            with self.subTest(volume=volume):
                result = self.play(volume, FAKE_DUR="12")
                self.assertEqual(result.rc, 0, result.out + result.err)
                self.assertIn("volume %s " % volume, result.out)

    def test_refuse_bad_volume(self):
        for volume in ("68", "-1", "", "abc", "6x", "07", "1.5", "100", "99999999999999999999"):
            with self.subTest(volume=volume):
                self.assert_refused(self.play(volume))

    def test_refuse_modified_file(self):
        with open(self.audio, "ab") as handle:
            handle.write(b"x")
        self.assert_refused(self.play())

    def test_refuse_renamed_file(self):
        other = os.path.join(self.media, "tone-48.wav")
        os.rename(self.audio, other)
        self.assert_refused(self.run_script("play", "10", other))

    def test_refuse_unknown_name(self):
        other = os.path.join(self.media, "mine.wav")
        shutil.copy(self.audio, other)
        self.assert_refused(self.run_script("play", "10", other))

    def test_refuse_self_made_sums(self):
        with open(self.audio, "ab") as handle:
            handle.write(b"x")
        digest = hashlib.sha256(slurp(self.audio, "rb")).hexdigest()
        self.put(os.path.join(self.media, "SHA256SUMS"), "%s  tone-36.wav\n" % digest)
        self.assert_refused(self.play())

    def test_pinned_file_needs_no_sums_and_any_directory(self):
        self.assertFalse(os.path.exists(os.path.join(self.media, "SHA256SUMS")))
        result = self.play(FAKE_DUR="12")
        self.assertEqual(result.rc, 0, result.out + result.err)

    def test_file_swapped_before_start(self):
        result = self.play(FAKE_DUR="12", FAKE_SWAP=self.audio)
        self.assert_emergency(result, r"changed after verification", False)
        self.assertEqual(result.aplay_starts(), [])

    def test_refuse_missing_file(self):
        os.remove(self.audio)
        self.assert_refused(self.play())

    def test_play_runs_check_first(self):
        self.put(self.amp_file("speaker_fault"), "1\n")
        self.assert_refused(self.play())

    def test_fault_mid_stream(self):
        self.plan("6 speaker_fault 1")
        result = self.play(FAKE_DUR="40")
        self.assert_emergency(result, r"speaker_fault reads 1", True)

    def test_fault_unreadable_mid_stream(self):
        self.plan("6 speaker_fault REMOVE")
        result = self.play(FAKE_DUR="40")
        self.assert_emergency(result, r"speaker_fault", True)

    def test_pvdd_out_of_range(self):
        for value in ("3999", "18001", "abc", ""):
            with self.subTest(value=value):
                self.plan("8 speaker_pvdd_mv " + value)
                result = self.play(FAKE_DUR="40")
                self.assert_emergency(result, r"PVDD", True)
                self.setUp()

    def test_vbat_out_of_range(self):
        for value in ("2999", "5501"):
            with self.subTest(value=value):
                self.plan("8 speaker_vbat_mv " + value)
                result = self.play(FAKE_DUR="40")
                self.assert_emergency(result, r"VBAT", True)
                self.setUp()

    def test_temperature_out_of_range(self):
        for value in ("70000", "90000"):
            with self.subTest(value=value):
                self.plan("8 speaker_temp_mc " + value)
                result = self.play(FAKE_DUR="40")
                self.assert_emergency(result, r"temperature", True)
                self.setUp()

    def test_range_edges_accepted(self):
        self.plan("5 speaker_pvdd_mv 4000", "10 speaker_pvdd_mv 18000", "15 speaker_vbat_mv 3000",
                  "20 speaker_vbat_mv 5500", "25 speaker_temp_mc 69999")
        result = self.play(FAKE_DUR="35")
        self.assertEqual(result.rc, 0, result.out + result.err)
        self.assertIn("pvdd 4000..18000 vbat 3000..5500 temp 40000..69999 fault 0", result.out)

    def test_bad_adc_values_in_settling_polls_are_ignored(self):
        self.plan("0 speaker_pvdd_mv 99999", "0 speaker_vbat_mv 0", "0 speaker_temp_mc 999999",
                  "2 speaker_pvdd_mv 12000", "2 speaker_vbat_mv 4000", "2 speaker_temp_mc 40000")
        result = self.play(FAKE_DUR="25")
        self.assertEqual(result.rc, 0, result.out + result.err)
        self.assertIn("pvdd 12000..12000 vbat 4000..4000 temp 40000..40000 fault 0", result.out)

    def test_short_read_failures_are_tolerated(self):
        result = self.play(FAKE_DUR="25", FAKE_LOST_READS="8-12")
        self.assertEqual(result.rc, 0, result.out + result.err)
        self.assertGreater(int(slurp(os.path.join(self.state, "reads"))), 13)

    def test_one_read_failure_too_many_stops(self):
        result = self.play(FAKE_DUR="60", FAKE_LOST_READS="8-13")
        self.assert_emergency(result, r"measurement reads failed 6 times in a row", True)

    def test_long_read_failures_stop(self):
        self.plan("6 speaker_pvdd_mv REMOVE")
        result = self.play(FAKE_DUR="60")
        self.assert_emergency(result, r"measurement reads failed", True)

    def test_no_measurement_at_all(self):
        self.plan("0 speaker_pvdd_mv REMOVE")
        result = self.play(FAKE_DUR="12")
        self.assert_emergency(result, r"no valid measurement", False)

    def test_aplay_failing(self):
        result = self.play(FAKE_DUR="10", FAKE_RC="1")
        self.assert_emergency(result, r"aplay exited with status 1", False)

    def test_aplay_missing(self):
        os.remove(os.path.join(self.bin, "aplay"))
        result = self.play()
        self.assert_emergency(result, r"aplay exited with status 127", False)

    def test_aplay_hanging(self):
        result = self.play(FAKE_DUR="2000")
        self.assert_emergency(result, r"longer than 8 s", True)
        self.assertGreater(result.elapsed, 7.5)
        self.assertLess(result.elapsed, 14)

    def test_signals_mid_stream(self):
        for name in ("TERM", "INT", "HUP"):
            with self.subTest(signal=name):
                began = time.time()
                proc = self.start(("play", "10", self.audio), FAKE_DUR="2000")
                time.sleep(1.0)
                proc.send_signal(getattr(signal, "SIG" + name))
                result = self.finish(proc, began)
                self.assert_emergency(result, r"interrupted by " + name, True)
                self.assertLess(result.elapsed, 6)
                self.setUp()

    def test_amplifier_stays_on_after_playback(self):
        result = self.play(FAKE_DUR="15", FAKE_KEEP_ON="1")
        self.assert_emergency(result, r"amplifier still on", False)

    def test_amplifier_state_unknown_after_playback(self):
        result = self.play(FAKE_DUR="15", FAKE_END_UNKNOWN="1")
        self.assert_emergency(result, r"amplifier state unknown .*Is a directory", False)
        self.assertNotIn("still on", result.out)

    def test_enodata_wordings_after_playback(self):
        for style in ("busybox", "coreutils"):
            with self.subTest(style=style):
                result = self.play(FAKE_DUR="12", FAKE_CAT_STYLE=style)
                self.assertEqual(result.rc, 0, result.out + result.err)
                self.setUp()

    def test_fault_after_playback(self):
        result = self.play(FAKE_DUR="15", FAKE_FAULT_ON_STOP="1")
        self.assert_emergency(result, r"speaker_fault reads 1 after playback", False)

    def test_volume_readback_mismatch(self):
        self.put(os.path.join(self.state, "ro", "Digital Volume"), "")
        result = self.play("10")
        self.assert_emergency(result, r"Digital Volume reads", False)
        self.assertEqual(result.aplay_starts(), [])

    def test_script_never_kills_by_name(self):
        text = slurp(SCRIPT)
        for word in ("killall", "pkill", "pidof"):
            self.assertNotIn(word, text)


class SilenceTests(Fixture):
    def test_silence_reports_fault(self):
        self.put(self.amp_file("speaker_fault"), "1\n")
        result = self.run_script("silence")
        self.assertEqual(result.rc, 0, result.err)
        self.assertEqual(result.out.strip(), "silence written, speaker_fault reads 1")
        self.assertEqual(self.silence_value(), "1")

    def test_silence_fault_not_set(self):
        result = self.run_script("silence")
        self.assertEqual(result.rc, 0)
        self.assertIn("reads 0 (expected 1)", result.out)

    def test_silence_write_fails(self):
        os.remove(self.amp_file("speaker_silence"))
        os.mkdir(self.amp_file("speaker_silence"))
        result = self.run_script("silence")
        self.assertEqual(result.rc, 1)
        self.assertIn("UNPLUG THE ECHO NOW", result.out)

    def test_emergency_with_failed_silence_says_unplug(self):
        os.remove(self.amp_file("speaker_silence"))
        os.mkdir(self.amp_file("speaker_silence"))
        self.plan("6 speaker_fault 1")
        result = self.play(FAKE_DUR="60")
        self.assertEqual(result.rc, 2, result.out + result.err)
        self.assertIn("STOP: speaker_fault reads 1", result.out)
        self.assertIn("UNPLUG THE ECHO NOW", result.out)
        self.assertEqual(len(result.aplay_terms()), 1)

    def test_bus_error_from_the_first_poll_stops(self):
        result = self.play(FAKE_DUR="60", FAKE_LOST_READS="2-999")
        self.assert_emergency(result, r"measurement reads failed 6 times in a row", True)


def read_wav(path):
    with wave.open(path, "rb") as handle:
        params = handle.getparams()
        raw = handle.readframes(params.nframes)
    samples = array.array("h")
    samples.frombytes(raw)
    if sys.byteorder == "big":
        samples.byteswap()
    return params, samples[0::2], samples[1::2]


class WavTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.mkdtemp(prefix="speaker-wav-")
        cls.out = os.path.join(cls.tmp, "out")
        cls.gen = subprocess.run([sys.executable, "-I", GENERATOR, cls.out],
                                 capture_output=True, text=True, check=True)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, True)

    def path(self, name):
        return os.path.join(self.out, name)

    def test_files_and_header(self):
        self.assertEqual(sorted(os.listdir(self.out)),
                         ["SHA256SUMS", "left-36.wav", "right-36.wav", "silence.wav",
                          "tone-36.wav", "tone-48.wav"])
        for name, frames in (("silence.wav", 480000), ("tone-48.wav", 288000),
                             ("tone-36.wav", 288000), ("left-36.wav", 288000),
                             ("right-36.wav", 288000)):
            with self.subTest(name=name):
                data = slurp(self.path(name), "rb")
                size = frames * 4
                self.assertEqual(len(data), 44 + size)
                self.assertEqual(data[:44], b"RIFF" + struct.pack("<I", 36 + size) + b"WAVE"
                                 + b"fmt " + struct.pack("<IHHIIHH", 16, 1, 2, 96000, 384000, 4, 16)
                                 + b"data" + struct.pack("<I", size))
                params = read_wav(self.path(name))[0]
                self.assertEqual((params.nchannels, params.sampwidth, params.framerate,
                                  params.nframes), (2, 2, 96000, frames))

    def test_silence_is_zero(self):
        _, left, right = read_wav(self.path("silence.wav"))
        self.assertFalse(any(left) or any(right))

    def test_exact_peaks(self):
        for name, db in (("tone-48.wav", -48), ("tone-36.wav", -36)):
            with self.subTest(name=name):
                expected = round(32768 * 10 ** (db / 20))
                _, left, right = read_wav(self.path(name))
                self.assertEqual(max(left), expected)
                self.assertEqual(min(left), -expected)
                self.assertEqual(list(left), list(right))
                self.assertLessEqual(max(abs(x) for x in left), expected)
        self.assertEqual(round(32768 * 10 ** (-48 / 20)), 130)
        self.assertEqual(round(32768 * 10 ** (-36 / 20)), 519)

    def test_zero_lead_tail_and_fades(self):
        for name in ("tone-48.wav", "tone-36.wav", "left-36.wav", "right-36.wav"):
            with self.subTest(name=name):
                _, left, right = read_wav(self.path(name))
                tone = left if name != "right-36.wav" else right
                self.assertFalse(any(tone[:48000]))
                self.assertFalse(any(tone[-48000:]))
                self.assertEqual(tone[48000], 0)
                body = tone[48000:240000]
                self.assertTrue(any(body))
                self.assertLess(max(abs(x) for x in body[:480]), max(abs(x) for x in body) // 2)
                self.assertLess(max(abs(x) for x in body[-480:]), max(abs(x) for x in body) // 2)
                self.assertEqual(max(abs(x) for x in body[10000:100000]),
                                 max(abs(x) for x in body))

    def test_silent_channel_is_all_zero(self):
        _, left, right = read_wav(self.path("left-36.wav"))
        self.assertFalse(any(right))
        self.assertEqual(max(left), 519)
        _, left, right = read_wav(self.path("right-36.wav"))
        self.assertFalse(any(left))
        self.assertEqual(max(right), 519)

    def test_sha256sums(self):
        lines = []
        for name in sorted(os.listdir(self.out)):
            if name != "SHA256SUMS":
                digest = hashlib.sha256(slurp(self.path(name), "rb")).hexdigest()
                lines.append("%s  %s\n" % (digest, name))
        self.assertEqual(slurp(self.path("SHA256SUMS")), "".join(lines))
        self.assertEqual(self.gen.stdout, "".join(lines))

    def test_pinned_list_in_script_equals_generator_output(self):
        pinned = pinned_in_script()
        self.assertEqual(pinned, self.gen.stdout)
        parse = lambda text: dict(line.split("  ")[::-1] for line in text.splitlines())
        names = parse(pinned)
        self.assertEqual(sorted(names), sorted(n for n in os.listdir(self.out) if n != "SHA256SUMS"))
        for name, digest in names.items():
            self.assertEqual(digest, hashlib.sha256(slurp(self.path(name), "rb")).hexdigest())

    def test_sha256sums_verify_with_sha256sum(self):
        if shutil.which("sha256sum"):
            subprocess.run(["sha256sum", "-c", "SHA256SUMS"], cwd=self.out, check=True,
                           capture_output=True)

    def test_deterministic(self):
        other = os.path.join(self.tmp, "again")
        subprocess.run([sys.executable, "-I", GENERATOR, other], check=True, capture_output=True)
        for name in os.listdir(self.out):
            with self.subTest(name=name):
                self.assertEqual(slurp(self.path(name), "rb"),
                                 slurp(os.path.join(other, name), "rb"))

    def test_refuses_existing_directory(self):
        result = subprocess.run([sys.executable, "-I", GENERATOR, self.out],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        existing = os.path.join(self.tmp, "existing")
        os.mkdir(existing)
        result = subprocess.run([sys.executable, "-I", GENERATOR, existing],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(os.listdir(existing), [])

    def test_usage(self):
        result = subprocess.run([sys.executable, "-I", GENERATOR], capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)


if __name__ == "__main__":
    print("shell under test: %s" % " ".join(SHELL), file=sys.stderr)
    unittest.main()
