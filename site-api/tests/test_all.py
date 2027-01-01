# -*- coding: utf-8 -*-
import os
import sys
import threading
import time
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

import server
from cache.lru import LruCache
from parsers.base import ParsedFile, ParsedResult
from security import extract_product_id, redirect_allowed

SIGNED = ("https://tlu.dl.delivery.mp.microsoft.com/filestreamingservice/"
          "files/abc?P1=123&P2=456&P3=2&P4=a+b/c=d%3D")


class FakeParser(object):
    def __init__(self):
        self.calls = 0
        self.lock = threading.Lock()

    def parse(self, product_id):
        with self.lock:
            self.calls += 1
        time.sleep(0.05)
        return ParsedResult("Muse from Meta", [
            ParsedFile("Facebook.Muse_1_neutral.msixbundle",
                       "Facebook.Muse_1_neutral.msixbundle", 100, SIGNED,
                       kind="main", arch="neutral"),
        ], product_id=product_id, publisher="Meta")


class SecurityTest(unittest.TestCase):
    def test_valid_inputs(self):
        self.assertEqual(extract_product_id("9PPFK9B2FP5M"), "9PPFK9B2FP5M")
        self.assertEqual(
            extract_product_id("https://apps.microsoft.com/detail/9PPFK9B2FP5M"),
            "9PPFK9B2FP5M")

    def test_ssrf_rejected(self):
        for bad in ("http://169.254.169.254/latest/meta-data/",
                    "http://localhost/admin",
                    "https://evil.example/detail/9PPFK9B2FP5M",
                    "file:///etc/passwd", "", "hello"):
            self.assertIsNone(extract_product_id(bad), bad)

    def test_redirect_whitelist(self):
        self.assertTrue(redirect_allowed(SIGNED))
        self.assertFalse(redirect_allowed("https://evil.example/x"))
        self.assertTrue(redirect_allowed("http://dl.delivery.mp.microsoft.com/x"))
        self.assertFalse(redirect_allowed("http://evil.example/x"))
        self.assertFalse(redirect_allowed(
            "https://dl.delivery.mp.microsoft.com.evil.example/x"))


class CacheTest(unittest.TestCase):
    def test_expiry_and_dedup(self):
        cache = LruCache(4)
        calls = []

        def loader():
            calls.append(1)
            time.sleep(0.05)
            return "v", 0.1

        threads = [threading.Thread(
            target=lambda: cache.get_or_load("k", loader))
            for _ in range(8)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(len(calls), 1)  # concurrent merge
        time.sleep(0.15)
        self.assertEqual(cache.get_or_load("k", loader), "v")
        self.assertEqual(len(calls), 2)  # expired -> reload


class HttpTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fake = FakeParser()
        server.PARSERS = [cls.fake]
        server.CACHE = LruCache(16)
        cls.httpd = server.Server(("127.0.0.1", 0), server.Handler)
        cls.port = cls.httpd.server_address[1]
        cls.thread = threading.Thread(target=cls.httpd.serve_forever)
        cls.thread.daemon = True
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.httpd.shutdown()

    def _get(self, path):
        import http.client
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        conn.request("GET", path)
        resp = conn.getresponse()
        body = resp.read()
        headers = {k.lower(): v for k, v in resp.getheaders()}
        conn.close()
        return resp.status, headers, body

    def test_health_and_parse(self):
        status, _, body = self._get("/health")
        self.assertEqual(status, 200)
        status, _, body = self._get("/api/parse?input=9PPFK9B2FP5M")
        self.assertEqual(status, 200)
        self.assertIn(b"downloadPath", body)

    def test_download_302_headers_and_no_reencode(self):
        status, headers, _ = self._get("/api/download?file=main")
        self.assertEqual(status, 302)
        self.assertEqual(headers.get("cache-control"), "no-store")
        self.assertEqual(headers.get("referrer-policy"), "no-referrer")
        # Signed params verbatim: + / = untouched.
        self.assertEqual(headers.get("location"), SIGNED)

    def test_bad_input_400(self):
        status, _, _ = self._get("/api/parse?input=http://localhost/")
        self.assertEqual(status, 400)


if __name__ == "__main__":
    unittest.main()
