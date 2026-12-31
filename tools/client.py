#!/usr/bin/env python3
"""muse-sync client (蕊蕊 side).

Usage:
  MUSE_SYNC_TOKEN=xxx client.py --host 100.x.x.x health
  MUSE_SYNC_TOKEN=xxx client.py --host 10.144.144.x list [path]
  ... read <remote> [local]
  ... write <local> <remote>
  ... exec "<command>" [cwd]
Host is the PC's Tailscale (100.x) or EasyTier (10.144.144.x) IP.

Pairing (one line code from muse-sync GUI "一键开局"):
  client.py pair "muse-sync://pair/<base64>"   # decode + save .pair.json (0600)
  client.py join "muse-sync://pair/<base64>"   # pair + start cloud EasyTier
                                               # (no-tun + socks5 11080)
"""
import argparse, base64, json, os, subprocess, sys, urllib.request, urllib.parse

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default=os.environ.get("MUSE_SYNC_HOST", "127.0.0.1"))
    ap.add_argument("--port", type=int, default=27185)
    ap.add_argument("cmd", choices=["health", "list", "read", "write", "exec", "pair", "join"])
    ap.add_argument("args", nargs="*")
    a = ap.parse_args()
    if a.cmd in ("pair", "join"):
        code = a.args[0].strip()
        raw = code.split("/pair/", 1)[-1]
        raw += "=" * (-len(raw) % 4)
        info = json.loads(base64.urlsafe_b64decode(raw))
        assert info.get("app") == "muse-sync", "not a muse-sync pairing code"
        here = os.path.dirname(os.path.abspath(__file__))
        pair_path = os.path.join(here, ".pair.json")
        with open(pair_path, "w") as f:
            json.dump(info, f)
        os.chmod(pair_path, 0o600)
        print(f"paired: network={info['network_name']} peers={info['peers']} "
              f"port={info.get('port', 27185)} -> {pair_path}")
        if a.cmd == "join":
            core = os.path.expanduser(
                "~/workspace/tools/easytier/easytier-linux-x86_64/easytier-core")
            cmd = [core, "--network-name", info["network_name"],
                   "--network-secret", info["secret"],
                   "--no-tun", "true", "-d", "--socks5", "11080",
                   "--hostname", "muse-cloud"]
            for peer in info["peers"].split(","):
                if peer.strip():
                    cmd += ["-p", peer.strip()]
            proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL,
                                    start_new_session=True)
            print(f"easytier started pid={proc.pid} socks5=127.0.0.1:11080")
        return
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
