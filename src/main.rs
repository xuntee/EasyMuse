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
    #[serde(default)]
    auto_start: bool, // start EasyTier on app launch
    #[serde(default = "default_true")]
    show_log: bool,   // show 日志 in nav
}
fn default_true() -> bool { true }
impl Default for Config {
    fn default() -> Self {
        Config { port: 27185, workdir: String::new(), tokens: vec![], rules: vec![],
                 proxies: vec![ProxyCfg { name: "Fusion MCP".into(), listen_port: 27183,
                                           target: "127.0.0.1:27182".into() }],
                 easytier: EasyTierCfg::default(), auto_start: false, show_log: true }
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
    et_started_at: Option<Instant>,
    et_error: String,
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
    // Virtual NIC name EM_<network suffix> (user spec), e.g. muse-85c726
    // -> EM_85c726. Must live under [flags]: top-level dev_name is silently
    // dropped by easytier-core (verified: normalized config log shows it
    // only under [flags]; top-level gave tun dev="et_1" on Windows).
    let suffix: String = et.network_name.trim().rsplit('-').next().unwrap_or("")
        .chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
    if !suffix.is_empty() {
        toml += &format!("[flags]\ndev_name = {}\n", q(&format!("EM_{suffix}")));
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
    // Full easytier-core takes -c/--config-file <TOML> (mini took --config;
    // passing that to core fails: unexpected argument '--config'). The file
    // holds the network secret; it lives in .EasyMuse-bin/, same trust as
    // EasyMuse.json.
    let toml = easytier_toml(&et);
    let cfg_path = exe.parent().unwrap_or(&s.exe_dir).join("EasyMuse-et.toml");
    std::fs::write(&cfg_path, toml).map_err(|e| format!("write {}: {e}", cfg_path.display()))?;
    let mut cmd = Command::new(&exe);
    cmd.arg("--config-file").arg(&cfg_path);
    cmd.current_dir(exe.parent().unwrap_or(&s.exe_dir))
        .stdout(Stdio::piped()).stderr(Stdio::piped());
    match no_window(&mut cmd).spawn() {
        Ok(mut child) => {
            s.et_started_at = Some(Instant::now());
            s.et_error.clear();
            s.log(format!("EasyTier started (pid {})", child.id()));
            if !is_admin() {
                s.log("WARN: not admin, TUN virtual NIC creation will likely fail".into());
            }
            // Capture core stdout/stderr into log page (was Stdio::null,
            // so failures were invisible).
            let sh2 = sh.clone();
            for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>),
                         child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)]
                .into_iter().flatten() {
                let sh3 = sh2.clone();
                std::thread::spawn(move || {
                    use std::io::BufRead;
                    for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
                        let low = line.to_ascii_lowercase();
                        let mut s = sh3.lock().unwrap();
                        if !low.contains(" info ")
                            && (low.contains("error") || low.contains("failed")
                                || low.contains("permission denied")) {
                            s.et_error = line.clone();
                        }
                        s.log(format!("[et] {line}"));
                    }
                });
            }
            s.et_child = Some(child);
            drop(s);
            // TUN / virtual-IP watchdog: if no virtual IP in 20s, say why.
            let sh4 = sh.clone();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    std::thread::sleep(Duration::from_secs(1));
                    let s = sh4.lock().unwrap();
                    if s.et_child.is_none() { return; }
                    if s.bind_ips.iter().any(|i| !i.is_loopback()) {
                        drop(s);
                        let mut s = sh4.lock().unwrap();
                        s.et_error.clear();
                        s.log("TUN virtual IP ready".into());
                        return;
                    }
                }
                let mut s = sh4.lock().unwrap();
                if s.et_child.is_some() {
                    let msg = if is_admin() {
                        "20s no virtual IP: TUN not created or peer unreachable, see [et] log"
                    } else {
                        "20s no virtual IP: not admin, TUN cannot be created. Run as administrator"
                    };
                    s.et_error = msg.into();
                    s.log(format!("WARN: {msg}"));
                }
            });
            // Exit watcher: surface early exit instead of fake "running".
            let sh5 = sh.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(800));
                let mut s = sh5.lock().unwrap();
                let exited = match s.et_child.as_mut() {
                    Some(c) => c.try_wait().ok().flatten(),
                    None => return,
                };
                if let Some(status) = exited {
                    s.et_child = None;
                    s.et_started_at = None;
                    let msg = format!("EasyTier exited: {status}");
                    if s.et_error.is_empty() { s.et_error = msg.clone(); }
                    s.log(msg);
                    return;
                }
            });
            Ok(())
        }
        Err(e) => { s.et_error = e.to_string(); Err(e.to_string()) }
    }
}
fn stop_easytier(sh: &Sh) {
    let mut s = sh.lock().unwrap();
    s.et_started_at = None;
    if let Some(mut c) = s.et_child.take() { let _ = c.kill(); s.log("EasyTier stopped".into()); }
}

