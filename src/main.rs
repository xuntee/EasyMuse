// EasyMuse: small tray GUI + token HTTP API for file/command access and
// local TCP proxying (e.g. Fusion MCP on 127.0.0.1:27182).
// Workdir (exe dir by default) is open; outside paths need GUI approval,
// which can be remembered as a rule and deleted later.
#![cfg_attr(windows, windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Serialize, Deserialize)]
struct TokenEntry { name: String, token: String }
#[derive(Clone, Serialize, Deserialize)]
struct Rule { prefix: String, op: String } // op: read|write|exec|any
#[derive(Clone, Serialize, Deserialize)]
struct ProxyCfg { name: String, listen_port: u16, target: String }
#[derive(Clone, Serialize, Deserialize, Default)]
struct EasyTierCfg {
    network_name: String,
    secret: String,
    peers: String,      // comma separated, empty = public peer
    hostname: String,
    ipv4: String,       // empty = dhcp
}
#[derive(Clone, Serialize, Deserialize)]
struct Config {
    port: u16,
    workdir: String, // empty = exe dir
    tokens: Vec<TokenEntry>,
    rules: Vec<Rule>,
    proxies: Vec<ProxyCfg>,
    easytier: EasyTierCfg,
}
impl Default for Config {
    fn default() -> Self {
        Config { port: 27185, workdir: String::new(), tokens: vec![], rules: vec![],
                 proxies: vec![ProxyCfg { name: "Fusion MCP".into(), listen_port: 27183,
                                           target: "127.0.0.1:27182".into() }],
                 easytier: EasyTierCfg::default() }
    }
}

struct AuthReq {
    id: u64, op: String, path: String, detail: String,
    reply: Sender<bool>, // true = allow once; remember handled by GUI adding rule
}
struct Shared {
    cfg: Config,
    cfg_path: PathBuf,
    exe_dir: PathBuf,
    pending: Vec<AuthReq>,
    next_id: u64,
    log: Vec<String>,
    bind_ips: Vec<IpAddr>,
    et_child: Option<Child>,
    headless: bool,
}
impl Shared {
    fn workdir(&self) -> PathBuf {
        if self.cfg.workdir.trim().is_empty() { self.exe_dir.clone() }
        else { PathBuf::from(self.cfg.workdir.trim()) }
    }
    fn save_to_disk(&self) {
        if let Ok(s) = serde_json::to_string_pretty(&self.cfg) {
            let _ = std::fs::write(&self.cfg_path, s);
        }
    }
    fn log(&mut self, msg: String) {
        self.log.push(msg);
        if self.log.len() > 200 { self.log.drain(0..50); }
    }
}
type Sh = Arc<Mutex<Shared>>;

// EasyTier core embedded XZ-compressed into the single exe (Windows build).
// Decompressed and released to
// <exe_dir>/.EasyMuse-bin/ on first start. Source: official v2.7.2 release,
// sha256 recorded in docs/changelog.md. Linux build keeps empty (sidecar path
// still works for local testing).
// Official easytier-core v2.7.2 FULL build (v0.3.1: back from mini to
// try TCP hole punching -- mini compiles TCP punching out, and cloud UDP
// is blocked, so UDP punching cannot work from Muse cloud). Embedded
// XZ-compressed: core.exe 23.7MB -> xz 6.8MB, EasyMuse.exe ~10MB.
// Regenerate with tools/pack-assets.py after replacing
// assets/easytier-core.exe / easytier-core-linux / wintun.dll; raw
// lengths below must match.
#[cfg(windows)]
const ET_CORE_XZ: &[u8] = include_bytes!("../assets/easytier-core.exe.xz");
#[cfg(target_os = "linux")]
const ET_CORE_XZ: &[u8] = include_bytes!("../assets/easytier-core-linux.xz");
#[cfg(not(any(windows, target_os = "linux")))]
const ET_CORE_XZ: &[u8] = &[];
#[cfg(windows)]
const ET_WINTUN_XZ: &[u8] = include_bytes!("../assets/wintun.dll.xz");
#[cfg(not(windows))]
const ET_WINTUN_XZ: &[u8] = &[];
#[cfg(windows)]
const ET_CORE_RAW_LEN: u64 = 23733760;
#[cfg(not(windows))]
const ET_CORE_RAW_LEN: u64 = 7913460;
const ET_WINTUN_RAW_LEN: u64 = 427552;
const DEFAULT_PEER: &str = "tcp://public.easymuse.cn:11010";

fn gen_token() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    (0..32).map(|_| format!("{:x}", rng.gen_range(0..16))).collect()
}

