# SPDX-License-Identifier: MIT OR Apache-2.0
import http.client
import io
import os
import tempfile
import unittest
import urllib.error
import urllib.request
from contextlib import redirect_stderr
from pathlib import Path
from unittest import mock

from wwt import fetch
from wwt.common import Refused, sha256

DATA = bytes(range(256)) * 20


class Answer(io.BytesIO):
    def __init__(self, data, status=200):
        super().__init__(data)
        self.status = status


class Server:
    def __init__(self, *answers):
        self.answers = list(answers)
        self.requests = []

    def open(self, request, timeout):
        self.requests.append(request)
        answer = self.answers.pop(0)
        if isinstance(answer, Exception):
            raise answer
        return answer


class Fetch(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.file = {
            "name": "data.bin",
            "url": "https://example.org/data.bin",
            "size": len(DATA),
            "sha256": sha256(DATA),
        }
        self.target = self.folder / "data.bin"
        quiet = redirect_stderr(io.StringIO())
        quiet.__enter__()
        self.addCleanup(quiet.__exit__, None, None, None)

    def get(self, *answers):
        server = Server(*answers)
        return fetch.fetch_file(self.file, self.folder, server), server

    def test_a_good_file(self):
        fetched, _ = self.get(Answer(DATA))
        self.assertTrue(fetched)
        self.assertEqual(self.target.read_bytes(), DATA)
        self.assertEqual(os.listdir(self.folder), ["data.bin"])

    def test_a_file_that_is_there(self):
        self.target.write_bytes(DATA)
        fetched, server = self.get()
        self.assertFalse(fetched)
        self.assertEqual(server.requests, [])

    def test_a_changed_file_is_not_kept(self):
        changed = b"x" + DATA[1:]
        with self.assertRaisesRegex(Refused, "pinned SHA-256"):
            self.get(Answer(changed))
        self.assertEqual(os.listdir(self.folder), [])

    def test_a_damaged_file_is_replaced(self):
        self.target.write_bytes(b"x" + DATA[1:])
        self.get(Answer(DATA))
        self.assertEqual(self.target.read_bytes(), DATA)

    def test_a_file_that_is_too_large(self):
        with self.assertRaisesRegex(Refused, "larger than"):
            self.get(Answer(DATA + b"x"))
        self.assertEqual(os.listdir(self.folder), [])

    def test_a_download_that_goes_on(self):
        _, server = self.get(Answer(DATA[:1000]), Answer(DATA[1000:], 206))
        self.assertEqual(server.requests[1].get_header("Range"), "bytes=1000-")
        self.assertEqual(self.target.read_bytes(), DATA)

    def test_a_server_that_starts_again(self):
        self.get(Answer(DATA[:1000]), Answer(DATA, 200))
        self.assertEqual(self.target.read_bytes(), DATA)

    def test_a_server_that_fails(self):
        errors = [urllib.error.URLError("down") for _ in range(fetch.ATTEMPTS)]
        with self.assertRaisesRegex(Refused, "cannot fetch"):
            self.get(*errors)

    def test_a_download_that_breaks(self):
        broken = Answer(DATA[:1000])
        broken.read = mock.Mock(side_effect=http.client.IncompleteRead(b""))
        self.get(broken, Answer(DATA))
        self.assertEqual(self.target.read_bytes(), DATA)

    def test_a_range_that_the_server_refuses(self):
        self.target.with_name("data.bin.part").write_bytes(DATA[:1000])
        error = urllib.error.HTTPError("https://example.org/", 416, "Range", {}, None)
        self.addCleanup(error.close)
        _, server = self.get(error, Answer(DATA))
        self.assertIsNone(server.requests[1].get_header("Range"))
        self.assertEqual(self.target.read_bytes(), DATA)

    def test_a_link_is_not_followed(self):
        other = self.folder / "other"
        other.write_bytes(b"kept")
        self.target.with_name("data.bin.part").symlink_to(other)
        self.get(Answer(DATA))
        self.assertEqual(other.read_bytes(), b"kept")
        self.assertFalse(self.target.is_symlink())

    def test_a_linked_target_is_not_trusted(self):
        other = self.folder / "other"
        other.write_bytes(DATA)
        self.target.symlink_to(other)
        fetched, _ = self.get(Answer(DATA))
        self.assertTrue(fetched)
        self.assertFalse(self.target.is_symlink())

    def test_a_request_says_nothing_about_the_user(self):
        _, server = self.get(Answer(DATA))
        self.assertEqual(
            server.requests[0].headers,
            {"User-agent": "file-fetch", "Accept-encoding": "identity"},
        )

    def test_a_redirect_must_stay_on_https(self):
        handler = fetch.HttpsOnly()
        request = urllib.request.Request("https://example.org/x")
        with self.assertRaisesRegex(Refused, "not https"):
            handler.redirect_request(
                request, None, 302, "Found", {}, "http://example.org/x"
            )
        changed = handler.redirect_request(
            request, None, 302, "Found", {}, "https://cdn.example.org/x"
        )
        self.assertEqual(changed.full_url, "https://cdn.example.org/x")

    def test_a_corpus_file_that_changed(self):
        corpus = {"id": "one", "files": [self.file]}
        folder = self.folder / "corpora" / "one"
        folder.mkdir(parents=True)
        (folder / "data.bin").write_bytes(DATA)
        self.assertEqual(
            fetch.open_pinned(corpus, "data.bin", self.folder), folder / "data.bin"
        )
        (folder / "data.bin").write_bytes(b"x" + DATA[1:])
        with self.assertRaisesRegex(Refused, "pinned SHA-256"):
            fetch.open_pinned(corpus, "data.bin", self.folder)
        with self.assertRaisesRegex(Refused, "does not list"):
            fetch.open_pinned(corpus, "other.bin", self.folder)

    def test_an_unknown_corpus(self):
        with self.assertRaisesRegex(Refused, "there is no corpus wham"):
            fetch.fetch_all({"corpora": []}, {"files": []}, self.folder, ["wham"])
