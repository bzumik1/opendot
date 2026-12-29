import gc
import io
import json
import os
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest import mock
from urllib.error import HTTPError
import wave

import numpy as np

import fleurs
from freeze import sha
import multilingual as m


def entry(lang, start, tail, size=9):
    name = f"wake-word-collective/{lang}/5/ok_nabu-x-{start:08x}0000{tail}.webm"
    return {"rfilename": name, "size": size}


def meta(items):
    return {"sha": m.META, "siblings": items}


def wav(pcm, rate=16000):
    out = io.BytesIO()
    with wave.open(out, "wb") as f:
        f.setnchannels(1)
        f.setsampwidth(2)
        f.setframerate(rate)
        f.writeframes(np.asarray(pcm, "<i2").tobytes())
    return out.getvalue()


class SessionTest(unittest.TestCase):
    def test_gap_over_ten_minutes_starts_a_new_session(self):
        items = [entry("de", t, "aaaa") for t in (1000, 1600, 2201)]
        self.assertEqual([len(s) for s in m.sessions(meta(items), set())], [2, 1])

    def test_one_used_file_removes_every_file_with_its_ending(self):
        items = [entry("de", 1000, "aaaa"), entry("de", 900000, "aaaa"), entry("de", 5, "bbbb")]
        used = {sha(items[0]["rfilename"].encode())}
        found = list(m.sessions(meta(items), used))
        self.assertEqual([[e[2] for e in s] for s in found], [[items[2]["rfilename"]]])

    def test_other_folders_and_revisions(self):
        other = {"rfilename": "piper/de/5/ok-0000100000000aaa.webm", "size": 1}
        self.assertEqual(list(m.sessions(meta([other]), set())), [])
        with self.assertRaises(ValueError):
            list(m.sessions({"sha": "0", "siblings": []}, set()))


class DivideTest(unittest.TestCase):
    def pool(self, lang, count, files=1):
        items = [entry(lang, 1000 + k, f"{i:04x}") for i in range(count) for k in range(files)]
        return list(m.sessions(meta(items), set()))

    def test_test_part_fills_first_and_keeps_every_file(self):
        parts, skipped = m.divide(self.pool("de", 170, 10))
        self.assertEqual([len(parts[p]) for p in ("test", "dev", "train")], [1200, 320, 80])
        owners = [{r["session"] for r in rows} for rows in parts.values()]
        self.assertEqual([len(o) for o in owners], [120, 40, 10])
        self.assertEqual(len(set.union(*owners)), 170)
        self.assertFalse(skipped)

    def test_small_group_goes_to_the_test(self):
        parts, _ = m.divide(self.pool("ja", 107))
        self.assertEqual([len(parts[p]) for p in ("test", "dev", "train")], [107, 0, 0])

    def test_order_of_input_does_not_matter(self):
        pool = self.pool("fr", 170, 2)
        self.assertEqual(m.divide(pool)[0], m.divide(pool[::-1])[0])

    def test_languages_share_a_group_and_unknown_ones_are_counted(self):
        parts, skipped = m.divide(self.pool("pl", 1) + self.pool("ru", 1) + self.pool("el", 2))
        self.assertEqual({r["accent"] for r in parts["test"]}, {"slavic"})
        self.assertEqual(skipped, {"el": 2})

    def test_no_language_is_in_two_groups(self):
        self.assertEqual(len(m.ACCENT), sum(len(v.split()) for v in m.GROUPS.values()))


