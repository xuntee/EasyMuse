# -*- coding: utf-8 -*-
"""Lightweight parse + 302 redirect download service.

Backend only resolves metadata / upstream direct URLs. File bytes are
never fetched, cached or proxied: /api/download answers 302 and the
browser/downloader talks to the upstream CDN directly.
"""
import base64
import hashlib
import hmac
import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from socketserver import ThreadingMixIn

try:
    from urllib.parse import urlparse, parse_qs, quote
except ImportError:  # pragma: no cover
    from urlparse import urlparse, parse_qs
    from urllib import quote

from cache.lru import LruCache
from parsers.base import ParseError
from parsers.microsoft_store import MicrosoftStoreParser
from security import extract_product_id, redirect_allowed

HOST = os.environ.get("HOST", "127.0.0.1")
PORT = int(os.environ.get("PORT", "18765"))
SECRET = os.environ.get("TOKEN_SECRET", "change-me-in-production")
DEFAULT_PRODUCT = os.environ.get("DEFAULT_PRODUCT_ID", "9PPFK9B2FP5M")
RATE_LIMIT = int(os.environ.get("RATE_LIMIT_PER_MIN", "60"))

PARSERS = [MicrosoftStoreParser()]
CACHE = LruCache(max_entries=int(os.environ.get("CACHE_ENTRIES", "128")))


class RateLimiter(object):
    def __init__(self, per_minute):
        self.per_minute = per_minute
        self.hits = {}
        self.lock = threading.Lock()

    def allow(self, ip):
        now = int(time.time())
        window = now // 60
        with self.lock:
            key = (ip, window)
            count = self.hits.get(key, 0) + 1
            self.hits[key] = count
            if len(self.hits) > 4096:
                self.hits = {k: v for k, v in self.hits.items()
                             if k[1] >= window}
            return count <= self.per_minute


LIMITER = RateLimiter(RATE_LIMIT)


def make_token(product_id, file_id):
    payload = json.dumps({"p": product_id, "f": file_id,
                          "exp": int(time.time()) + 3600},
                         separators=(",", ":")).encode("utf-8")
    body = base64.urlsafe_b64encode(payload).decode("ascii").rstrip("=")
    sig = hmac.new(SECRET.encode("utf-8"), body.encode("ascii"),
                   hashlib.sha256).hexdigest()[:32]
    return body + "." + sig


def read_token(token):
    try:
        body, sig = token.rsplit(".", 1)
        expect = hmac.new(SECRET.encode("utf-8"), body.encode("ascii"),
                          hashlib.sha256).hexdigest()[:32]
        if not hmac.compare_digest(sig, expect):
            return None
        padded = body + "=" * (-len(body) % 4)
        data = json.loads(base64.urlsafe_b64decode(
            padded.encode("ascii")).decode("utf-8"))
        if int(data.get("exp", 0)) < int(time.time()):
            return None
        return data
    except Exception:
        return None


def parse_product(product_id):
    def loader():
        result = PARSERS[0].parse(product_id)
        return result, result.cache_ttl()
    return CACHE.get_or_load(product_id, loader)


def find_file(result, selector):
    """selector: fileId/filename, or main / dep-x64 / dep-arm64 / dep-x86."""
    if not selector:
        selector = "main"
    if selector == "main":
        for f in result.files:
            if f.kind == "main":
                return f
    if selector.startswith("dep-"):
        arch = selector[4:]
        for f in result.files:
            if f.kind == "dependency" and f.arch == arch:
                return f
    for f in result.files:
        if f.file_id == selector or f.filename == selector:
            return f
    return None


def result_json(result):
    return {
        "title": result.title,
        "publisher": result.publisher,
        "productId": result.product_id,
        "parsedAt": result.parsed_at,
        "files": [f.public("/api/download?token="
                            + quote(make_token(result.product_id, f.file_id),
                                    safe=""))
                  for f in result.files],
    }


class Handler(BaseHTTPRequestHandler):
    server_version = "EasyMuseDownload/1.0"

    def log_message(self, fmt, *args):
        pass

    def _ip(self):
        fwd = self.headers.get("X-Forwarded-For", "")
        return fwd.split(",")[0].strip() or self.client_address[0]

    def _json(self, status, obj):
        body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _error(self, status, message):
        self._json(status, {"error": message, "status": status})

    def _rate_ok(self):
        if LIMITER.allow(self._ip()):
            return True
        self._error(429, "rate limited")
        return False

    def do_GET(self):
        u = urlparse(self.path)
        q = {k: v[0] for k, v in parse_qs(u.query).items()}
        if u.path == "/health":
            return self._json(200, {"ok": True, "service": "download-302"})
        if u.path == "/api/parse":
            if not self._rate_ok():
                return
            return self._parse(q.get("input") or DEFAULT_PRODUCT)
        if u.path == "/api/download":
            if not self._rate_ok():
                return
            return self._download(q)
        return self._error(404, "not found")

    def do_POST(self):
        u = urlparse(self.path)
        if u.path != "/api/parse":
            return self._error(404, "not found")
        if not self._rate_ok():
            return
        try:
            length = min(int(self.headers.get("Content-Length") or 0), 8192)
            data = json.loads(self.rfile.read(length).decode("utf-8")
                              or "{}")
        except Exception:
            return self._error(400, "invalid json")
        return self._parse(data.get("input") or DEFAULT_PRODUCT)

    def _parse(self, raw_input):
        product_id = extract_product_id(raw_input)
        if not product_id:
            return self._error(400, "invalid store link or product id")
        try:
            result = parse_product(product_id)
        except ParseError as e:
            return self._error(e.status, str(e))
        except Exception as e:
            return self._error(502, "parse failed: %s" % e)
        return self._json(200, result_json(result))

    def _download(self, q):
        product_id = None
        selector = q.get("file") or q.get("fileId")
        if q.get("token"):
            data = read_token(q["token"])
            if not data:
                return self._error(400, "invalid or expired token")
            product_id = extract_product_id(data.get("p", ""))
            selector = data.get("f")
        else:
            product_id = extract_product_id(
                q.get("id") or q.get("input") or DEFAULT_PRODUCT)
        if not product_id:
            return self._error(400, "invalid store link or product id")
        try:
            result = parse_product(product_id)
        except ParseError as e:
            return self._error(e.status, str(e))
        except Exception as e:
            return self._error(502, "parse failed: %s" % e)
        target = find_file(result, selector)
        if target is None:
            return self._error(404, "file not found")
        if not redirect_allowed(target.url):
            return self._error(502, "upstream url not allowed")
        # 302 (never 301: signed URLs expire), no-store, no-referrer.
        # Location is written verbatim: signed parameters (+ / =)
        # must not be re-encoded or the CDN signature breaks (403).
        self.send_response(302)
        self.send_header("Location", target.url)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Content-Length", "0")
        self.end_headers()


class Server(ThreadingMixIn, HTTPServer):
    daemon_threads = True


def main():
    server = Server((HOST, PORT), Handler)
    print("download-302 listening %s:%d" % (HOST, PORT))
    server.serve_forever()


if __name__ == "__main__":
    main()