/// Hide the console window of every child process. EasyMuse is a GUI
/// subsystem exe (no console of its own), so any child (ipconfig every
/// 3s, net session, cmd /C, easytier-core) would flash a black box
/// without CREATE_NO_WINDOW.
fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Virtual-network IPs we are willing to bind: Tailscale 100.64/10,
/// EasyTier default 10.144.144/24, plus loopback. Never 0.0.0.0.
fn bind_ips() -> Vec<IpAddr> {
    let mut ips = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    // Enumerate via UDP trick + hostname resolution is unreliable; use
    // interface list from /proc on linux, and on Windows parse ipconfig-free
    // approach: try binding candidates is wrong. Use getifaddrs via std?
    // std has no API; shell out cheaply.
    #[cfg(windows)]
    {
        if let Ok(out) = no_window(&mut Command::new("ipconfig")).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for tok in text.split(|c: char| !(c.is_ascii_digit() || c == '.')) {
                if let Ok(ip) = tok.parse::<Ipv4Addr>() { push_virtual(&mut ips, ip); }
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(out) = no_window(Command::new("hostname").arg("-I")).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for tok in text.split_whitespace() {
                if let Ok(ip) = tok.parse::<Ipv4Addr>() { push_virtual(&mut ips, ip); }
            }
        }
    }
    ips
}
fn push_virtual(ips: &mut Vec<IpAddr>, ip: Ipv4Addr) {
    let o = ip.octets();
    let tailscale = o[0] == 100 && (64..128).contains(&o[1]);
    let easytier = o[0] == 10 && ((o[1] == 144 && o[2] == 144) || (o[1] == 126 && o[2] == 126));
    if (tailscale || easytier) && !ips.contains(&IpAddr::V4(ip)) {
        ips.push(IpAddr::V4(ip));
    }
}

fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => { out.pop(); }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}
fn resolve(shared: &Shared, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    let joined = if p.is_absolute() { p } else { shared.workdir().join(p) };
    normalize(&joined)
}
fn inside_workdir(shared: &Shared, path: &Path) -> bool {
    let wd = normalize(&shared.workdir());
    path.starts_with(&wd)
}

/// Returns true if allowed. Outside workdir: rule match, else GUI approval.
fn authorize(sh: &Sh, op: &str, path: &Path, detail: &str) -> bool {
    let (tx, rx) = channel::<bool>();
    {
        let mut s = sh.lock().unwrap();
        if inside_workdir(&s, path) { return true; }
        let pstr = path.to_string_lossy().to_string();
        if s.cfg.rules.iter().any(|r| (r.op == op || r.op == "any") && pstr.starts_with(&r.prefix)) {
            return true;
        }
        if s.headless {
            s.log(format!("DENY (headless, outside workdir) {op} {pstr}"));
            return false;
        }
        s.next_id += 1;
        let id = s.next_id;
        s.log(format!("AUTH? {op} {pstr}"));
        s.pending.push(AuthReq { id, op: op.into(), path: pstr, detail: detail.into(), reply: tx });
    }
    rx.recv_timeout(Duration::from_secs(120)).unwrap_or(false)
}

