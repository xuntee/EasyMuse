#!/usr/bin/env python3
"""EasyMuse client (Muse side).

Usage:
  MUSE_SYNC_TOKEN=xxx client.py --host 100.x.x.x health
  MUSE_SYNC_TOKEN=xxx client.py --host 10.144.144.x list [path]
  ... read <remote> [local]
  ... write <local> <remote>
  ... exec "<command>" [cwd]
  ... screen                          # virtual screen bounds + cursor
  ... screenshot [local.png] [max_width]
  ... click <x> <y> [left|right|middle]   (also: move, double_click, scroll <dy>)
  ... type "<text>"                   # unicode typing, \n = Enter
  ... key ctrl+shift+s                # hotkey; single name = one key
Screenshot/mouse/keyboard need the token promoted to the top
"control" scope in EasyMuse Settings (Windows only).
Host is the PC's Tailscale (100.x) or EasyTier (10.144.144.x) IP.

Pairing (preferred flow: Muse creates the network, PC joins):
  client.py create [--join]   # create network + token, save .pair.json,
                               # print one-line code to send to the user;
                               # user pastes it into EasyMuse home page
                               # "加入网络（导入配对码）" on the PC.
                               # --join also starts cloud EasyTier.
  client.py pair "EasyMuse://pair/<base64>"   # decode + save .pair.json (0600)
  client.py join "EasyMuse://pair/<base64>"   # pair + start cloud EasyTier
                                               # (no-tun + socks5 11080)
"""
import argparse, base64, ipaddress, json, os, secrets, socket, subprocess, sys, urllib.request, urllib.parse