class SealTest(unittest.TestCase):
    def test_the_test_part_is_refused_before_anything_is_read(self):
        with mock.patch("urllib.request.urlopen") as net, self.assertRaises(PermissionError):
            m.bank(Path("/nonexistent"), Path("/nonexistent"), "test", "0" * 64)
        net.assert_not_called()

    def test_changed_list_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "run/bench").mkdir(parents=True)
            (root / "run/bench/split.jsonl").write_text("")
            (root / "multi-human-dev.jsonl").write_text("{}\n")
            with mock.patch.object(m, "fetch") as get, self.assertRaises(ValueError):
                m.bank(root, root, "dev", "0" * 64)
            get.assert_not_called()

    def test_wrong_size_leaves_no_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            row = {"id": "a", "path": "x/a.webm", "size": 3}
            with (
                mock.patch("urllib.request.urlopen", lambda *_, **__: io.BytesIO(b"four")),
                self.assertRaises(ValueError),
            ):
                m.fetch(row, Path(tmp))
            self.assertEqual(list(Path(tmp).iterdir()), [])

    def test_waits_as_long_as_the_server_asks(self):
        busy = HTTPError("u", 429, "busy", {"Retry-After": "37"}, io.BytesIO())
        replies = [busy, OSError(), io.BytesIO(b"abc")]
        row = {"id": "a", "path": "x/a.webm", "size": 3}
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch("urllib.request.urlopen", side_effect=replies),
            mock.patch("time.sleep") as nap,
        ):
            self.assertEqual(m.fetch(row, Path(tmp)).read_bytes(), b"abc")
        self.assertEqual([c.args[0] for c in nap.call_args_list], [37, 10])


class FleursTest(unittest.TestCase):
    def test_phrase_in_many_scripts(self):
        for text in ("okay nabu", "na bude", "Na bú", "Окей набу", "オーケーナブ", "나부", "نابو"):
            self.assertTrue(fleurs.PHRASE.search(text), text)
        for text in ("okay now", "naruto", "banana bus", "dnabu", "snaha budovat"):
            self.assertFalse(fleurs.PHRASE.search(text), text)

    def test_filters_repeats_phrase_unlisted_and_short(self):
        rng = np.random.default_rng(1)
        a, b, c = (rng.integers(-9000, 9000, 32000) for _ in range(3))
        files = {"a.wav": a, "again.wav": a, "say.wav": b, "free.wav": c, "tiny.wav": c[:8000]}
        packed = io.BytesIO()
        with tarfile.open(fileobj=packed, mode="w:gz") as tar:
            for name, pcm in files.items():
                data = wav(pcm)
                info = tarfile.TarInfo("train/" + name)
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
        said = {"a.wav": "one", "again.wav": "one", "say.wav": "ok nabu", "tiny.wav": "two"}
        reply = io.BytesIO(packed.getvalue())
        reply.headers = {"etag": "e"}
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out / "parts").mkdir()
            with (
                mock.patch.object(fleurs, "texts", lambda _: said),
                mock.patch("urllib.request.urlopen", lambda *_, **__: reply),
            ):
                row = fleurs.take((out, "de_de"))
            self.assertEqual([i["id"] for i in row["items"]], ["de_de/a.wav"])
            self.assertEqual((row["dropped"], row["etag"]), (4, "e"))
            self.assertEqual((out / "parts/de_de.bin").read_bytes(), a.astype("<i2").tobytes())
            self.assertEqual(json.loads((out / "parts/de_de.json").read_text()), row)

    def test_decoding_many_files_leaves_no_threads(self):
        rng = np.random.default_rng(2)
        names = [f"{i}.wav" for i in range(12)]
        packed = io.BytesIO()
        with tarfile.open(fileobj=packed, mode="w:gz") as tar:
            for name in names:
                data = wav(rng.integers(-9000, 9000, 16000))
                info = tarfile.TarInfo(name)
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
        reply = io.BytesIO(packed.getvalue())
        reply.headers = {}
        most = []

        def count(data):
            pcm = real(data)
            most.append(len(os.listdir("/proc/self/task")))
            return pcm

        real = fleurs.pcm16
        gc.collect()
        gc.disable()
        self.addCleanup(gc.enable)
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "parts").mkdir()
            with (
                mock.patch.object(fleurs, "texts", lambda _: dict.fromkeys(names, "one")),
                mock.patch.object(fleurs, "pcm16", count),
                mock.patch("urllib.request.urlopen", lambda *_, **__: reply),
            ):
                fleurs.take((Path(tmp), "de_de"))
        self.assertEqual(len(most), 12)
        self.assertLessEqual(most[-1], most[0])

    def test_other_rates_become_16_khz(self):
        tone = np.sin(np.arange(48000) * 2 * np.pi * 440 / 48000) * 8000
        pcm = fleurs.pcm16(wav(tone, 48000))
        self.assertLess(abs(len(pcm) - 16000), 40)
        self.assertAlmostEqual(np.abs(np.fft.rfft(pcm[:16000])).argmax(), 440, delta=1)


if __name__ == "__main__":
    unittest.main()