fn check_token(sh: &Sh, req: &tiny_http::Request) -> bool {
    let mut given = String::new();
    for h in req.headers() {
        let f = h.field.as_str().to_ascii_lowercase();
        if f == "x-muse-token" { given = h.value.as_str().to_string(); }
        if f == "authorization" {
            given = h.value.as_str().trim_start_matches("Bearer ").to_string();
        }
    }
    if given.is_empty() { return false; }
    let s = sh.lock().unwrap();
    s.cfg.tokens.iter().any(|t| {
        t.token.len() == given.len()
            && t.token.bytes().zip(given.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
    })
}

fn respond_json(req: tiny_http::Request, code: u32, body: serde_json::Value) {
    let data = body.to_string();
    let resp = tiny_http::Response::from_string(data)
        .with_status_code(code)
        .with_header(tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap());
    let _ = req.respond(resp);
}
fn query(url: &str, key: &str) -> String {
    let Some(q) = url.split('?').nth(1) else { return String::new() };
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key { return percent_decode(v); }
        }
    }
    String::new()
}
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v); i += 3; continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn handle(sh: &Sh, mut req: tiny_http::Request) {
    let url = req.url().to_string();
    let path_only = url.split('?').next().unwrap_or("").to_string();
    let method = req.method().as_str().to_string();
    if path_only == "/health" {
        let s = sh.lock().unwrap();
        return respond_json(req, 200, serde_json::json!({
            "ok": true, "app": "EasyMuse", "version": env!("CARGO_PKG_VERSION"),
            "workdir": s.workdir().to_string_lossy(),
            "bind": s.bind_ips.iter().map(|i| i.to_string()).collect::<Vec<_>>(),
        }));
    }
    if !check_token(sh, &req) {
        return respond_json(req, 401, serde_json::json!({"error": "bad token"}));
    }
    match (method.as_str(), path_only.as_str()) {
        ("GET", "/list") => {
            let raw = query(&url, "path");
            let (p, wd) = { let s = sh.lock().unwrap(); (resolve(&s, if raw.is_empty() { "." } else { &raw }), s.workdir()) };
            if !authorize(sh, "read", &p, "list directory") {
                return respond_json(req, 403, serde_json::json!({"error": "not authorized"}));
            }
            match std::fs::read_dir(&p) {
                Ok(rd) => {
                    let entries: Vec<_> = rd.flatten().map(|e| {
                        let md = e.metadata().ok();
                        serde_json::json!({
                            "name": e.file_name().to_string_lossy(),
                            "dir": md.as_ref().map(|m| m.is_dir()).unwrap_or(false),
                            "size": md.map(|m| m.len()).unwrap_or(0),
                        })
                    }).collect();
                    respond_json(req, 200, serde_json::json!({
                        "path": p.to_string_lossy(), "workdir": wd.to_string_lossy(),
                        "entries": entries }))
                }
                Err(e) => respond_json(req, 404, serde_json::json!({"error": e.to_string()})),
            }
        }
        ("GET", "/read") => {
            let raw = query(&url, "path");
            let p = { let s = sh.lock().unwrap(); resolve(&s, &raw) };
            if !authorize(sh, "read", &p, "read file") {
                return respond_json(req, 403, serde_json::json!({"error": "not authorized"}));
            }
            match std::fs::read(&p) {
                Ok(data) => {
                    let resp = tiny_http::Response::from_data(data);
                    let _ = req.respond(resp);
                }
                Err(e) => respond_json(req, 404, serde_json::json!({"error": e.to_string()})),
            }
        }
        ("PUT", "/write") | ("POST", "/write") => {
            let raw = query(&url, "path");
            let p = { let s = sh.lock().unwrap(); resolve(&s, &raw) };
            if !authorize(sh, "write", &p, "write file") {
                return respond_json(req, 403, serde_json::json!({"error": "not authorized"}));
            }
            let mut data = Vec::new();
            if req.as_reader().take(500 * 1024 * 1024).read_to_end(&mut data).is_err() {
                return respond_json(req, 400, serde_json::json!({"error": "read body failed"}));
            }
            if let Some(parent) = p.parent() { let _ = std::fs::create_dir_all(parent); }
            let tmp = p.with_extension("EasyMuse-tmp");
            let ok = std::fs::write(&tmp, &data).and_then(|_| std::fs::rename(&tmp, &p));
            match ok {
                Ok(_) => {
                    sh.lock().unwrap().log(format!("WRITE {} ({} bytes)", p.display(), data.len()));
                    respond_json(req, 200, serde_json::json!({
                        "ok": true, "path": p.to_string_lossy(), "size": data.len() }))
                }
                Err(e) => respond_json(req, 500, serde_json::json!({"error": e.to_string()})),
            }
        }
        ("POST", "/exec") => {
            let mut body = String::new();
            let _ = req.as_reader().take(1024 * 1024).read_to_string(&mut body);
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let cmd = v["command"].as_str().unwrap_or("").to_string();
            let cwd_raw = v["cwd"].as_str().unwrap_or(".").to_string();
            let timeout = v["timeout_secs"].as_u64().unwrap_or(120).min(3600);
            if cmd.is_empty() {
                return respond_json(req, 400, serde_json::json!({"error": "command required"}));
            }
            let cwd = { let s = sh.lock().unwrap(); resolve(&s, &cwd_raw) };
            if !authorize(sh, "exec", &cwd, &cmd) {
                return respond_json(req, 403, serde_json::json!({"error": "not authorized"}));
            }
            sh.lock().unwrap().log(format!("EXEC ({}) {cmd}", cwd.display()));
            let mut command = if cfg!(windows) {
                let mut c = Command::new("cmd"); c.args(["/C", &cmd]); c
            } else {
                let mut c = Command::new("sh"); c.args(["-c", &cmd]); c
            };
            let child = no_window(&mut command).current_dir(&cwd)
                .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
            match child {
                Ok(mut child) => {
                    let start = Instant::now();
                    loop {
                        match child.try_wait() {
                            Ok(Some(_)) => break,
                            Ok(None) => {
                                if start.elapsed() > Duration::from_secs(timeout) {
                                    let _ = child.kill();
                                    return respond_json(req, 200, serde_json::json!({
                                        "ok": false, "error": "timeout", "timeout_secs": timeout }));
                                }
                                std::thread::sleep(Duration::from_millis(50));
                            }
                            Err(e) => return respond_json(req, 500,
                                serde_json::json!({"error": e.to_string()})),
                        }
                    }
                    let out = child.wait_with_output().unwrap();
                    let cap = |b: &[u8]| String::from_utf8_lossy(&b[..b.len().min(200_000)]).to_string();
                    respond_json(req, 200, serde_json::json!({
                        "ok": out.status.success(),
                        "exit_code": out.status.code(),
                        "stdout": cap(&out.stdout), "stderr": cap(&out.stderr) }))
                }
                Err(e) => respond_json(req, 500, serde_json::json!({"error": e.to_string()})),
            }
        }
        _ => respond_json(req, 404, serde_json::json!({"error": "not found"})),
    }
}

