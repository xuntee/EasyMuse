#!/usr/bin/env python3
"""muse-sync client (蕊蕊 side).

Usage:
  MUSE_SYNC_TOKEN=xxx client.py --host 100.x.x.x health
  MUSE_SYNC_TOKEN=xxx client.py --host 10.144.144.x list [path]
  ... read <remote> [local]
  ... write <local> <remote>
  ... exec "<command>" [cwd]
Host is the PC's Tailscale (100.x) or EasyTier (10.144.144.x) IP.
"""
import argparse, json, os, sys, urllib.request, urllib.parse

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default=os.environ.get("MUSE_SYNC_HOST", "127.0.0.1"))
    ap.add_argument("--port", type=int, default=27185)
    ap.add_argument("cmd", choices=["health", "list", "read", "write", "exec"])
    ap.add_argument("args", nargs="*")
    a = ap.parse_args()
    token = os.environ.get("MUSE_SYNC_TOKEN", "")
    base = f"http://{a.host}:{a.port}"
    def req(method, path, data=None):
        r = urllib.request.Request(base + path, data=data, method=method,
                                   headers={"X-Muse-Token": token})
        with urllib.request.urlopen(r, timeout=130) as resp:
            return resp.read()
    if a.cmd == "health":
        print(req("GET", "/health").decode())
    elif a.cmd == "list":
        p = urllib.parse.quote(a.args[0] if a.args else ".")
        print(req("GET", f"/list?path={p}").decode())
    elif a.cmd == "read":
        data = req("GET", f"/read?path={urllib.parse.quote(a.args[0])}")
        if len(a.args) > 1:
            open(a.args[1], "wb").write(data); print(f"{len(data)} bytes -> {a.args[1]}")
        else:
            sys.stdout.buffer.write(data)
    elif a.cmd == "write":
        data = open(a.args[0], "rb").read()
        print(req("PUT", f"/write?path={urllib.parse.quote(a.args[1])}", data).decode())
    elif a.cmd == "exec":
        body = json.dumps({"command": a.args[0],
                           "cwd": a.args[1] if len(a.args) > 1 else "."}).encode()
        out = json.loads(req("POST", "/exec", body))
        print(out.get("stdout", ""), end="")
        print(out.get("stderr", ""), end="", file=sys.stderr)
        sys.exit(out.get("exit_code") or 0)

if __name__ == "__main__":
    main()