// ---------------- GUI ----------------
// ---- settings list rows (v0.4.3, reference: clean list UI) ----
// One setting per row: title + description on the left, value /
// toggle / control on the right, hairline divider underneath.
fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.add_space(18.0);
    ui.label(egui::RichText::new(title).size(13.0).strong()
        .color(egui::Color32::from_rgb(0x8a, 0x8f, 0xa8)));
    ui.add_space(2.0);
}
fn setting_row(ui: &mut egui::Ui, title: &str, desc: &str,
               right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(52.0);
        ui.vertical(|ui| {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(title).size(15.0));
            if !desc.is_empty() {
                ui.label(egui::RichText::new(desc).size(12.0).weak());
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
    });
    ui.separator();
}
/// iOS-style toggle switch; returns true when flipped.
fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(48.0, 28.0), egui::Sense::click());
    if resp.clicked() { *on = !*on; }
    let col = if *on { egui::Color32::from_rgb(0x4a, 0x5f, 0xd6) }
              else { egui::Color32::from_rgb(0xc8, 0xcc, 0xd8) };
    ui.painter().rect_filled(rect, 14.0, col);
    let cx = if *on { rect.right() - 14.0 } else { rect.left() + 14.0 };
    ui.painter().circle_filled(egui::pos2(cx, rect.center().y), 11.0,
                               egui::Color32::WHITE);
    resp.clicked()
}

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

    fn one_click_start(&mut self) {
        {
            let mut s = self.sh.lock().unwrap();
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
        }
        self.status = match start_easytier(&self.sh) {
            Ok(_) => "组网中，复制配对码发给 Muse".into(),
            Err(e) => format!("启动失败: {e}"),
        };
    }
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

        // ---- clean layout: left nav + big status circle (v0.4.0) ----
        let blue = egui::Color32::from_rgb(0x4a, 0x5f, 0xd6);
        let light = egui::Color32::from_rgb(0xf4, 0xf5, 0xfa);
        let mut visuals = egui::Visuals::light();
        // Input boxes: visible border + slightly grey fill so fields
        // don't blend into the white background (user screenshot).
        visuals.extreme_bg_color = egui::Color32::from_rgb(0xf0, 0xf1, 0xf6);
        for w in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered,
                  &mut visuals.widgets.active] {
            w.bg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(0x9a, 0xa0, 0xb8));
            w.rounding = egui::Rounding::same(6.0);
        }
        ctx.set_visuals(visuals);
        egui::SidePanel::left("nav").exact_width(76.0)
            .frame(egui::Frame::none().fill(light).inner_margin(egui::Margin::same(8.0)))
            .show(ctx, |ui| {
                ui.add_space(10.0);
                let show_log = self.sh.lock().unwrap().cfg.show_log;
                if !show_log && self.tab == 2 { self.tab = 1; }
                for (i, name) in [(0usize, "主页"), (1, "设置"), (2, "日志")] {
                    if i == 2 && !show_log { continue; }
                    let sel = self.tab == i;
                    let btn = egui::Button::new(
                        egui::RichText::new(name).size(15.0)
                            .color(if sel { blue } else { egui::Color32::DARK_GRAY }))
                        .fill(if sel { egui::Color32::from_rgb(0xdf, 0xe3, 0xfb) } else { egui::Color32::TRANSPARENT })
                        .rounding(12.0).min_size(egui::vec2(58.0, 52.0));
                    if ui.add(btn).clicked() { self.tab = i; }
                    ui.add_space(6.0);
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).size(11.0).weak());
                });
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(egui::Color32::WHITE)
                .inner_margin(egui::Margin::same(20.0)))
            .show(ctx, |ui| {
            match self.tab {
                0 => { egui::ScrollArea::vertical().show(ui, |ui| {
                    let (running, vip, net, started) = {
                        let s = self.sh.lock().unwrap();
                        let vip = s.bind_ips.iter()
                            .find(|i| !i.is_loopback()).map(|i| i.to_string());
                        (s.et_child.is_some(), vip,
                         s.cfg.easytier.network_name.clone(), s.et_started_at)
                    };
                    let connected = running && vip.is_some();
                    ui.vertical_centered(|ui| {
                        ui.add_space(18.0);
                        // big status circle, click to start/stop
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(150.0, 150.0), egui::Sense::click());
                        let c = rect.center();
                        let col = if connected { blue }
                            else if running { egui::Color32::from_rgb(0xf0, 0xa0, 0x30) }
                            else { egui::Color32::from_rgb(0xb8, 0xbc, 0xc8) };
                        ui.painter().circle_filled(c, 72.0, col);
                        if running {
                            // pause bars
                            for dx in [-16.0f32, 16.0] {
                                ui.painter().rect_filled(
                                    egui::Rect::from_center_size(
                                        c + egui::vec2(dx, 0.0), egui::vec2(14.0, 46.0)),
                                    4.0, egui::Color32::WHITE);
                            }
                        } else {
                            // play triangle
                            ui.painter().add(egui::Shape::convex_polygon(
                                vec![c + egui::vec2(-18.0, -26.0),
                                     c + egui::vec2(-18.0, 26.0),
                                     c + egui::vec2(30.0, 0.0)],
                                egui::Color32::WHITE, egui::Stroke::NONE));
                        }
                        if resp.clicked() {
                            if running { stop_easytier(&self.sh); self.status.clear(); }
                            else { self.one_click_start(); }
                        }
                        resp.on_hover_text(if running { "点击停止" } else { "点击一键开局" });
                        ui.add_space(14.0);
                        ui.label(egui::RichText::new(
                            if connected { "已连接" } else if running { "组网中…" } else { "未连接" })
                            .size(24.0).strong());
                        if let Some(t) = started {
                            let secs = t.elapsed().as_secs();
                            ui.label(egui::RichText::new(format!(
                                "{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60))
                                .size(15.0).color(blue));
                        }
                        ui.add_space(18.0);
                    });
                    // node card
                    egui::Frame::none().fill(light).rounding(14.0)
                        .inner_margin(egui::Margin::same(16.0)).show(ui, |ui| {
                        ui.label(egui::RichText::new("当前节点").size(13.0).weak());
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("public.easymuse.cn").size(16.0).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(egui::RichText::new(
                                    vip.clone().unwrap_or_else(|| "—".into()))
                                    .size(14.0).color(egui::Color32::from_rgb(0x2e, 0xa8, 0x4e)));
                            });
                        });
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(format!(
                            "网络 {} · 端口 {}", if net.is_empty() { "未开局" } else { &net },
                            self.sh.lock().unwrap().cfg.port)).size(13.0).weak());
                    });
                    ui.add_space(14.0);
                    if self.pair_code.is_empty() {
                        let s = self.sh.lock().unwrap();
                        if !s.cfg.easytier.network_name.trim().is_empty()
                            && !s.cfg.easytier.secret.trim().is_empty() {
                            self.pair_code = pairing_code(&s);
                        }
                    }
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 8.0) / 2.0;
                        let copy = egui::Button::new(
                            egui::RichText::new("复制配对码").size(15.0).color(egui::Color32::WHITE))
                            .fill(blue).rounding(10.0).min_size(egui::vec2(w, 42.0));
                        if ui.add_enabled(!self.pair_code.is_empty(), copy).clicked() {
                            ctx.copy_text(self.pair_code.clone());
                            self.status = "配对码已复制，发给 Muse".into();
                        }
                        let main_btn = egui::Button::new(
                            egui::RichText::new(if running { "停止" } else { "一键开局" }).size(15.0))
                            .fill(egui::Color32::from_rgb(0xe6, 0xe8, 0xf2))
                            .rounding(10.0).min_size(egui::vec2(w, 42.0));
                        if ui.add(main_btn).clicked() {
                            if running { stop_easytier(&self.sh); self.status.clear(); }
                            else { self.one_click_start(); }
                        }
                    });
                    if !is_admin() {
                        ui.add_space(8.0);
                        egui::Frame::none().fill(egui::Color32::from_rgb(0xff, 0xf0, 0xe0))
                            .rounding(10.0).inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
                            ui.colored_label(egui::Color32::from_rgb(0xb0, 0x50, 0x00),
                                "当前不是管理员运行，虚拟网卡建不了。请退出后右键 EasyMuse.exe → 以管理员身份运行");
                        });
                    }
                    let et_error = self.sh.lock().unwrap().et_error.clone();
                    if !connected && !et_error.is_empty() {
                        ui.add_space(8.0);
                        ui.colored_label(egui::Color32::from_rgb(0xc0, 0x30, 0x30),
                            format!("启动问题: {et_error}（日志页看 [et] 详情）"));
                    }
                    if !self.status.is_empty() {
                        ui.add_space(8.0);
                        ui.label(&self.status);
                    }
                    }); }
                1 => {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.label(egui::RichText::new("设置").size(20.0).strong());
                    ui.add_space(10.0);
                    let (wd, ips, port, mut auto_start, mut show_log) = {
                        let s = self.sh.lock().unwrap();
                        (s.workdir(), s.bind_ips.iter().map(|i| i.to_string())
                            .collect::<Vec<_>>().join(", "), s.cfg.port,
                         s.cfg.auto_start, s.cfg.show_log)
                    };
                    // ---- 通用 ----
                    section_title(ui, "通用");
                    setting_row(ui, "自动组网", "应用打开时自动启动 EasyTier 组网", |ui| {
                        if toggle_switch(ui, &mut auto_start) {
                            self.sh.lock().unwrap().cfg.auto_start = auto_start;
                            self.save_cfg();
                        }
                    });
                    setting_row(ui, "显示日志页", "在导航栏中显示日志页面", |ui| {
                        if toggle_switch(ui, &mut show_log) {
                            self.sh.lock().unwrap().cfg.show_log = show_log;
                            self.save_cfg();
                        }
                    });
                    setting_row(ui, "工作目录", &wd.display().to_string(), |ui| {
                        ui.label(egui::RichText::new("程序所在目录").size(13.0).weak());
                    });
                    setting_row(ui, "监听地址", &ips, |ui| {
                        ui.label(egui::RichText::new(format!("端口 {port}")).size(13.0).weak());
                    });
                    setting_row(ui, "版本", "EasyMuse 桌面端", |ui| {
                        ui.label(egui::RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                            .size(13.0).color(blue));
                    });

                    // ---- Token ----
                    section_title(ui, "Token");
                    let tokens: Vec<(String, String)> = {
                        let s = self.sh.lock().unwrap();
                        s.cfg.tokens.iter().map(|t| (t.name.clone(),
                            format!("{}…{}", &t.token[..4.min(t.token.len())],
                                    &t.token[t.token.len().saturating_sub(4)..]))).collect()
                    };
                    let mut del: Option<usize> = None;
                    for (i, (name, masked)) in tokens.iter().enumerate() {
                        setting_row(ui, name, masked, |ui| {
                            if ui.button("删除").clicked() { del = Some(i); }
                        });
                    }
                    if let Some(i) = del {
                        self.sh.lock().unwrap().cfg.tokens.remove(i);
                        self.save_cfg();
                    }
                    setting_row(ui, "添加 Token", "给 Muse 访问本机用的鉴权令牌", |ui| {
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
                        ui.add(egui::TextEdit::singleline(&mut self.new_token_name)
                            .hint_text("名称").desired_width(150.0));
                    });
                    if !self.last_token.is_empty() {
                        setting_row(ui, "新 Token", "只显示这一次，复制保存好", |ui| {
                            if ui.button("复制").clicked() { ctx.copy_text(self.last_token.clone()); }
                            ui.add(egui::TextEdit::singleline(&mut self.last_token.clone())
                                .desired_width(220.0));
                        });
                    }

                    // ---- 目录外授权 ----
                    section_title(ui, "已记住的目录外授权");
                    let rules: Vec<(String, String)> = {
                        let s = self.sh.lock().unwrap();
                        s.cfg.rules.iter().map(|r| (r.op.clone(), r.prefix.clone())).collect()
                    };
                    if rules.is_empty() {
                        setting_row(ui, "无", "目录外操作会弹窗让你授权，可记住", |_ui| {});
                    }
                    let mut delr: Option<usize> = None;
                    for (i, (op, prefix)) in rules.iter().enumerate() {
                        setting_row(ui, prefix, &format!("操作: {op}"), |ui| {
                            if ui.button("删除").clicked() { delr = Some(i); }
                        });
                    }
                    if let Some(i) = delr {
                        self.sh.lock().unwrap().cfg.rules.remove(i);
                        self.save_cfg();
                    }

                    // ---- 本地代理 ----
                    section_title(ui, "本地代理");
                    let proxies: Vec<ProxyCfg> = self.sh.lock().unwrap().cfg.proxies.clone();
                    let mut delp: Option<usize> = None;
                    for (i, p) in proxies.iter().enumerate() {
                        setting_row(ui, &p.name,
                            &format!("虚拟 IP :{} 转发到 {}", p.listen_port, p.target), |ui| {
                            if ui.button("删除").clicked() { delp = Some(i); }
                        });
                    }
                    if let Some(i) = delp {
                        self.sh.lock().unwrap().cfg.proxies.remove(i);
                        self.save_cfg();
                    }
                    setting_row(ui, "添加代理", "把本地服务（如 Fusion MCP）暴露到虚拟网", |ui| {
                        if ui.button("添加代理").clicked() {
                            if let Ok(port) = self.proxy_port.trim().parse::<u16>() {
                                self.sh.lock().unwrap().cfg.proxies.push(ProxyCfg {
                                    name: self.proxy_name.clone(), listen_port: port,
                                    target: self.proxy_target.trim().to_string() });
                                self.save_cfg();
                                self.status = "代理已添加".into();
                            } else { self.status = "端口不对".into(); }
                        }
                    });
                    setting_row(ui, "代理名称", "", |ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.proxy_name)
                            .desired_width(240.0));
                    });
                    setting_row(ui, "监听端口", "", |ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.proxy_port)
                            .desired_width(240.0));
                    });
                    setting_row(ui, "目标地址", "本机地址:端口", |ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.proxy_target)
                            .desired_width(240.0));
                    });

                    // ---- EasyTier 高级 ----
                    section_title(ui, "EasyTier 高级");
                    let et = self.sh.lock().unwrap().cfg.easytier.clone();
                    let mut et2 = et.clone();
                    for (title, desc, field) in [
                        ("网络名", "相同网络名才能组同一网", &mut et2.network_name),
                        ("网络密钥", "一键开局自动生成", &mut et2.secret),
                        ("节点", "逗号分隔，空 = 公共节点", &mut et2.peers),
                        ("主机名", "空 = 本机名", &mut et2.hostname),
                        ("虚拟 IP", "空 = 自动分配", &mut et2.ipv4),
                    ] {
                        setting_row(ui, title, desc, |ui| {
                            ui.add(egui::TextEdit::singleline(field)
                                .desired_width(240.0));
                        });
                    }
                    if et2.network_name != et.network_name || et2.secret != et.secret
                        || et2.peers != et.peers || et2.hostname != et.hostname
                        || et2.ipv4 != et.ipv4 {
                        self.sh.lock().unwrap().cfg.easytier = et2;
                        self.save_cfg();
                        self.pair_code.clear();
                    }
                    if !self.status.is_empty() {
                        ui.add_space(10.0);
                        ui.label(&self.status);
                    }
                    });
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
        bind_ips: bind_ips(), et_child: None, et_started_at: None, et_error: String::new(), headless,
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
    if !headless {
        let auto = { let s = shared.lock().unwrap();
                     s.cfg.auto_start && !s.cfg.easytier.network_name.trim().is_empty() };
        if auto {
            match start_easytier(&shared) {
                Ok(_) => shared.lock().unwrap().log("auto-start EasyTier".into()),
                Err(e) => shared.lock().unwrap().log(format!("auto-start failed: {e}")),
            }
        }
    }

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
            .with_inner_size([640.0, 600.0])
            .with_min_inner_size([560.0, 520.0])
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
        assert!(t.contains("[flags]\ndev_name = \"EM_net\""));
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