def resolve_peer(uri):
    """Cloud DNS may be blocked or return a fake-ip (198.18.0.0/15)
    that EasyTier cannot dial; resolve the peer host over DoH and
    hand EasyTier the real IP instead. Falls back to the original
    URI on any failure."""
    u = urllib.parse.urlparse(uri)
    host = u.hostname or ""
    try:
        ipaddress.ip_address(host)
        return uri  # already an IP
    except ValueError:
        pass
    try:
        resolved = socket.gethostbyname(host)
        if ipaddress.ip_address(resolved) not in ipaddress.ip_network("198.18.0.0/15"):
            return uri  # system DNS gave a real address
    except Exception:
        pass
    for doh in ("https://dns.google/resolve?name={}&type=A",
                "https://cloudflare-dns.com/dns-query?name={}&type=A"):
        try:
            req = urllib.request.Request(
                doh.format(urllib.parse.quote(host)),
                headers={"accept": "application/dns-json"})
            with urllib.request.urlopen(req, timeout=10) as resp:
                ans = json.loads(resp.read()).get("Answer", [])
            for a in ans:
                if a.get("type") == 1:
                    ip = a["data"]
                    netloc = ip + (f":{u.port}" if u.port else "")
                    print(f"peer {host} resolved via DoH -> {ip}")
                    return urllib.parse.urlunparse(u._replace(netloc=netloc))
        except Exception:
            continue
    return uri

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default=os.environ.get("MUSE_SYNC_HOST", "127.0.0.1"))
    ap.add_argument("--port", type=int, default=27185)
    ap.add_argument("cmd", choices=["health", "list", "read", "write", "exec", "create", "pair", "join",
                      "screen", "screenshot", "click", "move", "double_click",
                      "scroll", "type", "key"])
    ap.add_argument("args", nargs="*")
    a = ap.parse_args()
    if a.cmd in ("create", "pair", "join"):
        here = os.path.dirname(os.path.abspath(__file__))
        pair_path = os.path.join(here, ".pair.json")
        if a.cmd == "create":
            # Muse creates the network; the PC imports this code to join
            # and adopts the token (read-only by default on the PC).
            info = {"v": 1, "app": "EasyMuse", "role": "muse",
                    "network_name": "muse-" + secrets.token_hex(6),
                    "secret": secrets.token_hex(16),
                    "peers": "tcp://public.easymuse.cn:11010",
                    "token": secrets.token_hex(16), "port": 27185}
            payload = base64.urlsafe_b64encode(
                json.dumps(info).encode()).decode().rstrip("=")
            print("Send this pairing code to the user; they paste it into "
                  "EasyMuse home page 加入网络（导入配对码）:")
            print(f"EasyMuse://pair/{payload}")
        else:
            code = a.args[0].strip()
            raw = code.split("/pair/", 1)[-1]
            raw += "=" * (-len(raw) % 4)
            info = json.loads(base64.urlsafe_b64decode(raw))
            assert info.get("app") == "EasyMuse", "not a EasyMuse pairing code"
        with open(pair_path, "w") as f:
            json.dump(info, f)
        os.chmod(pair_path, 0o600)
        print(f"paired: network={info['network_name']} peers={info['peers']} "
              f"port={info.get('port', 27185)} -> {pair_path}")
        if a.cmd == "join" or (a.cmd == "create" and "--join" in a.args):
            core = os.path.expanduser(
                "~/workspace/tools/easytier/easytier-linux-x86_64/easytier-core")
            # Secret via env, not argv (visible in ps).
            cmd = [core, "--network-name", info["network_name"],
                   "--no-tun", "true", "-d", "--socks5", "11080",
                   "-r", "15888",
                   # [Muse云端] suffix = system type on the 设备 page
                   "--hostname", "muse-cloud [Muse云端]"]
            for peer in info["peers"].split(","):
                if peer.strip():
                    cmd += ["-p", resolve_peer(peer.strip())]
            env = dict(os.environ, ET_NETWORK_SECRET=info["secret"])
            log_path = os.path.expanduser(
                "~/workspace/tools/easytier/run/easymuse-join.log")
            os.makedirs(os.path.dirname(log_path), exist_ok=True)
            with open(log_path, "ab") as log:
                proc = subprocess.Popen(cmd, stdout=log,
                                        stderr=subprocess.STDOUT,
                                        start_new_session=True, env=env)
            pid_path = os.path.expanduser(
                "~/workspace/tools/easytier/run/easymuse-join.pid")
            with open(pid_path, "w") as f:
                f.write(str(proc.pid))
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
    elif a.cmd == "screen":
        print(req("GET", "/screen").decode())
    elif a.cmd == "screenshot":
        local = a.args[0] if a.args else "screenshot.png"
        q = f"?max_width={a.args[1]}" if len(a.args) > 1 else ""
        data = req("GET", "/screenshot" + q)
        open(local, "wb").write(data); print(f"{len(data)} bytes -> {local}")
    elif a.cmd in ("click", "move", "double_click"):
        body = {"action": a.cmd, "x": int(a.args[0]), "y": int(a.args[1]),
                "button": a.args[2] if len(a.args) > 2 else "left"}
        print(req("POST", "/mouse", json.dumps(body).encode()).decode())
    elif a.cmd == "scroll":
        body = {"action": "scroll", "delta_y": int(a.args[0])}
        print(req("POST", "/mouse", json.dumps(body).encode()).decode())
    elif a.cmd == "type":
        body = {"action": "type", "text": a.args[0]}
        print(req("POST", "/keyboard", json.dumps(body).encode()).decode())
    elif a.cmd == "key":
        body = {"action": "hotkey", "keys": a.args[0].split("+")}
        print(req("POST", "/keyboard", json.dumps(body).encode()).decode())
    elif a.cmd == "exec":
        body = json.dumps({"command": a.args[0],
                           "cwd": a.args[1] if len(a.args) > 1 else "."}).encode()
        out = json.loads(req("POST", "/exec", body))
        print(out.get("stdout", ""), end="")
        print(out.get("stderr", ""), end="", file=sys.stderr)
        sys.exit(out.get("exit_code") or 0)

if __name__ == "__main__":
    main()
