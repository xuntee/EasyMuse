# -*- coding: utf-8 -*-
"""Parser adapter interface.

A parser turns a user input (store link / product id) into metadata
plus real upstream direct URLs. It must never download file bodies.
"""
import time


class ParseError(Exception):
    def __init__(self, message, status=502):
        Exception.__init__(self, message)
        self.status = status


class ParsedFile(object):
    def __init__(self, file_id, filename, size, url, expires_at=None,
                 sha256=None, kind=None, arch=None):
        self.file_id = file_id
        self.filename = filename
        self.size = int(size or 0)
        self.url = url
        self.expires_at = expires_at  # epoch seconds or None
        self.sha256 = sha256  # base64, as upstream provides
        self.kind = kind      # main | dependency
        self.arch = arch

    def public(self, download_path):
        return {
            "fileId": self.file_id,
            "filename": self.filename,
            "size": self.size,
            "expiresAt": self.expires_at,
            "sha256": self.sha256,
            "kind": self.kind,
            "arch": self.arch,
            "downloadPath": download_path,
            "directUrl": self.url,
        }


class ParsedResult(object):
    def __init__(self, title, files, product_id=None, publisher=None):
        self.title = title
        self.files = files
        self.product_id = product_id
        self.publisher = publisher
        self.parsed_at = int(time.time())

    def cache_ttl(self):
        exps = [f.expires_at for f in self.files if f.expires_at]
        if exps:
            return max(60, min(exps) - int(time.time()) - 300)
        return 600


class Parser(object):
    name = "base"

    def parse(self, input_value):
        raise NotImplementedError
