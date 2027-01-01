# -*- coding: utf-8 -*-
"""In-memory LRU cache with in-flight request merging.

Swap point for Redis: keep get_or_load(key, loader) signature.
"""
import threading
import time
from collections import OrderedDict


class LruCache(object):
    def __init__(self, max_entries=128):
        self.max_entries = max_entries
        self._data = OrderedDict()   # key -> (value, expires_at)
        self._inflight = {}          # key -> threading.Event
        self._lock = threading.Lock()

    def get(self, key):
        now = time.time()
        with self._lock:
            item = self._data.get(key)
            if not item:
                return None
            value, expires_at = item
            if expires_at <= now:
                del self._data[key]
                return None
            self._data.move_to_end(key)
            return value

    def put(self, key, value, ttl):
        with self._lock:
            self._data[key] = (value, time.time() + max(0.01, ttl))
            self._data.move_to_end(key)
            while len(self._data) > self.max_entries:
                self._data.popitem(last=False)

    def get_or_load(self, key, loader):
        """loader() -> (value, ttl). Concurrent misses merge into one load."""
        while True:
            hit = self.get(key)
            if hit is not None:
                return hit
            with self._lock:
                event = self._inflight.get(key)
                if event is None:
                    event = threading.Event()
                    self._inflight[key] = event
                    owner = True
                else:
                    owner = False
            if not owner:
                event.wait(30)
                continue
            try:
                value, ttl = loader()
                self.put(key, value, ttl)
                return value
            finally:
                with self._lock:
                    self._inflight.pop(key, None)
                event.set()