fn start_server(sh: &Sh) {
    // Watcher: re-scan virtual IPs every 3s so an EasyTier network started
    // after EasyMuse gets bound without restarting the app.
    let shw = sh.clone();
    std::thread::spawn(move || {
        let mut bound: HashSet<IpAddr> = HashSet::new();
        loop {
            let ips = bind_ips();
            {
                let mut s = shw.lock().unwrap();
                if s.bind_ips != ips {
                    s.log(format!("virtual IPs: {}",
                        ips.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ")));
                    s.bind_ips = ips.clone();
                }
            }
            for ip in ips {
                if bound.insert(ip) { serve_on(&shw, ip); }
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });
}
fn serve_on(sh: &Sh, ip: IpAddr) {
    let port = sh.lock().unwrap().cfg.port;
    for ip in [ip] {
        let addr = format!("{ip}:{port}");
        match tiny_http::Server::http(&addr) {
            Ok(server) => {
                sh.lock().unwrap().log(format!("listening http://{addr}"));
                let sh2 = sh.clone();
                std::thread::spawn(move || {
                    for req in server.incoming_requests() {
                        let sh3 = sh2.clone();
                        std::thread::spawn(move || handle(&sh3, req));
                    }
                });
            }
            Err(e) => sh.lock().unwrap().log(format!("bind {addr} failed: {e}")),
        }
    }
}

/// Raw TCP proxy listeners (virtual IPs + loopback only). Re-checked every
/// second so GUI add/delete takes effect without restart.
fn start_proxies(sh: &Sh) {
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        let mut running: HashSet<(u16, IpAddr)> = HashSet::new();
        loop {
            let (proxies, ips) = {
                let s = sh2.lock().unwrap();
                (s.cfg.proxies.clone(), s.bind_ips.clone())
            };
            for p in &proxies {
                for ip in &ips {
                    if !running.insert((p.listen_port, *ip)) { continue; }
                    let addr = format!("{ip}:{}", p.listen_port);
                    match TcpListener::bind(&addr) {
                        Ok(listener) => {
                            sh2.lock().unwrap().log(format!(
                                "proxy {} {addr} -> {}", p.name, p.target));
                            let (sh3, target, port) =
                                (sh2.clone(), p.target.clone(), p.listen_port);
                            std::thread::spawn(move || {
                                listener.set_nonblocking(true).ok();
                                loop {
                                    // stop if proxy removed from config
                                    let still = sh3.lock().unwrap().cfg.proxies
                                        .iter().any(|x| x.listen_port == port);
                                    if !still { break; }
                                    match listener.accept() {
                                        Ok((mut client, _)) => {
                                            let target = target.clone();
                                            std::thread::spawn(move || {
                                                if let Ok(mut up) = TcpStream::connect(&target) {
                                                    let mut c2 = client.try_clone().unwrap();
                                                    let mut u2 = up.try_clone().unwrap();
                                                    let t = std::thread::spawn(move || {
                                                        let _ = std::io::copy(&mut c2, &mut u2);
                                                        let _ = u2.shutdown(std::net::Shutdown::Write);
                                                    });
                                                    let _ = std::io::copy(&mut up, &mut client);
                                                    let _ = client.shutdown(std::net::Shutdown::Write);
                                                    let _ = t.join();
                                                }
                                            });
                                        }
                                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                            std::thread::sleep(Duration::from_millis(200));
                                        }
                                        Err(_) => break,
                                    }
                                }
                            });
                        }
                        Err(e) => sh2.lock().unwrap().log(format!("proxy bind {addr} failed: {e}")),
                    }
                }
            }
            running.retain(|(port, _)| proxies.iter().any(|p| p.listen_port == *port));
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

fn easytier_exe(shared: &Shared) -> PathBuf {
    #[cfg(windows)]
    { let core = shared.exe_dir.join("easytier-core.exe");
      if core.exists() { core } else { shared.exe_dir.join("easytier-mini.exe") } }
    #[cfg(not(windows))]
    { let core = shared.exe_dir.join("easytier-core");
      if core.exists() { core } else { shared.exe_dir.join("easytier-mini") } }
}

/// Release embedded easytier-core (full, TCP hole punching) + wintun.dll to .EasyMuse-bin/ (rewrite
/// only when size differs). Returns the exe path to run.
fn ensure_easytier(shared: &Shared) -> Result<PathBuf, String> {
    if ET_CORE_XZ.is_empty() {
        let exe = easytier_exe(shared);
        if exe.exists() { return Ok(exe); }
        return Err("embedded EasyTier not in this build and no easytier-core.exe beside EasyMuse.exe".into());
    }
    let dir = shared.exe_dir.join(".EasyMuse-bin");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let files: &[(&str, &[u8], u64)] = &[("easytier-core.exe", ET_CORE_XZ, ET_CORE_RAW_LEN),
                                ("wintun.dll", ET_WINTUN_XZ, ET_WINTUN_RAW_LEN)];
    #[cfg(not(windows))]
    let files: &[(&str, &[u8], u64)] = &[("easytier-core", ET_CORE_XZ, ET_CORE_RAW_LEN)];
    for (name, xz, raw_len) in files.iter().copied() {
        let path = dir.join(name);
        let stale = std::fs::metadata(&path).map(|m| m.len() != raw_len).unwrap_or(true);
        if stale {
            let mut data = Vec::with_capacity(raw_len as usize);
            lzma_rs::xz_decompress(&mut std::io::Cursor::new(xz), &mut data)
                .map_err(|e| format!("decompress {name}: {e:?}"))?;
            if data.len() as u64 != raw_len {
                return Err(format!("decompress {name}: size {} != {raw_len}", data.len()));
            }
            let tmp = dir.join(format!("{name}.tmp"));
            std::fs::write(&tmp, &data).map_err(|e| format!("release {name}: {e}"))?;
            std::fs::rename(&tmp, &path).map_err(|e| format!("release {name}: {e}"))?;
        }
    }
    #[cfg(windows)] { Ok(dir.join("easytier-core.exe")) }
    #[cfg(not(windows))]
    { let p = dir.join("easytier-core");
      #[cfg(unix)] { use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)); }
      Ok(p) }
}

fn is_admin() -> bool {
    #[cfg(windows)]
    {
        no_window(Command::new("net").arg("session"))
            .stdout(Stdio::null()).stderr(Stdio::null())
            .status().map(|s| s.success()).unwrap_or(false)
    }
    #[cfg(not(windows))]
    { true }
}

// --- pairing code: one line, base64url(JSON{network,secret,peers,token,port})
fn b64url_encode(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 { out.push(T[(n >> 6) as usize & 63] as char); }
        if chunk.len() > 2 { out.push(T[n as usize & 63] as char); }
    }
    out
}
fn pairing_code(shared: &Shared) -> String {
    let et = &shared.cfg.easytier;
    let peers = if et.peers.trim().is_empty() { DEFAULT_PEER.to_string() } else { et.peers.trim().to_string() };
    let token = shared.cfg.tokens.first().map(|t| t.token.clone()).unwrap_or_default();
    let v = serde_json::json!({
        "v": 1, "app": "EasyMuse",
        "network_name": et.network_name.trim(),
        "secret": et.secret.trim(),
        "peers": peers, "token": token, "port": shared.cfg.port,
    });
    format!("EasyMuse://pair/{}", b64url_encode(v.to_string().as_bytes()))
}
/// TOML config for easytier-core (full; TCP hole punching on by default).
fn easytier_toml(et: &EasyTierCfg) -> String {
    let peers: Vec<&str> = et.peers.split(',').map(|x| x.trim()).filter(|x| !x.is_empty()).collect();
    let peers: Vec<&str> = if peers.is_empty() { vec![DEFAULT_PEER] } else { peers };
    let q = |v: &str| serde_json::to_string(v).unwrap_or_else(|_| "\"\"".into());
    let mut toml = String::from("instance_name = \"EasyMuse\"\n");
    if !et.hostname.trim().is_empty() {
        toml += &format!("hostname = {}\n", q(et.hostname.trim()));
    }
    if et.ipv4.trim().is_empty() {
        toml += "dhcp = true\n";
    } else {
        toml += &format!("ipv4 = {}\n", q(et.ipv4.trim()));
    }
    toml += "listeners = [\"tcp://0.0.0.0:11010\", \"udp://0.0.0.0:11010\"]\n";
    toml += &format!("[network_identity]\nnetwork_name = {}\nnetwork_secret = {}\n",
                     q(et.network_name.trim()), q(et.secret.trim()));
    for peer in peers {
        toml += &format!("[[peer]]\nuri = {}\n", q(peer));
    }
    toml
}

fn start_easytier(sh: &Sh) -> Result<(), String> {
    let mut s = sh.lock().unwrap();
    if s.et_child.is_some() { return Err("already running".into()); }
    let exe = ensure_easytier(&s)?;
    let et = s.cfg.easytier.clone();
    if et.network_name.trim().is_empty() || et.secret.trim().is_empty() {
        return Err("network name / secret required".into());
    }
    // easytier-core takes --config <TOML> (same file mini used). The file holds the network
    // secret; it lives in .EasyMuse-bin/, same trust as EasyMuse.json.
    let toml = easytier_toml(&et);
    let cfg_path = exe.parent().unwrap_or(&s.exe_dir).join("EasyMuse-et.toml");
    std::fs::write(&cfg_path, toml).map_err(|e| format!("write {}: {e}", cfg_path.display()))?;
    let mut cmd = Command::new(&exe);
    cmd.arg("--config").arg(&cfg_path);
    cmd.current_dir(exe.parent().unwrap_or(&s.exe_dir)).stdout(Stdio::null()).stderr(Stdio::null());
    match no_window(&mut cmd).spawn() {
        Ok(child) => { s.et_child = Some(child); s.log("EasyTier started".into()); Ok(()) }
        Err(e) => Err(e.to_string()),
    }
}
fn stop_easytier(sh: &Sh) {
    let mut s = sh.lock().unwrap();
    if let Some(mut c) = s.et_child.take() { let _ = c.kill(); s.log("EasyTier stopped".into()); }
}

// ---------------- GUI ----------------
struct App {
    sh: Sh,
    tab: usize,
    new_token_name: String,
    last_token: String,
    proxy_name: String,
    proxy_port: String,
    proxy_target: String,
    status: String,
    pair_code: String,
#[cfg(windows)] _tray: Option<tray_icon::TrayIcon>,
}
impl App {
    fn save_cfg(&self) { self.sh.lock().unwrap().save_to_disk(); }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(500));
        // Tray events are handled via set_event_handler (see make_tray):
        // polling try_recv here never fires while the window is hidden,
        // because eframe stops calling update() and the loop sleeps.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        // pending authorization popups
        let pending_info: Vec<(u64, String, String, String)> = {
            let s = self.sh.lock().unwrap();
            s.pending.iter().map(|p| (p.id, p.op.clone(), p.path.clone(), p.detail.clone())).collect()
        };
        for (id, op, path, detail) in pending_info {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            let mut decision: Option<Option<bool>> = None; // Some(Some(remember)) allow, Some(None) deny
            egui::Window::new(format!("授权请求 #{id}"))
                .collapsible(false).resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!("操作: {op}"));
                    ui.label(format!("路径: {path}"));
                    if !detail.is_empty() && detail != path { ui.label(format!("详情: {detail}")); }
                    ui.label("此路径在工作目录外。");
                    ui.horizontal(|ui| {
                        if ui.button("允许一次").clicked() { decision = Some(Some(false)); }
                        if ui.button("允许并记住").clicked() { decision = Some(Some(true)); }
                        if ui.button("拒绝").clicked() { decision = Some(None); }
                    });
                });
            if let Some(d) = decision {
                let mut s = self.sh.lock().unwrap();
                if let Some(pos) = s.pending.iter().position(|p| p.id == id) {
                    let req = s.pending.remove(pos);
                    match d {
                        Some(remember) => {
                            if remember {
                                s.cfg.rules.push(Rule { prefix: req.path.clone(), op: req.op.clone() });
                                s.save_to_disk();
                            }
                            let _ = req.reply.send(true);
                        }
                        None => { let _ = req.reply.send(false); }
                    }
                }
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("EasyMuse");
                ui.label(env!("CARGO_PKG_VERSION"));
            });
            ui.horizontal(|ui| {
                for (i, name) in ["状态", "授权", "代理", "EasyTier", "日志"].iter().enumerate() {
                    if ui.selectable_label(self.tab == i, *name).clicked() { self.tab = i; }
                }
            });
            ui.separator();
            match self.tab {
                0 => {
                    let (wd, port, ips, ntok) = {
                        let s = self.sh.lock().unwrap();
                        (s.workdir(), s.cfg.port,
                         s.bind_ips.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", "),
                         s.cfg.tokens.len())
                    };
                    ui.label(format!("工作目录: {}", wd.display()));
                    ui.label("(默认程序所在目录，目录内操作直接放行)");
                    ui.label(format!("监听: {ips} : {port}"));
                    ui.label(format!("Token 数: {ntok}"));
                    if ntok == 0 { ui.colored_label(egui::Color32::RED, "还没有 Token，去「授权」页添加"); }
                    ui.label("关闭窗口 = 最小化到托盘，托盘菜单可退出。");
                    if !self.status.is_empty() { ui.label(&self.status); }
                }
                1 => {
                    ui.heading("Token 授权");
                    ui.horizontal(|ui| {
                        ui.label("名称:");
                        ui.text_edit_singleline(&mut self.new_token_name);
                        if ui.button("添加").clicked() {
                            let name = if self.new_token_name.trim().is_empty() {
                                "default".to_string()
                            } else { self.new_token_name.trim().to_string() };
                            let tok = gen_token();
                            self.last_token = tok.clone();
                            self.sh.lock().unwrap().cfg.tokens.push(TokenEntry { name, token: tok });
                            self.save_cfg();
                            self.new_token_name.clear();
                        }
                    });
                    if !self.last_token.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label("新 Token (发给蕊蕊，只显示这一次完整值):");
                        });
                        ui.text_edit_singleline(&mut self.last_token.clone());
                        if ui.button("复制").clicked() {
                            ctx.copy_text(self.last_token.clone());
                        }
                    }
                    let tokens: Vec<(String, String)> = {
                        let s = self.sh.lock().unwrap();
                        s.cfg.tokens.iter().map(|t| (t.name.clone(),
                            format!("{}…{}", &t.token[..4.min(t.token.len())],
                                    &t.token[t.token.len().saturating_sub(4)..]))).collect()
                    };
                    let mut del: Option<usize> = None;
                    for (i, (name, masked)) in tokens.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!("{name}  {masked}"));
                            if ui.button("删除").clicked() { del = Some(i); }
                        });
                    }
                    if let Some(i) = del {
                        self.sh.lock().unwrap().cfg.tokens.remove(i);
                        self.save_cfg();
                    }
                    ui.separator();
                    ui.heading("已记住的目录外授权");
                    let rules: Vec<(String, String)> = {
                        let s = self.sh.lock().unwrap();
                        s.cfg.rules.iter().map(|r| (r.op.clone(), r.prefix.clone())).collect()
                    };
                    if rules.is_empty() { ui.label("(无)"); }
                    let mut delr: Option<usize> = None;
                    for (i, (op, prefix)) in rules.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!("[{op}] {prefix}"));
                            if ui.button("删除").clicked() { delr = Some(i); }
                        });
                    }
                    if let Some(i) = delr {
                        self.sh.lock().unwrap().cfg.rules.remove(i);
                        self.save_cfg();
                    }
                }
                2 => {
                    ui.heading("本地 TCP 代理 (转发到 127.0.0.1 服务)");
                    ui.label("例: Fusion MCP 27183 -> 127.0.0.1:27182。只绑虚拟网卡+本机。");
                    let proxies: Vec<ProxyCfg> = self.sh.lock().unwrap().cfg.proxies.clone();
                    let mut del: Option<usize> = None;
                    for (i, p) in proxies.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!("{} :{} -> {}", p.name, p.listen_port, p.target));
                            if ui.button("删除").clicked() { del = Some(i); }
                        });
                    }
                    if let Some(i) = del {
                        self.sh.lock().unwrap().cfg.proxies.remove(i);
                        self.save_cfg();
                    }
                    ui.horizontal(|ui| {
                        ui.label("名称:"); ui.text_edit_singleline(&mut self.proxy_name);
                    });
                    ui.horizontal(|ui| {
                        ui.label("监听端口:"); ui.text_edit_singleline(&mut self.proxy_port);
                        ui.label("目标:"); ui.text_edit_singleline(&mut self.proxy_target);
                    });
                    if ui.button("添加代理").clicked() {
                        if let Ok(port) = self.proxy_port.trim().parse::<u16>() {
                            self.sh.lock().unwrap().cfg.proxies.push(ProxyCfg {
                                name: self.proxy_name.clone(), listen_port: port,
                                target: self.proxy_target.trim().to_string() });
                            self.save_cfg();
                            self.status = "代理已添加，1 秒内生效".into();
                        } else {
                            self.status = "端口不对".into();
                        }
                    }
                }
                3 => {
                    ui.heading("EasyTier 一键开局");
                    ui.label("核心已内置在 EasyMuse.exe 里，一个文件就行，不用再放 easytier-core.exe。");
                    if !is_admin() {
                        ui.colored_label(egui::Color32::YELLOW,
                            "当前不是管理员运行：建虚拟网卡可能失败。右键 EasyMuse.exe → 以管理员身份运行。");
                    }
                    let (et, running) = {
                        let s = self.sh.lock().unwrap();
                        (s.cfg.easytier.clone(), s.et_child.is_some())
                    };
                    let mut et2 = et.clone();
                    ui.horizontal(|ui| {
                        ui.label("网络名 (自己定一个，蕊蕊用同一个才能组网):");
                        ui.text_edit_singleline(&mut et2.network_name);
                    });
                    if ui.add_enabled(!running, egui::Button::new("一键开局 (生成密钥 + 启动组网 + 生成配对码)")).clicked() {
                        let mut s = self.sh.lock().unwrap();
                        if !et2.network_name.trim().is_empty() {
                            s.cfg.easytier.network_name = et2.network_name.trim().to_string();
                        }
                        if s.cfg.easytier.network_name.trim().is_empty() {
                            s.cfg.easytier.network_name = format!("muse-{}", &gen_token()[..6]);
                        }
                        if s.cfg.easytier.secret.trim().is_empty() {
                            s.cfg.easytier.secret = gen_token();
                        }
                        if s.cfg.easytier.peers.trim().is_empty() {
                            s.cfg.easytier.peers = DEFAULT_PEER.to_string();
                        }
                        if s.cfg.tokens.is_empty() {
                            let tok = gen_token();
                            s.cfg.tokens.push(TokenEntry { name: "pairing".into(), token: tok });
                        }
                        s.save_to_disk();
                        self.pair_code = pairing_code(&s);
                        drop(s);
                        self.status = match start_easytier(&self.sh) {
                            Ok(_) => "已开局，EasyTier 启动中。把下面一行配对码发给蕊蕊，她粘贴即可加入。".into(),
                            Err(e) => format!("配对码已生成，但启动失败: {e}"),
                        };
                    }
                    if self.pair_code.is_empty() && !et.network_name.trim().is_empty() && !et.secret.trim().is_empty() {
                        self.pair_code = pairing_code(&self.sh.lock().unwrap());
                    }
                    if !self.pair_code.is_empty() {
                        ui.label("配对码 (一行，含网络名+ET密钥+节点+Token，发给蕊蕊):");
                        ui.text_edit_singleline(&mut self.pair_code.clone());
                        if ui.button("复制配对码").clicked() {
                            ctx.copy_text(self.pair_code.clone());
                            self.status = "配对码已复制".into();
                        }
                    }
                    if running {
                        ui.label("EasyTier 运行中。组网成功后虚拟 IP 自动绑上，不用重启 EasyMuse。");
                        if ui.button("停止 EasyTier").clicked() { stop_easytier(&self.sh); }
                    }
                    ui.separator();
                    ui.label("高级 (一般不用改):");
                    egui::Grid::new("et").show(ui, |ui| {
                        ui.label("网络密钥:"); ui.text_edit_singleline(&mut et2.secret); ui.end_row();
                        ui.label("节点 (逗号分隔):"); ui.text_edit_singleline(&mut et2.peers); ui.end_row();
                        ui.label("主机名:"); ui.text_edit_singleline(&mut et2.hostname); ui.end_row();
                        ui.label("虚拟 IP (空=自动):"); ui.text_edit_singleline(&mut et2.ipv4); ui.end_row();
                    });
                    if et2.network_name != et.network_name || et2.secret != et.secret
                        || et2.peers != et.peers || et2.hostname != et.hostname
                        || et2.ipv4 != et.ipv4 {
                        self.sh.lock().unwrap().cfg.easytier = et2;
                        self.save_cfg();
                        self.pair_code.clear();
                    }
                    if !running && ui.button("按高级设置启动").clicked() {
                        self.status = match start_easytier(&self.sh) {
                            Ok(_) => "EasyTier 已启动".into(),
                            Err(e) => e,
                        };
                    }
                    if !self.status.is_empty() { ui.label(&self.status); }
                }
                _ => {
                    let log = self.sh.lock().unwrap().log.clone();
                    egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                        for line in &log { ui.label(line); }
                    });
                }
            }
        });
    }
}

