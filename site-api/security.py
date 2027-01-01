# -*- coding: utf-8 -*-
"""Input whitelist (anti-SSRF) and redirect whitelist (anti open-redirect)."""
import re

try:
    from urllib.parse import urlparse
except ImportError:  # pragma: no cover
    from urlparse import urlparse

PRODUCT_ID_RE = re.compile(r"^9[A-Za-z0-9]{11}$")
STORE_HOSTS = ("apps.microsoft.com", "www.microsoft.com", "microsoft.com")
# Final 302 targets: Microsoft delivery CDN only.
REDIRECT_HOSTS = (
    "dl.delivery.mp.microsoft.com",
    "tlu.dl.delivery.mp.microsoft.com",
    "delivery.mp.microsoft.com",
)


def extract_product_id(raw):
    """Return a Microsoft Store product id or None.

    Accepts a bare product id or a whitelisted store URL containing one.
    Anything else (other hosts, IPs, localhost, arbitrary URLs) is rejected,
    so user input can never steer the server to an arbitrary address.
    """
    if not raw or not isinstance(raw, str):
        return None
    value = raw.strip()
    if PRODUCT_ID_RE.match(value):
        return value.upper()
    if len(value) > 512:
        return None
    try:
        u = urlparse(value)
    except Exception:
        return None
    if u.scheme not in ("http", "https"):
        return None
    host = (u.hostname or "").lower()
    if host not in STORE_HOSTS:
        return None
    for seg in u.path.split("/"):
        if PRODUCT_ID_RE.match(seg):
            return seg.upper()
    return None


def redirect_allowed(url):
    if not url or not isinstance(url, str):
        return False
    # Reject whitespace/control chars that could split the Location header.
    if any(ord(c) < 0x21 or ord(c) == 0x7f for c in url):
        return False
    try:
        u = urlparse(url)
    except Exception:
        return False
    # Microsoft delivery CDN signs plain-http URLs (https variant
    # does not answer); allow http only for those exact hosts.
    if u.scheme not in ("https", "http"):
        return False
    host = (u.hostname or "").lower()
    return host in REDIRECT_HOSTS or host.endswith(".delivery.mp.microsoft.com")