/// 32x32 RGBA app icon (blue rounded square, white sync arrows), same artwork
/// as assets/EasyMuse.ico embedded in the exe resources.
const ICON32: &[u8] = include_bytes!("../assets/icon32.rgba");

#[cfg(windows)]
fn show_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

/// Create the tray icon. Must be called from inside the eframe creation
/// callback (event loop running), and events must go through
/// set_event_handler: the handler runs on the tray window proc and wakes
/// the egui loop via the Context, so 打开/退出 also work while the main
/// window is hidden in the tray (update() is not called then).
#[cfg(windows)]
fn make_tray(ctx: egui::Context, sh: Sh) -> Option<tray_icon::TrayIcon> {
    use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
    let menu = Menu::new();
    let open = MenuItem::with_id("open", "打开 EasyMuse", true, None);
    let quit = MenuItem::with_id("quit", "退出", true, None);
    let _ = menu.append(&open);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit);

    let ctx_menu = ctx.clone();
    let sh_menu = sh.clone();
    tray_icon::menu::MenuEvent::set_event_handler(Some(move |ev: tray_icon::menu::MenuEvent| {
        match ev.id.0.as_str() {
            "open" => show_window(&ctx_menu),
            "quit" => {
                stop_easytier(&sh_menu);
                std::process::exit(0);
            }
            _ => {}
        }
    }));
    let ctx_click = ctx.clone();
    tray_icon::TrayIconEvent::set_event_handler(Some(move |ev: tray_icon::TrayIconEvent| {
        use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
        let open_it = match ev {
            TrayIconEvent::Click { button: MouseButton::Left,
                                   button_state: MouseButtonState::Up, .. } => true,
            TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => true,
            _ => false,
        };
        if open_it { show_window(&ctx_click); }
    }));

    let icon = match tray_icon::Icon::from_rgba(ICON32.to_vec(), 32, 32) {
        Ok(i) => i,
        Err(e) => {
            sh.lock().unwrap().log(format!("tray icon create failed: {e}"));
            return None;
        }
    };
    match tray_icon::TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("EasyMuse")
        .with_icon(icon)
        .with_menu_on_left_click(false)
        .build()
    {
        Ok(tray) => {
            sh.lock().unwrap().log("tray icon ready".into());
            Some(tray)
        }
        Err(e) => {
            sh.lock().unwrap().log(format!("tray icon build failed: {e}"));
            None
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let headless = args.iter().any(|a| a == "--serve");
    let exe_dir = std::env::current_exe().ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let cfg_path = exe_dir.join("EasyMuse.json");
    let mut cfg: Config = std::fs::read_to_string(&cfg_path).ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    // CLI overrides (testing)
    for w in args.windows(2) {
        match w[0].as_str() {
            "--port" => if let Ok(p) = w[1].parse() { cfg.port = p; },
            "--workdir" => cfg.workdir = w[1].clone(),
            "--token" => cfg.tokens.push(TokenEntry { name: "cli".into(), token: w[1].clone() }),
            _ => {}
        }
    }
    let shared = Arc::new(Mutex::new(Shared {
        cfg, cfg_path, exe_dir, pending: vec![], next_id: 0, log: vec![],
        bind_ips: bind_ips(), et_child: None, headless,
    }));
    if shared.lock().unwrap().cfg.tokens.is_empty() && !headless {
        let tok = gen_token();
        let mut s = shared.lock().unwrap();
        s.cfg.tokens.push(TokenEntry { name: "default".into(), token: tok.clone() });
        s.save_to_disk();
        s.log(format!("first token generated: {tok}"));
    }
    start_server(&shared);
    start_proxies(&shared);

    if headless {
        loop { std::thread::sleep(Duration::from_secs(3600)); }
    }
    #[cfg(windows)] let sh_for_tray = shared.clone();
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut app = App {
        sh: shared, tab: 0, new_token_name: String::new(), last_token: String::new(),
        proxy_name: String::new(), proxy_port: String::new(),
        proxy_target: "127.0.0.1:".into(), status: String::new(), pair_code: String::new(),
        #[cfg(windows)] _tray: None,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([460.0, 420.0])
            .with_title("EasyMuse")
            .with_icon(egui::IconData {
                rgba: ICON32.to_vec(), width: 32, height: 32,
            }),
        ..Default::default()
    };
    let _ = eframe::run_native("EasyMuse", options, Box::new(move |cc| {
        setup_cjk_font(&cc.egui_ctx);
        #[cfg(windows)]
        { app._tray = make_tray(cc.egui_ctx.clone(), sh_for_tray); }
        Ok(Box::new(app))
    }));
}

// egui's bundled default font has no CJK glyphs (Chinese shows as tofu boxes).
// Load a system Chinese font at startup and make it the preferred family font.
// Windows: Microsoft YaHei, falling back to SimHei / SimSun / DengXian.
// Linux paths are for local verification only.
fn setup_cjk_font(ctx: &egui::Context) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        let windir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let fonts = windir.join("Fonts");
        for name in ["msyh.ttc", "simhei.ttf", "simsun.ttc", "Deng.ttf", "msjh.ttc"] {
            candidates.push(fonts.join(name));
        }
    }
    #[cfg(not(windows))]
    {
        for p in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/arphic/uming.ttc",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }
    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cjk".to_owned(),
                egui::FontData::from_owned(bytes),
            );
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, "cjk".to_owned());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
    // No system CJK font found: keep egui defaults rather than failing to start.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xz_roundtrip() {
        let raw = b"EasyMuse easytier-core payload".repeat(100);
        let mut packed = Vec::new();
        lzma_rs::xz_compress(&mut std::io::Cursor::new(&raw), &mut packed).unwrap();
        let mut out = Vec::new();
        lzma_rs::xz_decompress(&mut std::io::Cursor::new(&packed), &mut out).unwrap();
        assert_eq!(out, raw);
    }

    #[test]
    fn toml_dhcp_and_default_peer() {
        let et = EasyTierCfg { network_name: "net".into(), secret: "s3cret".into(),
                               ..Default::default() };
        let t = easytier_toml(&et);
        assert!(t.contains("dhcp = true"));
        assert!(t.contains("network_name = \"net\""));
        assert!(t.contains(DEFAULT_PEER));
        assert!(t.contains("tcp://0.0.0.0:11010"));
    }

    #[test]
    fn toml_static_ipv4_and_peers() {
        let et = EasyTierCfg { network_name: "n".into(), secret: "x".into(),
                               peers: "tcp://a:11010, udp://b:11010".into(),
                               hostname: "pc".into(), ipv4: "10.126.126.9".into() };
        let t = easytier_toml(&et);
        assert!(t.contains("ipv4 = \"10.126.126.9\""));
        assert!(t.contains("hostname = \"pc\""));
        assert_eq!(t.matches("[[peer]]").count(), 2);
    }
}
