// EasyMuse: small tray GUI + token HTTP API for file/command access and
// local TCP proxying (e.g. Fusion MCP on 127.0.0.1:27182).
// Workdir (exe dir by default) is open; outside paths need GUI approval,
// which can be remembered as a rule and deleted later.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod control;
mod https;

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Serialize, Deserialize)]
struct TokenEntry { name: String, token: String,
    // read | write | exec | control ; legacy tokens (no field) keep
    // exec (not control: screenshot/input is never granted implicitly),
    // every newly created token defaults to read-only.
    #[serde(default = "default_scope")] scope: String }
fn default_scope() -> String { "exec".into() }
fn scope_rank(scope: &str) -> u8 { match scope { "read" => 1, "write" => 2, "control" => 4, _ => 3 } }
fn scope_label(scope: &str) -> &'static str {
    match scope { "read" => "只读", "write" => "读写", "control" => "电脑控制(截屏+键鼠)", _ => "执行(完全控制)" } }
#[derive(Clone, Serialize, Deserialize)]
struct Rule { prefix: String, op: String } // op: file(read+write)|exec; legacy read|write|any
/// Does a remembered rule op cover a requested op? File rules cover
/// read AND write (authorizing a directory once must not re-prompt for
/// every file / for the other direction); exec stays separate so a
/// file authorization never silently grants command execution.
/// Legacy "any" keeps its old meaning (everything).
fn rule_covers(rule_op: &str, op: &str) -> bool {
    match rule_op {
        "any" => true,
        "file" => op == "read" || op == "write",
        other => other == op,
    }
}
fn rule_op_label(op: &str) -> &'static str {
    match op {
        "file" => "读写（含子目录和文件）",
        "exec" => "在此目录执行命令",
        "read" => "只读（含子目录和文件）",
        "write" => "写入（含子目录和文件）",
        _ => "全部（含执行）",
    }
}
/// Strip the Windows verbatim prefix (\\?\C:\... / \\?\UNC\...)
/// for display: canonicalize() produces it, users should not see it.
fn display_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = path.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}
/// Open a directory in the OS file manager (Explorer / xdg-open).
fn open_dir(path: &str) {
    let clean = display_path(path);
    #[cfg(windows)]
    { let _ = Command::new("explorer").arg(&clean).spawn(); }
    #[cfg(not(windows))]
    { let _ = Command::new("xdg-open").arg(&clean).spawn(); }
}
/// Directory a remembered rule should cover for a requested path: the
/// path itself when it is a directory, otherwise its parent directory.
/// Remembering the exact file made every sibling file prompt again.
fn rule_dir_for(path: &Path) -> PathBuf {
    if path.is_dir() { path.to_path_buf() }
    else { path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| path.to_path_buf()) }
}
/// Normalize remembered rules: file prefixes widen to their parent
/// directory, read/write merge into one file rule, duplicates and
/// rules subsumed by a broader directory rule are dropped. Applied on
/// startup (upgrades old per-file rules in place) and when adding.
fn normalize_rules(rules: Vec<Rule>) -> Vec<Rule> {
    let mut out: Vec<Rule> = vec![];
    for r in rules {
        let op = match r.op.as_str() {
            "read" | "write" | "file" => "file",
            "exec" => "exec",
            _ => "any",
        }.to_string();
        let prefix = rule_dir_for(&canonical(Path::new(&r.prefix)))
            .to_string_lossy().to_string();
        if !out.iter().any(|x| x.op == op && x.prefix == prefix) {
            out.push(Rule { prefix, op });
        }
    }
    // Drop rules fully covered by another (broader/equal dir, wider op).
    let keep: Vec<bool> = out.iter().enumerate().map(|(i, r)| {
        !out.iter().enumerate().any(|(j, o)| {
            i != j && Path::new(&r.prefix).starts_with(Path::new(&o.prefix))
                && (o.op == "any" || o.op == r.op)
                && (o.prefix != r.prefix || j < i)
        })
    }).collect();
    out.into_iter().zip(keep).filter(|(_, k)| *k).map(|(r, _)| r).collect()
}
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
    cfg_dir: PathBuf,
    exe_dir: PathBuf,
    pending: Vec<AuthReq>,
    next_id: u64,
    log: Vec<String>,
    bind_ips: Vec<IpAddr>,
    et_instance: Option<uuid::Uuid>, // in-process EasyTier instance (v0.6.0)
    et_starting: bool, // start in progress (cleanup/wait), blocks re-entry
    et_retries: u32,   // auto-retries after "Failed to create adapter"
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
        if let Some(parent) = self.cfg_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(s) = serde_json::to_string_pretty(&self.cfg) {
            let _ = std::fs::write(&self.cfg_path, s);
        }
    }
    fn log(&mut self, msg: String) {
        self.log.push(msg);
        if self.log.len() > 500 { self.log.drain(0..100); }
    }
}
type Sh = Arc<Mutex<Shared>>;

// EasyTier v2.7.2 is statically linked into this binary (v0.6.0,
// single process: no easytier-core.exe child, no easytier-cli).
// Selected features exclude faketcp/pnet, so there is no packet.dll
// import and no packet.dll stub. Only wintun.dll (the TUN driver
// interface, loaded at runtime) is still embedded XZ-compressed and
// released to <config_dir>/bin/ on first start; SetDllDirectoryW
// points the loader there. Regenerate with tools/pack-assets.py
// after replacing assets/wintun.dll; raw length below must match.
#[cfg(windows)]
const ET_WINTUN_XZ: &[u8] = include_bytes!("../assets/wintun.dll.xz");
#[cfg(not(windows))]
const ET_WINTUN_XZ: &[u8] = &[];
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
/// Canonicalize as much as exists (resolves symlinks/junctions), then
/// append the non-existing tail lexically. Boundary checks must run on
/// this form, never on the raw request path.
fn canonical(p: &Path) -> PathBuf {
    let mut cur = normalize(p);
    let mut tail: Vec<std::ffi::OsString> = vec![];
    loop {
        if let Ok(c) = std::fs::canonicalize(&cur) {
            let mut out = c;
            for t in tail.iter().rev() { out.push(t); }
            return out;
        }
        match cur.file_name() {
            Some(n) => { tail.push(n.to_os_string()); cur.pop(); }
            None => return normalize(p),
        }
    }
}
fn resolve(shared: &Shared, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    let joined = if p.is_absolute() { p } else { shared.workdir().join(p) };
    canonical(&joined)
}
fn inside_workdir(shared: &Shared, path: &Path) -> bool {
    path.starts_with(canonical(&shared.workdir()))
}

/// Returns true if allowed. Outside workdir: rule match, else GUI approval.
fn authorize(sh: &Sh, op: &str, path: &Path, detail: &str) -> bool {
    let (tx, rx) = channel::<bool>();
    {
        let mut s = sh.lock().unwrap();
        // Sensitive paths are never writable via API, even inside workdir
        // or with a remembered rule: own config dir and the exe itself.
        if op == "write" {
            let cfgd = canonical(&s.cfg_dir);
            let exe = std::env::current_exe().map(|e| canonical(&e)).unwrap_or_default();
            if path.starts_with(&cfgd) || *path == exe {
                s.log(format!("DENY (sensitive path) {op} {}", path.display()));
                return false;
            }
        }
        if inside_workdir(&s, path) { return true; }
        let pstr = path.to_string_lossy().to_string();
        if s.cfg.rules.iter().any(|r| rule_covers(&r.op, op)
            && path.starts_with(canonical(Path::new(&r.prefix)))) {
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

fn check_token(sh: &Sh, req: &tiny_http::Request) -> Option<String> {
    let mut given = String::new();
    for h in req.headers() {
        let f = h.field.as_str().to_ascii_lowercase();
        if f == "x-muse-token" { given = h.value.as_str().to_string(); }
        if f == "authorization" {
            given = h.value.as_str().trim_start_matches("Bearer ").to_string();
        }
    }
    if given.is_empty() { return None; }
    let s = sh.lock().unwrap();
    s.cfg.tokens.iter().find(|t| {
        t.token.len() == given.len()
            && t.token.bytes().zip(given.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
    }).map(|t| t.scope.clone())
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
    // DNS-rebinding guard: Host must be an IP literal or localhost.
    let host_ok = req.headers().iter()
        .find(|h| h.field.as_str().to_ascii_lowercase() == "host")
        .map(|h| {
            let v = h.value.as_str();
            let hname = v.rsplit_once(':').map(|(a, _)| a).unwrap_or(v)
                .trim_matches(|c| c == '[' || c == ']');
            hname == "localhost" || hname.parse::<IpAddr>().is_ok()
        }).unwrap_or(false);
    if !host_ok {
        return respond_json(req, 403, serde_json::json!({"error": "bad host"}));
    }
    let scope = check_token(sh, &req);
    if path_only == "/health" {
        // Unauthenticated health reveals nothing but liveness.
        if scope.is_none() {
            return respond_json(req, 200, serde_json::json!({"ok": true}));
        }
        let s = sh.lock().unwrap();
        return respond_json(req, 200, serde_json::json!({
            "ok": true, "app": "EasyMuse.cn", "version": env!("CARGO_PKG_VERSION"),
            "scope": scope, "workdir": s.workdir().to_string_lossy(),
            "bind": s.bind_ips.iter().map(|i| i.to_string()).collect::<Vec<_>>(),
        }));
    }
    let Some(scope) = scope else {
        return respond_json(req, 401, serde_json::json!({"error": "bad token"}));
    };
    let need: u8 = match (method.as_str(), path_only.as_str()) {
        ("GET", "/list") | ("GET", "/read") => 1,
        ("PUT", "/write") | ("POST", "/write") => 2,
        ("POST", "/exec") => 3,
        ("GET", "/screen") | ("GET", "/screenshot")
        | ("POST", "/mouse") | ("POST", "/keyboard") => 4,
        _ => 1,
    };
    if scope_rank(&scope) < need {
        return respond_json(req, 403, serde_json::json!({
            "error": "token scope insufficient", "scope": scope,
            "hint": "在 EasyMuse「权限」页给该 Token 提升权限（截屏/键鼠需最高档「电脑控制」）"}));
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
        ("GET", "/screen") => {
            match control::screen_info() {
                Ok(info) => respond_json(req, 200, info.json()),
                Err(e) => respond_json(req, 501, serde_json::json!({"error": e})),
            }
        }
        ("GET", "/screenshot") => {
            let max_width = query(&url, "max_width").parse::<u32>().ok();
            match control::screenshot_png(max_width) {
                Ok((png, info, iw, ih)) => {
                    sh.lock().unwrap().log(format!(
                        "SCREENSHOT {}x{} -> {}x{} ({} bytes)",
                        info.width, info.height, iw, ih, png.len()));
                    let hdr = |k: &str, v: String| {
                        tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap()
                    };
                    let resp = tiny_http::Response::from_data(png)
                        .with_header(hdr("Content-Type", "image/png".into()))
                        .with_header(hdr("X-Screen-X", info.x.to_string()))
                        .with_header(hdr("X-Screen-Y", info.y.to_string()))
                        .with_header(hdr("X-Screen-Width", info.width.to_string()))
                        .with_header(hdr("X-Screen-Height", info.height.to_string()))
                        .with_header(hdr("X-Image-Width", iw.to_string()))
                        .with_header(hdr("X-Image-Height", ih.to_string()))
                        .with_header(hdr("X-Cursor-X", info.cursor_x.to_string()))
                        .with_header(hdr("X-Cursor-Y", info.cursor_y.to_string()));
                    let _ = req.respond(resp);
                }
                Err(e) => respond_json(req, 501, serde_json::json!({"error": e})),
            }
        }
        ("POST", "/mouse") | ("POST", "/keyboard") => {
            let mut body = String::new();
            let _ = req.as_reader().take(1024 * 1024).read_to_string(&mut body);
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            // Audit log: action + coordinates/keys, never typed text.
            let desc = if path_only == "/mouse" {
                format!("MOUSE {} ({},{})", v["action"].as_str().unwrap_or("click"),
                        v["x"].as_i64().unwrap_or(-1), v["y"].as_i64().unwrap_or(-1))
            } else if v["action"].as_str() == Some("type") {
                format!("KEYBOARD type {} chars",
                        v["text"].as_str().map(|t| t.chars().count()).unwrap_or(0))
            } else {
                format!("KEYBOARD {} {}", v["action"].as_str().unwrap_or("key"),
                        v["keys"].to_string())
            };
            sh.lock().unwrap().log(desc);
            let r = if path_only == "/mouse" {
                control::mouse(&v)
            } else {
                control::keyboard(&v)
            };
            match r {
                Ok(out) => respond_json(req, 200, out),
                Err(e) => {
                    let code = if e.contains("Windows-only") { 501 } else { 400 };
                    respond_json(req, code, serde_json::json!({"error": e}));
                }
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
            let has_vip = ips.iter().any(|i| !i.is_loopback());
            for ip in ips {
                if bound.insert(ip) { serve_on(&shw, ip); }
            }
            // ipconfig spawn is not free: scan fast only while waiting
            // for the TUN IP, slow once bound (was fixed 3s forever).
            std::thread::sleep(Duration::from_secs(if has_vip { 15 } else { 3 }));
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

/// Release embedded wintun.dll to <config_dir>/bin/ (rewrite only
/// when size differs) and point the DLL loader at that directory so
/// the in-process EasyTier TUN code finds it by bare name. Also
/// removes leftovers from pre-v0.6.0 installs (released core/cli,
/// packet.dll stub, old ET toml with the network secret) once no
/// old core process can be using them -- kill_orphan_core runs
/// before start. Windows only; no-op elsewhere.
fn ensure_wintun(shared: &Shared) -> Result<PathBuf, String> {
    let dir = shared.cfg_dir.join("bin");
    #[cfg(windows)]
    {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("wintun.dll");
        let stale = std::fs::metadata(&path).map(|m| m.len() != ET_WINTUN_RAW_LEN).unwrap_or(true);
        if stale {
            let mut data = Vec::with_capacity(ET_WINTUN_RAW_LEN as usize);
            lzma_rs::xz_decompress(&mut std::io::Cursor::new(ET_WINTUN_XZ), &mut data)
                .map_err(|e| format!("decompress wintun.dll: {e:?}"))?;
            if data.len() as u64 != ET_WINTUN_RAW_LEN {
                return Err(format!("decompress wintun.dll: size {} != {ET_WINTUN_RAW_LEN}", data.len()));
            }
            let tmp = dir.join("wintun.dll.tmp");
            std::fs::write(&tmp, &data).map_err(|e| format!("release wintun.dll: {e}"))?;
            std::fs::rename(&tmp, &path).map_err(|e| format!("release wintun.dll: {e}"))?;
        }
        // Legacy cleanup (best effort): pre-v0.6.0 released binaries.
        for name in ["easytier-core.exe", "easytier-cli.exe", "packet.dll",
                     "EasyMuse-et.toml"] {
            let _ = std::fs::remove_file(dir.join(name));
        }
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        extern "system" { fn SetDllDirectoryW(path: *const u16) -> i32; }
        unsafe { SetDllDirectoryW(wide.as_ptr()); }
    }
    Ok(dir)
}

/// Process-wide EasyTier runtime + instance manager (v0.6.0: the
/// core runs in-process on this tokio runtime; GUI threads only
/// start/stop/query it).
struct EtRuntime {
    rt: tokio::runtime::Runtime,
    mgr: easytier::instance::factory::NativeInstanceManager,
}
fn et_runtime() -> &'static EtRuntime {
    static ET: std::sync::OnceLock<EtRuntime> = std::sync::OnceLock::new();
    ET.get_or_init(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2).enable_all().build()
            .expect("tokio runtime for EasyTier");
        let mgr = easytier::instance::factory::native_instance_manager_with_runtime(
            rt.handle().clone());
        EtRuntime { rt, mgr }
    })
}

/// Forward EasyTier tracing events into the log page, replacing the
/// old core stdout/stderr pipe capture. Same [et] prefix and
/// error/adapter-failure detection as before. Installed once, after
/// Shared exists; silently skipped if a subscriber is already set.
fn install_et_log_forwarding(sh: &Sh) {
    use std::io::Write as _;
    struct LineWriter { sh: Sh, buf: Vec<u8> }
    impl std::io::Write for LineWriter {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.buf.extend_from_slice(data);
            while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line).trim().to_string();
                if !line.is_empty() { et_log_line(&self.sh, &line); }
            }
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let sh2 = sh.clone();
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_target(false)
        .with_writer(move || LineWriter { sh: sh2.clone(), buf: Vec::new() })
        .try_init();
    let _ = std::io::stdout().flush();
}

/// One EasyTier log line: log page + error surface + adapter retry.
fn et_log_line(sh: &Sh, line: &str) {
    let low = line.to_ascii_lowercase();
    let adapter_fail = low.contains("failed to create adapter")
        || low.contains("create adapter") && low.contains("fail");
    {
        let mut s = sh.lock().unwrap();
        if !low.contains(" info ")
            && (low.contains("error") || low.contains("failed")
                || low.contains("permission denied")) {
            s.et_error = line.to_string();
        }
        s.log(format!("[et] {line}"));
    }
    if adapter_fail { schedule_adapter_retry(sh); }
}

fn is_admin() -> bool {
    // Cached: this used to spawn `net session` on every GUI frame
    // (home page), which made switching to home visibly laggy.
    static ADMIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ADMIN.get_or_init(|| {
        #[cfg(windows)]
        {
            no_window(Command::new("net").arg("session"))
                .stdout(Stdio::null()).stderr(Stdio::null())
                .status().map(|s| s.success()).unwrap_or(false)
        }
        #[cfg(not(windows))]
        { true }
    })
}


/// Unified config directory (v0.5.0, user spec: config must not live in
/// the run directory): Windows %APPDATA%\EasyMuse, Linux
/// $XDG_CONFIG_HOME/easymuse or ~/.config/easymuse. Holds EasyMuse.json,
/// bin/ (released wintun.dll) and updates/ (downloaded builds).
/// Workdir default stays the exe directory -- that is where Muse works,
/// separate from where EasyMuse keeps its own config.
fn config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("EasyMuse");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
            if !x.is_empty() { return PathBuf::from(x).join("easymuse"); }
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".config").join("easymuse");
        }
    }
    PathBuf::from(".easymuse-config")
}

// ---------------- auto update (v0.5.0) ----------------
// Flow (user spec): check -> auto download -> confirm -> auto restart.
// Manifest https://easymuse.cn/version.json:
// {"version":"0.5.0","windows":{"url":...,"sha256":...,"size":...},
//  "linux":{...}}
// HTTPS is built in (src/https.rs, rustls): spawning the system
// curl.exe made 360 安全卫士 block the update download as suspicious
// (v0.5.10). Downloaded build is sha256-verified before the restart
// prompt; replacing the exe happens only after user confirms.
const UPDATE_MANIFEST: &str = "https://easymuse.cn/version.json";
#[derive(Clone)]
struct UpdateInfo { version: String, url: String, sha256: String, size: u64 }
#[derive(Clone)]
enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Downloading(String, u64, u64), // version, downloaded bytes, total bytes (0 = unknown)
    Ready(UpdateInfo, PathBuf),   // downloaded + verified, awaiting confirm
    Error(String),
}
type Upd = Arc<Mutex<UpdateState>>;

fn version_newer(remote: &str, local: &str) -> bool {
    // Normalize: optional v prefix, ignore -suffix/+build metadata.
    // Invalid/empty remote is never "newer" (prevents re-download
    // loops on a malformed manifest).
    let parse = |v: &str| -> Option<Vec<u64>> {
        let v = v.trim().trim_start_matches(['v', 'V']);
        let v = v.split(['-', '+']).next().unwrap_or("");
        if v.is_empty() { return None; }
        v.split('.').map(|x| x.parse::<u64>().ok()).collect()
    };
    let (Some(r), Some(l)) = (parse(remote), parse(local)) else { return false };
    for i in 0..r.len().max(l.len()) {
        let (a, b) = (*r.get(i).unwrap_or(&0), *l.get(i).unwrap_or(&0));
        if a != b { return a > b; }
    }
    false
}


/// Download progress percent; None when total size is unknown.
/// Capped at 100 even if the server sends more than the manifest size.
fn download_percent(downloaded: u64, total: u64) -> Option<u64> {
    if total == 0 { return None; }
    Some((downloaded.saturating_mul(100) / total).min(100))
}
fn download_progress_label(version: &str, downloaded: u64, total: u64) -> String {
    match download_percent(downloaded, total) {
        Some(pct) => format!("正在下载 v{version}… {pct}% ({:.1}/{:.1} MB)",
            downloaded as f64 / 1_048_576.0, total as f64 / 1_048_576.0),
        None if downloaded > 0 => format!("正在下载 v{version}… {:.1} MB",
            downloaded as f64 / 1_048_576.0),
        None => format!("正在下载 v{version}…"),
    }
}

/// Bottom-left version indicator (user spec 2027-01-01): green dot =
/// latest, yellow dot = new version (downloading/ready), red = check
/// failed, grey = not checked yet. Clicking the version text checks
/// for updates; while checking the text reads 正在检查…
fn update_indicator(state: &UpdateState) -> (egui::Color32, String, String) {
    let cur = env!("CARGO_PKG_VERSION");
    let green = egui::Color32::from_rgb(0x2e, 0xa8, 0x4e);
    let yellow = egui::Color32::from_rgb(0xf0, 0xb4, 0x00);
    match state {
        UpdateState::Idle => (egui::Color32::from_rgb(0xb8, 0xbc, 0xc8),
            format!("v{cur}"), "点击检查更新".into()),
        UpdateState::Checking => (yellow,
            "正在检查…".into(), "正在检查更新…".into()),
        UpdateState::UpToDate => (green,
            format!("v{cur}"), "已是最新版，点击重新检查".into()),
        UpdateState::Downloading(v, got, total) => (yellow,
            match download_percent(*got, *total) {
                Some(pct) => format!("下载 {pct}%"),
                None => "下载中…".into(),
            },
            download_progress_label(v, *got, *total)),
        UpdateState::Ready(info, _) => (yellow,
            format!("v{cur}"), format!("有新版 v{}，点击查看", info.version)),
        UpdateState::Error(e) => (egui::Color32::from_rgb(0xc0, 0x30, 0x30),
            format!("v{cur}"), format!("检查失败: {e}，点击重试")),
    }
}

/// Already-downloaded update file still good? Size + SHA256 must
/// both match the manifest; then re-downloading is pointless
/// (user clicked 稍后 / restarted app / checked again).
fn update_file_verified(path: &Path, size: u64, sha256: &str) -> bool {
    let Ok(data) = std::fs::read(path) else { return false };
    if size > 0 && data.len() as u64 != size { return false; }
    sha256.is_empty() || sha256_hex(&data) == sha256
}


/// Check manifest; if newer, download + verify automatically, then park
/// in Ready for the GUI confirm dialog. Runs on a background thread.
fn check_update(sh: &Sh, upd: &Upd) {
    let prev_ready = {
        let mut u = upd.lock().unwrap();
        if matches!(*u, UpdateState::Checking | UpdateState::Downloading(..)) { return; }
        let prev = match &*u {
            UpdateState::Ready(info, path) => Some((info.clone(), path.clone())),
            _ => None,
        };
        *u = UpdateState::Checking;
        prev
    };
    let fail = |upd: &Upd, sh: &Sh, msg: String| {
        sh.lock().unwrap().log(format!("update check failed: {msg}"));
        *upd.lock().unwrap() = UpdateState::Error(msg);
    };
    let text = match https::get_text(UPDATE_MANIFEST, Duration::from_secs(20)) {
        Ok(t) => t,
        Err(e) => return fail(upd, sh, e),
    };
    let v: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => return fail(upd, sh, format!("bad manifest: {e}")),
    };
    let version = v["version"].as_str().unwrap_or("").to_string();
    if !version_newer(&version, env!("CARGO_PKG_VERSION")) {
        // Drop stale downloads of this/older versions so they are
        // never re-offered or re-downloaded after a manual upgrade.
        let dir = sh.lock().unwrap().cfg_dir.join("updates");
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if let Some(v) = name.strip_prefix("EasyMuse-v")
                    .and_then(|r| r.split(['.', '-']).next())
                    .map(|_| name.trim_start_matches("EasyMuse-v")
                         .split("-linux").next().unwrap_or("")
                         .trim_end_matches(".exe").trim_end_matches(".part")
                         .to_string()) {
                    if !version_newer(&v, env!("CARGO_PKG_VERSION")) {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
        sh.lock().unwrap().log(format!("update: already latest v{}", env!("CARGO_PKG_VERSION")));
        *upd.lock().unwrap() = UpdateState::UpToDate;
        return;
    }
    let key = if cfg!(windows) { "windows" } else { "linux" };
    let info = UpdateInfo {
        version: version.clone(),
        url: v[key]["url"].as_str().unwrap_or("").to_string(),
        sha256: v[key]["sha256"].as_str().unwrap_or("").to_ascii_lowercase(),
        size: v[key]["size"].as_u64().unwrap_or(0),
    };
    if info.url.is_empty() { return fail(upd, sh, "manifest missing download url".into()); }
    let dir = sh.lock().unwrap().cfg_dir.join("updates");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return fail(upd, sh, e.to_string());
    }
    let fname = if cfg!(windows) { format!("EasyMuse-v{version}.exe") }
                else { format!("EasyMuse-v{version}-linux-x86_64") };
    let dest = dir.join(&fname);
    let tmp = dir.join(format!("{fname}.part"));
    // Already downloaded + verified (this session Ready, previous
    // run's dest, or a complete .part): skip the download entirely.
    if let Some((pinfo, ppath)) = &prev_ready {
        if !version_newer(&version, &pinfo.version)
            && update_file_verified(ppath, pinfo.size, &pinfo.sha256) {
            sh.lock().unwrap().log(format!(
                "update: v{} already downloaded and verified, skip download", pinfo.version));
            *upd.lock().unwrap() = UpdateState::Ready(pinfo.clone(), ppath.clone());
            return;
        }
    }
    for cand in [dest.clone(), tmp.clone()] {
        if update_file_verified(&cand, info.size, &info.sha256) {
            if cand == tmp {
                let _ = std::fs::remove_file(&dest);
                if std::fs::rename(&tmp, &dest).is_err() { continue; }
            }
            #[cfg(unix)]
            { use std::os::unix::fs::PermissionsExt;
              let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755)); }
            sh.lock().unwrap().log(format!(
                "update: v{version} already downloaded and verified, skip download"));
            *upd.lock().unwrap() = UpdateState::Ready(info, dest);
            return;
        }
    }
    // Corrupt/partial leftovers must not block a fresh download.
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&tmp);
    sh.lock().unwrap().log(format!("update: v{version} found, downloading {}", info.url));
    *upd.lock().unwrap() = UpdateState::Downloading(version.clone(), 0, info.size);
    // Built-in HTTPS download (no curl.exe child process for 360 to
    // flag); progress callback drives the live percentage (user
    // asked: 下载显示百分百). Total comes from the manifest size;
    // if it is 0 we show downloaded MB instead.
    let dl = https::download(&info.url, &tmp, Duration::from_secs(600),
        &mut |got| {
            *upd.lock().unwrap() =
                UpdateState::Downloading(version.clone(), got, info.size);
        });
    if let Err(e) = dl {
        return fail(upd, sh, format!("download: {e}"));
    }
    // 100% while verifying, so the bar does not vanish mid-check.
    *upd.lock().unwrap() = UpdateState::Downloading(
        version.clone(), info.size, info.size);
    let data = match std::fs::read(&tmp) {
        Ok(d) => d,
        Err(e) => return fail(upd, sh, e.to_string()),
    };
    if info.size > 0 && data.len() as u64 != info.size {
        return fail(upd, sh, format!("size mismatch {} != {}", data.len(), info.size));
    }
    if !info.sha256.is_empty() && sha256_hex(&data) != info.sha256 {
        let _ = std::fs::remove_file(&tmp);
        return fail(upd, sh, "sha256 mismatch, download discarded".into());
    }
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        return fail(upd, sh, e.to_string());
    }
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt;
      let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755)); }
    sh.lock().unwrap().log(format!("update: v{version} downloaded and verified, waiting confirm"));
    *upd.lock().unwrap() = UpdateState::Ready(info, dest);
}

/// Where the previous build is parked during auto-update:
/// %APPDATA%\EasyMuse\updates\EasyMuse.old (Linux ~/.config/easymuse/
/// updates/), NOT the run directory -- users saw EasyMuse.old sitting
/// next to the exe on their desktop.
fn old_exe_backup(cfg_dir: &Path) -> PathBuf {
    cfg_dir.join("updates").join("EasyMuse.old")
}

/// Delete .old leftovers: the APPDATA backup plus any run-directory
/// remnants from older versions. Runs in a background thread with
/// retries: at startup the previous process may still be exiting
/// and holding its exe, so a single remove_file silently failed and
/// the .old stayed forever.
fn cleanup_old_exe(cfg_dir: PathBuf) {
    std::thread::spawn(move || {
        let mut targets = vec![old_exe_backup(&cfg_dir),
                               cfg_dir.join("EasyMuse.old")];
        if let Ok(cur) = std::env::current_exe() {
            targets.push(cur.with_extension("old"));
            if let Some(name) = cur.file_name() {
                targets.push(cur.with_file_name(
                    format!("{}.old", name.to_string_lossy())));
            }
        }
        for _ in 0..30 {
            targets.retain(|t| t.exists() && std::fs::remove_file(t).is_err());
            if targets.is_empty() { return; }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

/// Replace current exe with the downloaded build and restart. Windows
/// cannot overwrite a running exe: back the old build up to
/// %APPDATA%\EasyMuse\updates\EasyMuse.old, rename self aside
/// (same-dir rename is the only way to free the path; the renamed
/// file is deleted by the new process via cleanup_old_exe), move
/// the new build in, spawn it, exit.
fn apply_update(sh: &Sh, new_exe: &Path) -> Result<(), String> {
    let cur = std::env::current_exe().map_err(|e| e.to_string())?;
    stop_easytier(sh);
    let backup = old_exe_backup(&sh.lock().unwrap().cfg_dir);
    if let Some(parent) = backup.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::copy(&cur, &backup); // best-effort rollback copy
    let aside = cur.with_file_name(format!(
        "{}.old", cur.file_name().unwrap_or_default().to_string_lossy()));
    let _ = std::fs::remove_file(&aside);
    std::fs::rename(&cur, &aside).map_err(|e| format!("rename current exe: {e}"))?;
    if std::fs::rename(new_exe, &cur).is_err() {
        // cross-volume: copy instead, then drop the downloaded file
        match std::fs::copy(new_exe, &cur) {
            Ok(_) => { let _ = std::fs::remove_file(new_exe); }
            Err(e) => {
                let _ = std::fs::rename(&aside, &cur); // rollback
                return Err(format!("install new exe: {e}"));
            }
        }
    }
    sh.lock().unwrap().log("update: restarting into new version".into());
    // --after-update: the new process waits for this one to exit and
    // release the single-instance lock instead of bouncing off it.
    no_window(&mut Command::new(&cur).arg("--after-update"))
        .spawn().map_err(|e| e.to_string())?;
    std::process::exit(0);
}

/// SHA-256 (FIPS 180-4), self-contained so no extra dependency is linked
/// just to verify update downloads.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
        0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
        0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
        0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
        0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
        0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
        0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
        0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2];
    let mut h: [u32; 8] = [0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,
                           0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
    let bitlen = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 { msg.push(0); }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i*4], chunk[i*4+1], chunk[i*4+2], chunk[i*4+3]]);
        }
        for i in 16..64 {
            let s0 = w[i-15].rotate_right(7) ^ w[i-15].rotate_right(18) ^ (w[i-15] >> 3);
            let s1 = w[i-2].rotate_right(17) ^ w[i-2].rotate_right(19) ^ (w[i-2] >> 10);
            w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (hi, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *hi = hi.wrapping_add(v);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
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
fn b64url_decode(s: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Result<u32, String> {
        match c {
            b'A'..=b'Z' => Ok((c - b'A') as u32),
            b'a'..=b'z' => Ok((c - b'a' + 26) as u32),
            b'0'..=b'9' => Ok((c - b'0' + 52) as u32),
            b'-' => Ok(62),
            b'_' => Ok(63),
            _ => Err("配对码含非法字符".into()),
        }
    }
    let s = s.trim_end_matches('=');
    if s.len() % 4 == 1 { return Err("配对码长度不对".into()); }
    let mut out = Vec::new();
    for chunk in s.as_bytes().chunks(4) {
        let mut n: u32 = 0;
        for i in 0..4 {
            n = (n << 6) | if i < chunk.len() { val(chunk[i])? } else { 0 };
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 { out.push((n >> 8) as u8); }
        if chunk.len() > 3 { out.push(n as u8); }
    }
    Ok(out)
}
struct ImportedPair { network_name: String, secret: String, peers: String,
                      token: String, role: String }
/// Parse a pasted pairing code (tolerates surrounding text/whitespace,
/// e.g. pasted from a chat message). Two flows:
/// - role="muse": Muse created the network and sent this code; the PC
///   imports it to JOIN. The token inside is adopted (read-only) so
///   Muse, already on the network, can call this PC's API right away
///   -- no need to copy a code back.
/// - role="pc" (or absent, old codes): another PC created the network;
///   only network identity is imported, this machine keeps (or
///   generates) its own token and its own code goes back to Muse.
fn parse_pairing_code(input: &str) -> Result<ImportedPair, String> {
    let start = input.find("EasyMuse://pair/")
        .ok_or("没找到配对码，请粘贴完整的 EasyMuse://pair/... 一行")?;
    let rest = &input[start + "EasyMuse://pair/".len()..];
    let payload: String = rest.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '=')
        .collect();
    if payload.is_empty() { return Err("配对码为空".into()); }
    let raw = b64url_decode(&payload)?;
    let v: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|_| "配对码解码失败，可能复制不完整".to_string())?;
    let get = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
    let (network_name, secret) = (get("network_name"), get("secret"));
    if network_name.is_empty() || secret.is_empty() {
        return Err("配对码缺网络名或网络密钥".into());
    }
    let peers = get("peers");
    Ok(ImportedPair { network_name, secret,
        peers: if peers.is_empty() { DEFAULT_PEER.to_string() } else { peers },
        token: get("token"), role: get("role") })
}
fn pairing_code(shared: &Shared) -> String {
    let et = &shared.cfg.easytier;
    let peers = if et.peers.trim().is_empty() { DEFAULT_PEER.to_string() } else { et.peers.trim().to_string() };
    let token = shared.cfg.tokens.first().map(|t| t.token.clone()).unwrap_or_default();
    let v = serde_json::json!({
        "v": 1, "app": "EasyMuse", "role": "pc",
        "network_name": et.network_name.trim(),
        "secret": et.secret.trim(),
        "peers": peers, "token": token, "port": shared.cfg.port,
    });
    format!("EasyMuse://pair/{}", b64url_encode(v.to_string().as_bytes()))
}
/// OS label announced to the mesh and shown on the 设备 page.
/// EasyTier's peer list carries no OS field, so the OS rides in the
/// announced hostname suffix: "zb-works [Windows]". The device page
/// parses the suffix back out and shows it as the system type.
fn os_label() -> &'static str {
    #[cfg(windows)] { "Windows" }
    #[cfg(target_os = "macos")] { "macOS" }
    #[cfg(target_os = "linux")] { "Linux" }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    { "未知系统" }
}
/// This machine's name (for the announced hostname when the user did
/// not set a custom one; previously EasyTier defaulted it for us, but
/// we now need the base name to append the OS suffix).
fn machine_hostname() -> String {
    for k in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() { return v.trim().to_string(); }
        }
    }
    if let Ok(v) = std::fs::read_to_string("/etc/hostname") {
        if !v.trim().is_empty() { return v.trim().to_string(); }
    }
    if let Ok(out) = no_window(&mut Command::new("hostname")).output() {
        let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !v.is_empty() { return v; }
    }
    String::new()
}
/// Hostname announced to the mesh: "<base> [<OS>]".
fn announced_hostname(custom: &str) -> String {
    let base = if custom.trim().is_empty() { machine_hostname() }
               else { custom.trim().to_string() };
    if base.is_empty() { return String::new(); }
    if base.ends_with(']') && base.contains(" [") { return base; } // already tagged
    format!("{base} [{}]", os_label())
}

/// TOML config for the in-process EasyTier instance (TCP hole punching on).
fn easytier_toml(et: &EasyTierCfg) -> String {
    let peers: Vec<&str> = et.peers.split(',').map(|x| x.trim()).filter(|x| !x.is_empty()).collect();
    let peers: Vec<&str> = if peers.is_empty() { vec![DEFAULT_PEER] } else { peers };
    let q = |v: &str| serde_json::to_string(v).unwrap_or_else(|_| "\"\"".into());
    let mut toml = String::from("instance_name = \"EasyMuse\"\n");
    let host = announced_hostname(&et.hostname);
    if !host.is_empty() {
        toml += &format!("hostname = {}\n", q(&host));
    }
    if et.ipv4.trim().is_empty() {
        toml += "dhcp = true\n";
    } else {
        toml += &format!("ipv4 = {}\n", q(et.ipv4.trim()));
    }
    toml += "listeners = [\"tcp://0.0.0.0:11010\", \"udp://0.0.0.0:11010\"]\n";
    // No rpc_portal: the 设备 page queries the in-process instance
    // directly (collect_network_infos_sync), no easytier-cli.
    toml += &format!("[network_identity]\nnetwork_name = {}\nnetwork_secret = {}\n",
                     q(et.network_name.trim()), q(et.secret.trim()));
    for peer in peers {
        toml += &format!("[[peer]]\nuri = {}\n", q(peer));
    }
    // Virtual NIC name EM_<network suffix> (user spec), e.g. muse-<suffix>
    // -> EM_<suffix>. Must live under [flags]: top-level dev_name is silently
    // dropped by easytier-core (verified: normalized config log shows it
    // only under [flags]; top-level gave tun dev="et_1" on Windows).
    if let Some(dev) = tun_dev_name(&et.network_name) {
        toml += &format!("[flags]\ndev_name = {}\n", q(&dev));
    }
    toml
}

/// TUN adapter name EM_<network suffix> (user spec).
fn tun_dev_name(network_name: &str) -> Option<String> {
    let suffix: String = network_name.trim().rsplit('-').next().unwrap_or("")
        .chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
    if suffix.is_empty() { None } else { Some(format!("EM_{suffix}")) }
}

/// Windows: does a network adapter with this name still exist?
/// A residual EM_xxx from the previous core (killed but driver not
/// yet released, or orphaned by a crashed EasyMuse) makes the next
/// core fail with "Failed to create adapter".
#[cfg(windows)]
fn adapter_exists(name: &str) -> bool {
    let out = no_window(&mut Command::new("netsh"))
        .args(["interface", "show", "interface"]).output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).contains(name),
        Err(_) => false,
    }
}

/// Windows: kill orphaned easytier-core processes that WE spawned
/// (exe under our config bin dir) but lost track of -- e.g. EasyMuse
/// crashed/was killed while core kept the TUN adapter. A user's own
/// easytier-core elsewhere is left alone.
#[cfg(windows)]
fn kill_orphan_core(bin_dir: &Path, log: &mut Vec<String>) {
    let out = no_window(&mut Command::new("powershell"))
        .args(["-NoProfile", "-NonInteractive", "-Command",
               "Get-Process easytier-core -ErrorAction SilentlyContinue |                 ForEach-Object { \"$($_.Id)|$($_.Path)\" }"])
        .output();
    let Ok(out) = out else { return };
    let bin = bin_dir.to_string_lossy().to_lowercase();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((pid, path)) = line.trim().split_once('|') else { continue };
        if path.trim().to_lowercase().starts_with(&bin) {
            log.push(format!("killing orphan easytier-core pid {pid} ({})", path.trim()));
            let _ = no_window(&mut Command::new("taskkill"))
                .args(["/PID", pid.trim(), "/F"])
                .stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
}

/// Before (re)starting core: clear orphan core + wait for the old
/// TUN adapter to be released, otherwise core logs
/// "Failed to create adapter" and runs without a virtual NIC.
fn cleanup_stale_adapter(sh: &Sh, bin_dir: &Path, dev: Option<&str>) {
    #[cfg(windows)]
    {
        let mut msgs = Vec::new();
        kill_orphan_core(bin_dir, &mut msgs);
        if !msgs.is_empty() {
            let mut s = sh.lock().unwrap();
            for m in msgs { s.log(m); }
        }
        if let Some(dev) = dev {
            for i in 0..16 { // up to ~8s
                if !adapter_exists(dev) {
                    if i > 0 {
                        sh.lock().unwrap()
                            .log(format!("old adapter {dev} released"));
                    }
                    return;
                }
                if i == 0 {
                    sh.lock().unwrap().log(format!(
                        "adapter {dev} still present, waiting for release..."));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            sh.lock().unwrap().log(format!(
                "WARN: adapter {dev} still present after 8s, starting anyway (auto-retry on failure)"));
        }
    }
    #[cfg(not(windows))]
    { let _ = (sh, bin_dir, dev); }
}

fn start_easytier(sh: &Sh) -> Result<(), String> {
    start_easytier_inner(sh, false)
}

fn start_easytier_inner(sh: &Sh, is_retry: bool) -> Result<(), String> {
    let (bin_dir, et) = {
        let mut s = sh.lock().unwrap();
        if s.et_instance.is_some() || s.et_starting {
            return Err("already running".into());
        }
        let et = s.cfg.easytier.clone();
        if et.network_name.trim().is_empty() || et.secret.trim().is_empty() {
            return Err("network name / secret required".into());
        }
        let bin_dir = ensure_wintun(&s)?;
        s.et_starting = true;
        if !is_retry { s.et_retries = 0; }
        (bin_dir, et)
    };
    // Clear residual adapter/orphan core from pre-v0.6.0 installs
    // before starting (outside the lock: waiting must not freeze
    // GUI/log threads).
    cleanup_stale_adapter(sh, &bin_dir, tun_dev_name(&et.network_name).as_deref());
    {
        let mut s = sh.lock().unwrap();
        s.et_starting = false;
        if s.et_instance.is_some() { return Err("already running".into()); }
    }
    // In-process instance (v0.6.0): same TOML as the old core child,
    // parsed in memory -- no config file with the secret on disk.
    // catch_unwind: a core panic must surface as an error, not take
    // the GUI down with it (panic=unwind in Cargo.toml).
    let toml = easytier_toml(&et);
    let started = std::panic::catch_unwind(|| -> Result<uuid::Uuid, String> {
        let cfg = easytier::common::config::TomlConfigLoader::new_from_str(&toml)
            .map_err(|e| format!("easytier config: {e}"))?;
        et_runtime().mgr.run_network_instance(
            cfg, easytier_core::instance::manager::ConfigFileControl::STATIC_CONFIG)
            .map_err(|e| format!("easytier start: {e}"))
    });
    let id = match started {
        Ok(Ok(id)) => id,
        Ok(Err(e)) => {
            let mut s = sh.lock().unwrap();
            s.et_error = e.clone();
            return Err(e);
        }
        Err(_) => {
            let e = "easytier start panicked".to_string();
            let mut s = sh.lock().unwrap();
            s.et_error = e.clone();
            return Err(e);
        }
    };
    {
        let mut s = sh.lock().unwrap();
        s.et_instance = Some(id);
        s.et_started_at = Some(Instant::now());
        s.et_error.clear();
        s.log("EasyTier started (in-process)".into());
        if !is_admin() {
            s.log("WARN: not admin, TUN virtual NIC creation will likely fail".into());
        }
    }
    // TUN / virtual-IP watchdog: if no virtual IP in 20s, say why.
    let sh4 = sh.clone();
    std::thread::spawn(move || {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_secs(1));
            let s = sh4.lock().unwrap();
            if s.et_instance.is_none() { return; }
            if s.bind_ips.iter().any(|i| !i.is_loopback()) {
                drop(s);
                let mut s = sh4.lock().unwrap();
                s.et_error.clear();
                s.et_retries = 0;
                s.log("TUN virtual IP ready".into());
                return;
            }
        }
        let mut s = sh4.lock().unwrap();
        if s.et_instance.is_some() {
            let msg = if is_admin() {
                "20s no virtual IP: TUN not created or peer unreachable, see [et] log"
            } else {
                "20s no virtual IP: not admin, TUN cannot be created. Run as administrator"
            };
            s.et_error = msg.into();
            s.log(format!("WARN: {msg}"));
        }
    });
    Ok(())
}
fn stop_easytier(sh: &Sh) { stop_easytier_inner(sh, true); }

/// Delete the in-process instance and wait for teardown, so an
/// immediate restart does not hit "Failed to create adapter" on
/// the residual EM_xxx adapter. Waiting outside the Shared lock
/// keeps GUI/log alive; block_on runs on the caller's thread
/// (never a tokio worker -- all callers are GUI/tray/retry threads).
fn stop_easytier_inner(sh: &Sh, reset_retries: bool) {
    let id = {
        let mut s = sh.lock().unwrap();
        s.et_started_at = None;
        if reset_retries { s.et_retries = 0; }
        s.et_instance.take()
    };
    if let Some(id) = id {
        let et = et_runtime();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            et.rt.block_on(et.mgr.delete_network_instances([id]))
        }));
        sh.lock().unwrap().log("EasyTier stopped (adapter released)".into());
    }
}

/// Instance reported "Failed to create adapter" (residual EM_xxx
/// not yet released): restart it with backoff, up to 3 times.
/// Each attempt goes through cleanup_stale_adapter's wait first.
fn schedule_adapter_retry(sh: &Sh) {
    let attempt = {
        let mut s = sh.lock().unwrap();
        if s.et_instance.is_none() || s.et_retries >= 3 { return; }
        s.et_retries += 1;
        s.et_retries
    };
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        let wait = Duration::from_secs(2 * attempt as u64);
        sh2.lock().unwrap().log(format!(
            "adapter create failed, retry {attempt}/3 in {}s", wait.as_secs()));
        std::thread::sleep(wait);
        if sh2.lock().unwrap().et_instance.is_none() { return; }
        stop_easytier_inner(&sh2, false);
        std::thread::sleep(Duration::from_millis(800));
        if let Err(e) = start_easytier_inner(&sh2, true) {
            sh2.lock().unwrap().log(format!("adapter retry start failed: {e}"));
        }
    });
}


// ---------------- peer / device list (v0.5.0) ----------------
#[derive(Clone, Default)]
struct PeerInfo {
    hostname: String, ipv4: String, cost: String,
    lat_ms: String, tunnel_proto: String, nat_type: String,
}
/// Query peers from the in-process instance (v0.6.0; was
/// easytier-cli against a local RPC portal). Local node first,
/// then peer routes -- same shape the cli JSON produced:
/// cost Local / p2p / relay(n), lat_ms, tunnel proto, NAT type.
fn query_peers(sh: &Sh) -> Result<Vec<PeerInfo>, String> {
    if sh.lock().unwrap().et_instance.is_none() {
        return Err("EasyTier 未运行".into());
    }
    // collect_network_infos_sync block_on's the ET runtime: call it
    // from a plain thread (device page spawns one), never a worker.
    let infos = std::panic::catch_unwind(|| et_runtime().mgr.collect_network_infos_sync())
        .map_err(|_| "peer query panicked".to_string())?
        .map_err(|e| format!("peer query: {e}"))?;
    let Some(info) = infos.values().next() else {
        return Err("EasyTier 实例未就绪".into());
    };
    if let Some(msg) = &info.error_msg {
        if !msg.is_empty() && info.peer_route_pairs.is_empty()
            && info.my_node_info.is_none() {
            return Err(msg.clone());
        }
    }
    let mut out = Vec::new();
    if let Some(my) = &info.my_node_info {
        out.push(PeerInfo {
            hostname: my.hostname.clone(),
            ipv4: my.virtual_ipv4.as_ref()
                .and_then(|v| v.address.as_ref())
                .map(|a| Ipv4Addr::from(a.addr).to_string())
                .unwrap_or_default(),
            cost: "Local".into(),
            lat_ms: "-".into(),
            tunnel_proto: "-".into(),
            nat_type: my.stun_info.as_ref()
                .map(|st| nat_type_name(st.udp_nat_type))
                .unwrap_or_else(|| "Unknown".into()),
        });
    }
    for pair in &info.peer_route_pairs {
        let Some(route) = &pair.route else { continue };
        let lat_ms = if route.cost == 1 {
            pair.peer.as_ref()
                .and_then(|p| p.conns.iter()
                    .filter_map(|c| c.stats.as_ref().map(|st| st.latency_us))
                    .min())
                .map(|us| format!("{:.2}", us as f64 / 1000.0))
                .unwrap_or_else(|| "0.00".into())
        } else {
            format!("{:.2}", route.path_latency_latency_first
                .unwrap_or(route.path_latency) as f64)
        };
        let mut protos: Vec<String> = Vec::new();
        if let Some(p) = &pair.peer {
            for c in &p.conns {
                if let Some(t) = &c.tunnel {
                    if !t.tunnel_type.is_empty() && !protos.contains(&t.tunnel_type) {
                        protos.push(t.tunnel_type.clone());
                    }
                }
            }
        }
        out.push(PeerInfo {
            hostname: route.hostname.clone(),
            ipv4: route.ipv4_addr.as_ref()
                .and_then(|v| v.address.as_ref())
                .map(|a| Ipv4Addr::from(a.addr).to_string())
                .unwrap_or_default(),
            cost: if route.cost == 1 { "p2p".into() }
                  else { format!("relay({})", route.cost) },
            lat_ms,
            tunnel_proto: protos.join(","),
            nat_type: route.stun_info.as_ref()
                .map(|st| nat_type_name(st.udp_nat_type))
                .unwrap_or_else(|| "Unknown".into()),
        });
    }
    Ok(out)
}
fn nat_type_name(v: i32) -> String {
    match v {
        1 => "OpenInternet", 2 => "NoPAT", 3 => "FullCone",
        4 => "Restricted", 5 => "PortRestricted", 6 => "Symmetric",
        7 => "SymUdpFirewall", 8 => "SymmetricEasyInc",
        9 => "SymmetricEasyDec", _ => "Unknown",
    }.into()
}
/// (display name, system type) for a peer. New EasyMuse builds announce
/// "name [Windows|Linux|macOS]" (see announced_hostname); peers without
/// the tag are inferred where safe (this machine, the public node,
/// Muse cloud) and honestly labelled 未知系统 otherwise (old version).
fn peer_name_os(p: &PeerInfo) -> (String, String) {
    let host = p.hostname.trim();
    if let Some(open) = host.rfind(" [") {
        if host.ends_with(']') {
            let tag = &host[open + 2..host.len() - 1];
            if ["Windows", "Linux", "macOS", "Muse云端"].contains(&tag) {
                return (host[..open].to_string(), tag.to_string());
            }
        }
    }
    let os = if p.cost == "Local" { os_label().to_string() }
        else if host.starts_with("PublicServer") { "Linux（公共节点）".into() }
        else if host == "muse-cloud" { "Muse云端".into() }
        else { "未知系统".into() };
    (host.to_string(), os)
}
fn conn_label(p: &PeerInfo) -> String {
    match p.cost.as_str() {
        "Local" => "本机".into(),
        "p2p" if !p.tunnel_proto.is_empty() => format!("直连 {}", p.tunnel_proto.to_uppercase()),
        "p2p" => "直连".into(),
        c if c.starts_with("relay") => "中继".into(),
        c => c.to_string(),
    }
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

// ---------- Muse Windows client one-click install (v0.6.2) ----------
// Downloads the official Muse from Meta package (main msixbundle +
// WindowsAppRuntime dependency for this CPU) via easymuse.cn's 302
// resolver (bytes come straight from Microsoft's CDN), verifies
// SHA256, then installs with Add-AppxPackage and launches Muse.

#[derive(Clone)]
enum MuseInstallState {
    Idle,
    Working(String),
    Done(String),
    Error(String),
}
type MuseInstall = Arc<Mutex<MuseInstallState>>;

const MUSE_PARSE_API: &str =
    "https://easymuse.cn/api/parse?input=9PPFK9B2FP5M";

fn muse_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" }
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = s.bytes().filter(|b| *b != b'=').collect();
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        let mut acc: u32 = 0;
        for (i, b) in chunk.iter().enumerate() {
            acc |= val(*b)? << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 { out.push((acc >> 8) as u8); }
        if chunk.len() > 3 { out.push(acc as u8); }
    }
    Some(out)
}

fn sha256_b64_matches(path: &Path, expect_b64: &str) -> bool {
    if expect_b64.is_empty() { return true; }
    let Some(expect) = b64_decode(expect_b64) else { return false };
    let Ok(data) = std::fs::read(path) else { return false };
    let hex = sha256_hex(&data);
    let got: Vec<u8> = (0..hex.len()).step_by(2)
        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect();
    got == expect
}

#[cfg(windows)]
fn powershell(script: &str) -> Result<String, String> {
    let out = no_window(&mut Command::new("powershell"))
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass",
               "-Command", script])
        .output().map_err(|e| format!("powershell: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string()
        + &String::from_utf8_lossy(&out.stderr);
    if out.status.success() { Ok(text) } else { Err(text.trim().to_string()) }
}

#[cfg(windows)]
fn muse_installed_version() -> Option<String> {
    let out = powershell(
        "(Get-AppxPackage -Name Facebook.Muse).Version.ToString()").ok()?;
    let v = out.trim().lines().next()?.trim().to_string();
    if v.is_empty() { None } else { Some(v) }
}

fn install_muse(sh: &Sh, state: &MuseInstall) {
    let set = |s: MuseInstallState| *state.lock().unwrap() = s;
    let work = |state: &MuseInstall| -> Result<String, String> {
        #[cfg(not(windows))]
        {
            let _ = state;
            return Err("Muse 客户端只有 Windows 版，请在 Windows 电脑上安装".into());
        }
        #[cfg(windows)]
        {
            if let Some(v) = muse_installed_version() {
                let _ = powershell(
                    "Start-Process 'shell:AppsFolder\\Facebook.Muse_8xx8rvfyw5nnt!App'");
                return Ok(format!("Muse 已安装（v{v}），已为你打开"));
            }
            set(MuseInstallState::Working("正在解析最新版…".into()));
            let text = https::get_text(MUSE_PARSE_API, Duration::from_secs(60))?;
            let v: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| format!("解析接口返回异常: {e}"))?;
            let files = v["files"].as_array()
                .ok_or("解析接口没有文件列表")?;
            let arch = muse_arch();
            let pick = |kind: &str| files.iter().find(|f| {
                f["kind"].as_str() == Some(kind)
                    && (kind == "main" || f["arch"].as_str() == Some(arch))
            });
            let dep = pick("dependency");
            let main = pick("main").ok_or("没找到 Muse 主安装包")?;
            let dir = sh.lock().unwrap().cfg_dir.join("muse-install");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let mut paths: Vec<PathBuf> = Vec::new();
            for f in [dep, Some(main)].into_iter().flatten() {
                let name = f["filename"].as_str().unwrap_or("package.msix");
                let size = f["size"].as_u64().unwrap_or(0);
                let sha = f["sha256"].as_str().unwrap_or("");
                let dest = dir.join(name);
                let label = if f["kind"].as_str() == Some("main") {
                    "Muse 主包"
                } else { "依赖包" };
                if dest.exists() && sha256_b64_matches(&dest, sha) {
                    set(MuseInstallState::Working(
                        format!("{label}已下载，校验通过")));
                } else {
                    let path = f["downloadPath"].as_str()
                        .ok_or("文件没有下载入口")?;
                    let url = format!("https://easymuse.cn{path}");
                    let part = dir.join(format!("{name}.part"));
                    let st = state.clone();
                    https::download(&url, &part, Duration::from_secs(1800),
                        &mut |got| {
                            let pct = if size > 0 {
                                got.saturating_mul(100) / size
                            } else { 0 };
                            *st.lock().unwrap() = MuseInstallState::Working(
                                format!("正在下载{label}… {pct}% ({:.0}/{:.0} MB)",
                                    got as f64 / 1_048_576.0,
                                    size as f64 / 1_048_576.0));
                        })?;
                    if !sha256_b64_matches(&part, sha) {
                        let _ = std::fs::remove_file(&part);
                        return Err(format!("{label} SHA256 校验失败，已删除，请重试"));
                    }
                    std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
                }
                paths.push(dest);
            }
            set(MuseInstallState::Working("下载完成，正在安装…".into()));
            // Dependency first; if a newer runtime is already present
            // Add-AppxPackage errors, which must not block the main pkg.
            for (i, p) in paths.iter().enumerate() {
                let script = format!(
                    "Add-AppxPackage -Path '{}' -ForceApplicationShutdown",
                    p.display().to_string().replace('\'', "''"));
                match powershell(&script) {
                    Ok(_) => {}
                    Err(e) if i + 1 < paths.len() => {
                        sh.lock().unwrap().log(format!(
                            "muse dep install note: {}", &e[..e.len().min(300)]));
                    }
                    Err(e) => return Err(format!("安装失败: {}",
                        &e[..e.len().min(400)])),
                }
            }
            let _ = powershell(
                "Start-Process 'shell:AppsFolder\\Facebook.Muse_8xx8rvfyw5nnt!App'");
            let ver = muse_installed_version().unwrap_or_default();
            Ok(if ver.is_empty() {
                "Muse 安装完成，已为你打开".into()
            } else {
                format!("Muse v{ver} 安装完成，已为你打开")
            })
        }
    };
    match work(state) {
        Ok(msg) => {
            sh.lock().unwrap().log(format!("muse install: {msg}"));
            set(MuseInstallState::Done(msg));
        }
        Err(e) => {
            sh.lock().unwrap().log(format!("muse install failed: {e}"));
            set(MuseInstallState::Error(e));
        }
    }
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
    import_code: String,
    upd: Upd,
    upd_dismissed: bool,
    muse_install: MuseInstall,
    peers: Arc<Mutex<Result<Vec<PeerInfo>, String>>>,
    peers_at: Option<Instant>,
#[cfg(windows)] _tray: Option<tray_icon::TrayIcon>,
}
impl App {
    fn save_cfg(&self) { self.sh.lock().unwrap().save_to_disk(); }

    fn one_click_start(&mut self) {
        {
            let mut s = self.sh.lock().unwrap();
            if s.cfg.easytier.network_name.trim().is_empty() {
                s.cfg.easytier.network_name = format!("muse-{}", &gen_token()[..12]);
            }
            if s.cfg.easytier.secret.trim().is_empty() {
                s.cfg.easytier.secret = gen_token();
            }
            if s.cfg.easytier.peers.trim().is_empty() {
                s.cfg.easytier.peers = DEFAULT_PEER.to_string();
            }
            if s.cfg.tokens.is_empty() {
                let tok = gen_token();
                s.cfg.tokens.push(TokenEntry { name: "pairing".into(), token: tok, scope: "read".into() });
            }
            s.save_to_disk();
            self.pair_code = pairing_code(&s);
        }
        self.status = match start_easytier(&self.sh) {
            Ok(_) => "已创建网络，组网中。复制配对码发给 Muse 加入".into(),
            Err(e) => format!("启动失败: {e}"),
        };
    }

    /// Import a pairing code and join that network. Main flow: Muse
    /// creates the network and sends the code, this PC joins it and
    /// adopts the code's token (read-only) so Muse can connect
    /// directly. A code from another PC only brings the network
    /// identity; this machine keeps its own token. Then (re)starts
    /// EasyTier.
    fn import_pairing(&mut self) {
        let imported = match parse_pairing_code(&self.import_code) {
            Ok(v) => v,
            Err(e) => { self.status = format!("导入失败: {e}"); return; }
        };
        if self.sh.lock().unwrap().et_instance.is_some() { stop_easytier(&self.sh); }
        let net = imported.network_name.clone();
        let from_muse = imported.role == "muse" && !imported.token.is_empty();
        {
            let mut s = self.sh.lock().unwrap();
            s.cfg.easytier.network_name = imported.network_name;
            s.cfg.easytier.secret = imported.secret;
            s.cfg.easytier.peers = imported.peers;
            s.cfg.easytier.ipv4.clear(); // DHCP: old static IP may clash
            if from_muse {
                // Adopt Muse's token (read-only unless the same token
                // was already promoted by the user on this machine).
                if let Some(t) = s.cfg.tokens.iter_mut()
                    .find(|t| t.token == imported.token) {
                    t.name = "muse".into();
                } else {
                    s.cfg.tokens.retain(|t| t.name != "muse");
                    s.cfg.tokens.insert(0, TokenEntry { name: "muse".into(),
                        token: imported.token.clone(), scope: "read".into() });
                }
            } else if s.cfg.tokens.is_empty() {
                s.cfg.tokens.push(TokenEntry { name: "pairing".into(),
                    token: gen_token(), scope: "read".into() });
            }
            s.save_to_disk();
            s.log(format!("imported pairing code ({}), joined network {net}",
                          if from_muse { "muse-created" } else { "pc-created" }));
            self.pair_code = pairing_code(&s);
        }
        self.import_code.clear();
        self.status = match start_easytier(&self.sh) {
            Ok(_) if from_muse => format!(
                "已加入 Muse 创建的网络 {net}，组网中。Muse 已在同一网络，无需再发配对码（Token 默认只读）"),
            Ok(_) => format!("已加入网络 {net}，组网中。复制本机配对码发给 Muse，它就能连这台"),
            Err(e) => format!("已导入网络 {net}，启动失败: {e}"),
        };
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Faster repaint while an update downloads so the % moves.
        let downloading = matches!(*self.upd.lock().unwrap(),
            UpdateState::Downloading(..))
            || matches!(*self.muse_install.lock().unwrap(),
                MuseInstallState::Working(_));
        ctx.request_repaint_after(Duration::from_millis(
            if downloading { 200 } else { 1000 }));
        // Tray events are handled via set_event_handler (see make_tray):
        // polling try_recv here never fires while the window is hidden,
        // because eframe stops calling update() and the loop sleeps.
        #[cfg(windows)]
        if SHOW_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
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
            // Remembering covers the whole directory (incl. subfiles,
            // read+write), not just this one file/op -- otherwise syncing
            // a folder prompts once per file.
            let remember_dir = rule_dir_for(Path::new(&path));
            let remember_op = if op == "exec" { "exec" } else { "file" };
            egui::Window::new(format!("授权请求 #{id}"))
                .collapsible(false).resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!("操作: {op}"));
                    ui.label(format!("路径: {path}"));
                    if !detail.is_empty() && detail != path { ui.label(format!("详情: {detail}")); }
                    ui.label("此路径在工作目录外。");
                    ui.label(format!("记住后授权目录: {}（{}），子文件不再弹。",
                        remember_dir.display(), rule_op_label(remember_op)));
                    ui.horizontal(|ui| {
                        if ui.button("允许一次").clicked() { decision = Some(Some(false)); }
                        if ui.button("允许并记住此目录").clicked() { decision = Some(Some(true)); }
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
                                let dir = rule_dir_for(Path::new(&req.path));
                                let rop = if req.op == "exec" { "exec" } else { "file" };
                                s.cfg.rules.push(Rule {
                                    prefix: dir.to_string_lossy().to_string(),
                                    op: rop.into() });
                                s.cfg.rules = normalize_rules(std::mem::take(&mut s.cfg.rules));
                                s.save_to_disk();
                                s.log(format!("AUTH remembered dir {} ({})",
                                    dir.display(), rule_op_label(rop)));
                                // Release other queued requests this rule
                                // now covers instead of popping each one.
                                let rules = s.cfg.rules.clone();
                                let mut i = 0;
                                while i < s.pending.len() {
                                    let p = &s.pending[i];
                                    let covered = rules.iter().any(|r|
                                        rule_covers(&r.op, &p.op)
                                        && Path::new(&p.path).starts_with(
                                            canonical(Path::new(&r.prefix))));
                                    if covered {
                                        let p = s.pending.remove(i);
                                        s.log(format!("AUTH auto-allowed by dir rule {} {}",
                                            p.op, p.path));
                                        let _ = p.reply.send(true);
                                    } else { i += 1; }
                                }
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
        // set_visuals every frame is wasted work; do it once.
        static VISUALS_DONE: std::sync::Once = std::sync::Once::new();
        let mut visuals = egui::Visuals::light();
        // Input boxes: visible border + slightly grey fill so fields
        // don't blend into the white background (user screenshot).
        visuals.extreme_bg_color = egui::Color32::from_rgb(0xf0, 0xf1, 0xf6);
        for w in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered,
                  &mut visuals.widgets.active] {
            w.bg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(0x9a, 0xa0, 0xb8));
            w.rounding = egui::Rounding::same(6.0);
        }
        VISUALS_DONE.call_once(|| ctx.set_visuals(visuals));
        let upd_state = self.upd.lock().unwrap().clone();
        egui::SidePanel::left("nav").exact_width(76.0)
            .frame(egui::Frame::none().fill(light).inner_margin(egui::Margin::same(8.0)))
            .show(ctx, |ui| {
                ui.add_space(10.0);
                let show_log = self.sh.lock().unwrap().cfg.show_log;
                if !show_log && self.tab == 4 { self.tab = 2; }
                for (i, name) in [(0usize, "主页"), (1, "设备"), (2, "设置"), (3, "权限"), (4, "日志")] {
                    if i == 4 && !show_log { continue; }
                    let sel = self.tab == i;
                    let btn = egui::Button::new(
                        { let t = egui::RichText::new(name).size(15.0)
                            .color(if sel { blue } else { egui::Color32::DARK_GRAY });
                          if sel { t.strong() } else { t } })
                        .fill(if sel { egui::Color32::from_rgb(0xdf, 0xe3, 0xfb) } else { egui::Color32::TRANSPARENT })
                        .rounding(12.0).min_size(egui::vec2(58.0, 52.0));
                    if ui.add(btn).clicked() { self.tab = i; }
                    ui.add_space(6.0);
                }
                // Version + update check live here (bottom-left), not
                // as a home-page row: that row pushed the home page
                // into a scrollbar (user screenshot 2027-01-01).
                // Green dot = latest, yellow = new version; click
                // the version text to check (text -> 正在检查…),
                // new version turns the dot yellow and pops the
                // 发现新版 dialog (Ready state below).
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    let (dot, label, hover) = update_indicator(&upd_state);
                    let mut job = egui::text::LayoutJob::default();
                    job.append("● ", 0.0, egui::TextFormat {
                        font_id: egui::FontId::proportional(9.0),
                        color: dot, ..Default::default() });
                    job.append(&label, 0.0, egui::TextFormat {
                        font_id: egui::FontId::proportional(11.0),
                        color: egui::Color32::from_rgb(0x66, 0x6b, 0x80),
                        ..Default::default() });
                    let resp = ui.add(egui::Button::new(job)
                        .fill(egui::Color32::TRANSPARENT).frame(false)
                        .min_size(egui::vec2(58.0, 22.0)))
                        .on_hover_text(hover);
                    if resp.clicked() {
                        match &upd_state {
                            // Already downloaded: reopen the dialog.
                            UpdateState::Ready(..) => self.upd_dismissed = false,
                            UpdateState::Checking | UpdateState::Downloading(..) => {}
                            _ => {
                                self.upd_dismissed = false;
                                let (sh2, upd2) = (self.sh.clone(), self.upd.clone());
                                std::thread::spawn(move || check_update(&sh2, &upd2));
                            }
                        }
                    }
                });
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(egui::Color32::WHITE)
                .inner_margin(egui::Margin::same(20.0)))
            .show(ctx, |ui| {
            // update ready: confirm -> replace exe + auto restart
            if let UpdateState::Ready(info, path) = &upd_state {
                if !self.upd_dismissed {
                    let mut act = 0; // 1 restart now, 2 later
                    egui::Window::new("发现新版").collapsible(false).resizable(false)
                        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                        .show(ctx, |ui| {
                            ui.label(egui::RichText::new(format!(
                                "EasyMuse v{} 已下载并校验完成。", info.version)).size(15.0));
                            ui.label(egui::RichText::new(
                                "确认后自动重启到新版，配置和组网信息保留。").size(13.0).weak());
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                let b = egui::Button::new(egui::RichText::new("立即重启更新")
                                    .size(15.0).color(egui::Color32::WHITE))
                                    .fill(blue).rounding(8.0).min_size(egui::vec2(140.0, 38.0));
                                if ui.add(b).clicked() { act = 1; }
                                if ui.button("稍后").clicked() { act = 2; }
                            });
                        });
                    if act == 1 {
                        match apply_update(&self.sh, path) {
                            Ok(_) => {}
                            Err(e) => { self.status = format!("更新失败: {e}");
                                        *self.upd.lock().unwrap() = UpdateState::Error(e); }
                        }
                    } else if act == 2 { self.upd_dismissed = true; }
                }
            }
            match self.tab {
                0 => { egui::ScrollArea::vertical()
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                    let (running, vip, net, started, home_port, home_et_error) = {
                        let s = self.sh.lock().unwrap();
                        let vip = s.bind_ips.iter()
                            .find(|i| !i.is_loopback()).map(|i| i.to_string());
                        if self.pair_code.is_empty()
                            && !s.cfg.easytier.network_name.trim().is_empty()
                            && !s.cfg.easytier.secret.trim().is_empty() {
                            self.pair_code = pairing_code(&s);
                        }
                        (s.et_instance.is_some(), vip,
                         s.cfg.easytier.network_name.clone(), s.et_started_at,
                         s.cfg.port, s.et_error.clone())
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
                        ui.painter().circle_filled(c + egui::vec2(0.0, 6.0), 72.0,
                            egui::Color32::from_rgba_unmultiplied(0x4a, 0x5f, 0xd6, 36));
                        ui.painter().circle_stroke(c, 78.0, egui::Stroke::new(2.0_f32,
                            egui::Color32::from_rgba_unmultiplied(0x4a, 0x5f, 0xd6, 60)));
                        ui.painter().circle_filled(c, 72.0, col);
                        ui.painter().circle_filled(c + egui::vec2(-22.0, -26.0), 30.0,
                            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 28));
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
                        resp.on_hover_text(if running { "点击停止" } else { "点击创建网络" });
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
                        .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(0xe2, 0xe5, 0xf0)))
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
                            home_port)).size(13.0).weak());
                    });
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 8.0) / 2.0;
                        let copy = egui::Button::new(
                            egui::RichText::new("复制配对码").size(15.0).color(egui::Color32::WHITE))
                            .fill(blue).rounding(10.0).min_size(egui::vec2(w, 42.0));
                        if ui.add_enabled(!self.pair_code.is_empty(), copy).clicked() {
                            ctx.copy_text(self.pair_code.clone());
                            self.status = "配对码已复制，发给 Muse 加入网络".into();
                        }
                        let main_btn = egui::Button::new(
                            egui::RichText::new(if running { "停止" } else { "创建网络" }).size(15.0))
                            .fill(egui::Color32::from_rgb(0xe6, 0xe8, 0xf2))
                            .rounding(10.0).min_size(egui::vec2(w, 42.0));
                        if ui.add(main_btn).clicked() {
                            if running { stop_easytier(&self.sh); self.status.clear(); }
                            else { self.one_click_start(); }
                        }
                    });
                    // import pairing code: join another machine's network
                    ui.add_space(14.0);
                    egui::Frame::none().fill(light).rounding(14.0)
                        .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(0xe2, 0xe5, 0xf0)))
                        .inner_margin(egui::Margin::same(16.0)).show(ui, |ui| {
                        ui.label(egui::RichText::new("加入网络（导入配对码）").size(15.0).strong());
                        ui.add_space(2.0);
                        ui.label(egui::RichText::new(
                            "粘贴 Muse 发给你的配对码，加入它创建的网络；也可粘贴另一台电脑的配对码同网")
                            .size(12.0).weak());
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let btn_w = 110.0;
                            ui.add(egui::TextEdit::singleline(&mut self.import_code)
                                .hint_text("粘贴 EasyMuse://pair/...")
                                .desired_width((ui.available_width() - btn_w - 8.0).max(80.0)));
                            let b = egui::Button::new(egui::RichText::new("导入并加入")
                                .size(14.0).color(egui::Color32::WHITE))
                                .fill(blue).rounding(10.0).min_size(egui::vec2(btn_w, 36.0));
                            if ui.add_enabled(!self.import_code.trim().is_empty(), b).clicked() {
                                self.import_pairing();
                            }
                        });
                    });
                    // One-click Muse Windows client install (v0.6.2)
                    ui.add_space(14.0);
                    egui::Frame::none().fill(light).rounding(14.0)
                        .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(0xe2, 0xe5, 0xf0)))
                        .inner_margin(egui::Margin::same(16.0)).show(ui, |ui| {
                        ui.label(egui::RichText::new("Muse Windows 客户端").size(15.0).strong());
                        ui.add_space(2.0);
                        ui.label(egui::RichText::new(
                            "还没装 Muse？一键下载官方安装包并直接安装（微软 CDN 直链，含依赖包）")
                            .size(12.0).weak());
                        ui.add_space(8.0);
                        let muse_state = self.muse_install.lock().unwrap().clone();
                        let working = matches!(muse_state, MuseInstallState::Working(_));
                        let btn = egui::Button::new(egui::RichText::new(
                            if working { "安装中…" } else { "一键下载并安装 Muse" })
                            .size(15.0).color(egui::Color32::WHITE))
                            .fill(blue).rounding(10.0)
                            .min_size(egui::vec2(ui.available_width(), 42.0));
                        if ui.add_enabled(!working, btn).clicked() {
                            *self.muse_install.lock().unwrap() =
                                MuseInstallState::Working("正在解析最新版…".into());
                            let (sh2, st2) = (self.sh.clone(), self.muse_install.clone());
                            std::thread::spawn(move || install_muse(&sh2, &st2));
                        }
                        match &muse_state {
                            MuseInstallState::Working(m) => {
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new(m).size(13.0).color(blue));
                            }
                            MuseInstallState::Done(m) => {
                                ui.add_space(6.0);
                                ui.colored_label(egui::Color32::from_rgb(0x2e, 0xa8, 0x4e), m);
                            }
                            MuseInstallState::Error(m) => {
                                ui.add_space(6.0);
                                ui.colored_label(egui::Color32::from_rgb(0xc0, 0x30, 0x30),
                                    format!("安装失败: {m}"));
                            }
                            MuseInstallState::Idle => {}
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
                    let et_error = home_et_error;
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
                    // Refresh peers every 3s on a background thread, only
                    // while EasyTier runs. Single-flight:
                    // never spawn a second query while one is in flight.
                    let running = self.sh.lock().unwrap().et_instance.is_some();
                    static PEERS_BUSY: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    let stale = self.peers_at.map(|t| t.elapsed() > Duration::from_secs(3))
                        .unwrap_or(true);
                    if running && stale
                        && !PEERS_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        self.peers_at = Some(Instant::now());
                        let (sh2, peers2) = (self.sh.clone(), self.peers.clone());
                        std::thread::spawn(move || {
                            let r = query_peers(&sh2);
                            *peers2.lock().unwrap() = r;
                            PEERS_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("设备").size(20.0).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("刷新").clicked() { self.peers_at = None; }
                        });
                    });
                    ui.label(egui::RichText::new("同一网络内的设备").size(13.0).weak());
                    ui.add_space(12.0);
                    if !running {
                        ui.label(egui::RichText::new("未组网。回主页加入或创建网络后，这里显示同网络设备。")
                            .size(14.0).weak());
                    } else {
                        let peers = self.peers.lock().unwrap().clone();
                        match peers {
                            Err(e) => {
                                ui.colored_label(egui::Color32::from_rgb(0xc0, 0x30, 0x30),
                                    format!("查询失败: {e}"));
                            }
                            Ok(list) if list.is_empty() => {
                                ui.label(egui::RichText::new("查询中…").size(14.0).weak());
                            }
                            Ok(list) => {
                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    for peer in &list {
                                        let local = peer.cost == "Local";
                                        egui::Frame::none()
                                            .fill(egui::Color32::from_rgb(0xf7, 0xf8, 0xfc))
                                            .rounding(12.0)
                                            .stroke(egui::Stroke::new(1.0_f32,
                                                egui::Color32::from_rgb(0xe2, 0xe5, 0xf0)))
                                            .inner_margin(egui::Margin::same(14.0))
                                            .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.painter().circle_filled(
                                                    ui.cursor().min + egui::vec2(5.0, 10.0), 5.0,
                                                    if local { blue }
                                                    else { egui::Color32::from_rgb(0x2e, 0xa8, 0x4e) });
                                                ui.add_space(16.0);
                                                ui.vertical(|ui| {
                                                    let (name, os) = peer_name_os(peer);
                                                    ui.label(egui::RichText::new(
                                                        if name.is_empty() { "未知设备".to_string() }
                                                        else { name })
                                                        .size(16.0).strong());
                                                    ui.label(egui::RichText::new(format!(
                                                        "{} · {}",
                                                        if peer.ipv4.is_empty() {
                                                            "无虚拟 IP".to_string()
                                                        } else { peer.ipv4.clone() },
                                                        os))
                                                        .size(13.0).weak());
                                                });
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                    ui.vertical(|ui| {
                                                        let lat = if peer.lat_ms == "-" || peer.lat_ms.is_empty() {
                                                            "—".to_string()
                                                        } else {
                                                            format!("{:.0} ms",
                                                                peer.lat_ms.parse::<f64>().unwrap_or(0.0))
                                                        };
                                                        ui.label(egui::RichText::new(lat)
                                                            .size(15.0).color(blue));
                                                        ui.label(egui::RichText::new(conn_label(peer))
                                                            .size(12.0).weak());
                                                    });
                                                });
                                            });
                                        });
                                        ui.add_space(10.0);
                                    }
                                });
                            }
                        }
                    }
                }
                2 => {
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
                    setting_row(ui, "工作目录", &display_path(&wd.display().to_string()), |ui| {
                        if ui.button("打开").clicked() { open_dir(&wd.display().to_string()); }
                        ui.label(egui::RichText::new("程序所在目录").size(13.0).weak());
                    });
                    setting_row(ui, "监听地址", &ips, |ui| {
                        ui.label(egui::RichText::new(format!("端口 {port}")).size(13.0).weak());
                    });
                    let cfg_dir_str = self.sh.lock().unwrap().cfg_dir.display().to_string();
                    setting_row(ui, "配置目录", &display_path(&cfg_dir_str), |ui| {
                        if ui.button("打开").clicked() { open_dir(&cfg_dir_str); }
                        ui.label(egui::RichText::new("统一目录").size(13.0).weak());
                    });
                    let upd_desc = match &upd_state {
                        UpdateState::Checking => "正在检查更新…".to_string(),
                        UpdateState::Downloading(v, got, total) => download_progress_label(v, *got, *total),
                        UpdateState::Ready(info, _) => format!("v{} 已下载，确认后自动重启", info.version),
                        UpdateState::UpToDate => "已是最新版".to_string(),
                        UpdateState::Error(e) => format!("检查失败: {e}"),
                        UpdateState::Idle => "启动时自动检查；点左下版本号手动检查".to_string(),
                    };
                    setting_row(ui, "版本与更新",
                        &format!("当前 v{} · {upd_desc}", env!("CARGO_PKG_VERSION")), |ui| {
                        // Manual check lives on the bottom-left
                        // version text (green/yellow dot), not here.
                        let (dot, _, _) = update_indicator(&upd_state);
                        ui.colored_label(dot, "●");
                    });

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
                        ("网络密钥", "创建网络自动生成", &mut et2.secret),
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
                3 => {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.label(egui::RichText::new("权限").size(20.0).strong());
                    ui.label(egui::RichText::new("Token 与目录外授权").size(13.0).weak());
                    ui.add_space(10.0);
                    // ---- Token ----
                    section_title(ui, "Token");
                    let tokens: Vec<(String, String, String)> = {
                        let s = self.sh.lock().unwrap();
                        s.cfg.tokens.iter().map(|t| (t.name.clone(),
                            format!("{}…{} · 权限 {}", &t.token[..4.min(t.token.len())],
                                    &t.token[t.token.len().saturating_sub(4)..],
                                    scope_label(&t.scope)), t.scope.clone())).collect()
                    };
                    let mut del: Option<usize> = None;
                    let mut cycle: Option<usize> = None;
                    for (i, (name, masked, _scope)) in tokens.iter().enumerate() {
                        setting_row(ui, name, masked, |ui| {
                            if ui.button("删除").clicked() { del = Some(i); }
                            if ui.button("切换权限").on_hover_text(
                                "只读 → 读写 → 执行(等于完全控制本机) → 电脑控制(截屏+鼠标键盘)").clicked() {
                                cycle = Some(i);
                            }
                        });
                    }
                    if let Some(i) = cycle {
                        let mut s = self.sh.lock().unwrap();
                        if let Some(t) = s.cfg.tokens.get_mut(i) {
                            t.scope = match t.scope.as_str() {
                                "read" => "write".into(),
                                "write" => "exec".into(),
                                "exec" => "control".into(),
                                _ => "read".into(),
                            };
                        }
                        drop(s); self.save_cfg();
                    }
                    if let Some(i) = del {
                        self.sh.lock().unwrap().cfg.tokens.remove(i);
                        self.save_cfg();
                    }
                    setting_row(ui, "添加 Token", "新 Token 默认只读，建好后点切换权限提升", |ui| {
                        if ui.button("添加").clicked() {
                            let name = if self.new_token_name.trim().is_empty() {
                                "default".to_string()
                            } else { self.new_token_name.trim().to_string() };
                            let tok = gen_token();
                            self.last_token = tok.clone();
                            self.sh.lock().unwrap().cfg.tokens.push(TokenEntry { name, token: tok, scope: "read".into() });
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
                        setting_row(ui, "无", "目录外操作会弹窗让你授权，可按目录记住（含子文件）", |_ui| {});
                    }
                    let mut delr: Option<usize> = None;
                    for (i, (op, prefix)) in rules.iter().enumerate() {
                        setting_row(ui, &display_path(prefix), rule_op_label(op), |ui| {
                            if ui.button("删除").clicked() { delr = Some(i); }
                            if ui.button("打开").on_hover_text("在文件管理器中打开此目录").clicked() {
                                open_dir(prefix);
                            }
                        });
                    }
                    if let Some(i) = delr {
                        self.sh.lock().unwrap().cfg.rules.remove(i);
                        self.save_cfg();
                    }

                    if !self.status.is_empty() {
                        ui.add_space(10.0);
                        ui.label(&self.status);
                    }
                    });
                }
                _ => {
                    let log: Vec<String> = {
                        let s = self.sh.lock().unwrap();
                        let start = s.log.len().saturating_sub(200);
                        s.log[start..].to_vec()
                    };
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("日志").size(20.0).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("清空").clicked() {
                                self.sh.lock().unwrap().log.clear();
                            }
                            if ui.button("检测更新").clicked() {
                                let (sh2, upd2) = (self.sh.clone(), self.upd.clone());
                                std::thread::spawn(move || check_update(&sh2, &upd2));
                            }
                            let b = egui::Button::new(egui::RichText::new("一键复制")
                                .color(egui::Color32::WHITE)).fill(blue).rounding(8.0);
                            if ui.add(b).clicked() {
                                ctx.copy_text(log.join("\n"));
                                self.status = "日志已复制".into();
                            }
                        });
                    });
                    if !self.status.is_empty() {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(&self.status).size(13.0).color(blue));
                    }
                    ui.add_space(8.0);
                    egui::Frame::none().fill(egui::Color32::from_rgb(0xf7, 0xf8, 0xfc))
                        .rounding(10.0)
                        .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(0xe2, 0xe5, 0xf0)))
                        .inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
                        egui::ScrollArea::vertical().stick_to_bottom(true)
                            .max_height(ui.available_height() - 8.0).show(ui, |ui| {
                            for line in &log {
                                ui.label(egui::RichText::new(line).size(12.0)
                                    .family(egui::FontFamily::Monospace)
                                    .color(egui::Color32::from_rgb(0x33, 0x38, 0x4d)));
                            }
                            if log.is_empty() {
                                ui.label(egui::RichText::new("暂无日志").size(12.0).weak());
                            }
                        });
                    });
                }
            }
        });
    }
}

/// 32x32 RGBA app icon (blue rounded square, white sync arrows), same artwork
/// as assets/EasyMuse.ico embedded in the exe resources.
const ICON32: &[u8] = include_bytes!("../assets/icon32.rgba");

/// Set by tray handlers (double-click / menu 打开); App::update also
/// polls it so egui's own viewport state re-syncs to visible.
#[cfg(windows)]
static SHOW_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Bring the main window back from the tray. egui viewport commands
/// alone proved unreliable here: while hidden, eframe stops calling
/// update() and the queued Visible(true) never took effect (tray
/// double-click and menu 打开 both did nothing). So also show the
/// window natively via Win32, which works regardless of the egui
/// loop state, then re-sync egui via SHOW_REQUESTED in update().
#[cfg(windows)]
fn show_window(ctx: &egui::Context) {
    SHOW_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        extern "system" {
            fn FindWindowW(class: *const u16, title: *const u16) -> usize;
            fn ShowWindow(hwnd: usize, cmd: i32) -> i32;
            fn IsIconic(hwnd: usize) -> i32;
            fn SetForegroundWindow(hwnd: usize) -> i32;
            fn BringWindowToTop(hwnd: usize) -> i32;
        }
        let title: Vec<u16> = "EasyMuse.cn".encode_utf16()
            .chain(std::iter::once(0)).collect();
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd != 0 {
            ShowWindow(hwnd, 5); // SW_SHOW: un-hide from tray
            if IsIconic(hwnd) != 0 { ShowWindow(hwnd, 9); } // SW_RESTORE
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
    }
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
            "open" => {
                sh_menu.lock().unwrap().log("tray: open requested (menu)".into());
                show_window(&ctx_menu);
            }
            "quit" => {
                stop_easytier(&sh_menu);
                std::process::exit(0);
            }
            _ => {}
        }
    }));
    let ctx_click = ctx.clone();
    let sh_click = sh.clone();
    tray_icon::TrayIconEvent::set_event_handler(Some(move |ev: tray_icon::TrayIconEvent| {
        use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
        let open_it = match ev {
            TrayIconEvent::Click { button: MouseButton::Left,
                                   button_state: MouseButtonState::Up, .. } => true,
            TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => true,
            _ => false,
        };
        if open_it {
            sh_click.lock().unwrap().log("tray: open requested (click)".into());
            show_window(&ctx_click);
        }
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

// ---------------- single instance (v0.5.4) ----------------
// Avoid duplicate runs: a second launch (double-click again, old copy
// in another folder) used to start a second GUI + API server fighting
// over the port and the virtual NIC. Now the second process brings
// the existing window to front (Windows) and exits. The auto-update
// restart passes --after-update and waits for the old process to
// release the lock. EASYMUSE_ALLOW_MULTI=1 bypasses (testing only).
struct SingleInstance {
    #[cfg(windows)] _mutex: usize, // HANDLE kept open for process life
    #[cfg(not(windows))] _lock: PathBuf,
}
fn acquire_single_instance(cfg_dir: &Path, wait: bool) -> Option<SingleInstance> {
    if std::env::var_os("EASYMUSE_ALLOW_MULTI").is_some() {
        #[cfg(windows)] return Some(SingleInstance { _mutex: 0 });
        #[cfg(not(windows))] return Some(SingleInstance { _lock: PathBuf::new() });
    }
    let tries = if wait { 50 } else { 1 }; // --after-update: up to ~5s
    #[cfg(windows)]
    {
        fn wide(v: &str) -> Vec<u16> {
            v.encode_utf16().chain(std::iter::once(0)).collect()
        }
        extern "system" {
            fn CreateMutexW(attrs: *mut std::ffi::c_void, initial: i32,
                            name: *const u16) -> usize;
            fn GetLastError() -> u32;
            fn FindWindowW(class: *const u16, title: *const u16) -> usize;
            fn ShowWindow(hwnd: usize, cmd: i32) -> i32;
            fn SetForegroundWindow(hwnd: usize) -> i32;
            fn CloseHandle(h: usize) -> i32;
        }
        let name = wide("Local\\EasyMuse.cn.SingleInstance");
        for i in 0..tries {
            let h = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
            let err = unsafe { GetLastError() };
            if h != 0 && err != 183 { // not ERROR_ALREADY_EXISTS
                return Some(SingleInstance { _mutex: h });
            }
            if h != 0 { unsafe { CloseHandle(h) }; }
            if i + 1 < tries { std::thread::sleep(Duration::from_millis(100)); }
        }
        // Already running: surface its window (may be hidden in tray).
        let title = wide("EasyMuse.cn");
        let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if hwnd != 0 {
            // SW_SHOW un-hides from tray; SW_RESTORE alone does not.
            unsafe { ShowWindow(hwnd, 5); ShowWindow(hwnd, 9);
                     SetForegroundWindow(hwnd); }
        }
        None
    }
    #[cfg(not(windows))]
    {
        use std::io::Write;
        let lock = cfg_dir.join("instance.lock");
        // +3: clearing a stale lock must retry even when tries == 1.
        for i in 0..tries + 3 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Some(SingleInstance { _lock: lock });
                }
                Err(_) => {
                    // Stale lock from a crashed/exited run? Check pid.
                    let alive = std::fs::read_to_string(&lock).ok()
                        .and_then(|t| t.trim().parse::<u32>().ok())
                        .map(|pid| {
                            let cmd = std::fs::read(format!("/proc/{pid}/cmdline"))
                                .unwrap_or_default();
                            String::from_utf8_lossy(&cmd).to_lowercase()
                                .contains("easymuse")
                        }).unwrap_or(false);
                    if !alive {
                        let _ = std::fs::remove_file(&lock);
                        continue;
                    }
                    if i + 1 < tries { std::thread::sleep(Duration::from_millis(100)); }
                    else if !wait { break; }
                }
            }
        }
        None
    }
}

fn main() {
    // Windows: suppress modal system-error dialogs (missing DLL etc.)
    // for us and every child we spawn; a blocking dialog would freeze
    // the GUI as "not responding".
    #[cfg(windows)]
    unsafe {
        extern "system" { fn SetErrorMode(mode: u32) -> u32; }
        // SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX
        SetErrorMode(0x0001 | 0x8000);
    }
    let args: Vec<String> = std::env::args().collect();
    let headless = args.iter().any(|a| a == "--serve");
    let exe_dir = std::env::current_exe().ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    // Unified config dir (v0.5.0): %APPDATA%\EasyMuse / ~/.config/easymuse,
    // not the run directory. Migrate legacy exe-dir EasyMuse.json once.
    let cfg_dir = config_dir();
    let _ = std::fs::create_dir_all(&cfg_dir);
    // Single instance: second launch exits (existing window to front).
    let _single = match acquire_single_instance(
        &cfg_dir, args.iter().any(|a| a == "--after-update")) {
        Some(g) => g,
        None => {
            eprintln!("EasyMuse already running; not starting a second copy");
            return;
        }
    };
    let cfg_path = cfg_dir.join("EasyMuse.json");
    if !cfg_path.exists() {
        let legacy = exe_dir.join("EasyMuse.json");
        if legacy.exists() { let _ = std::fs::copy(&legacy, &cfg_path); }
    }
    // Clean up previous build (.old in APPDATA + run-dir remnants),
    // retrying while the old process exits.
    cleanup_old_exe(cfg_dir.clone());
    let mut cfg: Config = std::fs::read_to_string(&cfg_path).ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    // Upgrade old per-file / per-op remembered rules to per-directory
    // file rules so already-authorized folders stop prompting per file.
    let normalized = normalize_rules(cfg.rules.clone());
    if normalized.len() != cfg.rules.len()
        || normalized.iter().zip(&cfg.rules)
            .any(|(a, b)| a.prefix != b.prefix || a.op != b.op) {
        cfg.rules = normalized;
        if let Ok(s) = serde_json::to_string_pretty(&cfg) {
            let _ = std::fs::write(&cfg_path, s);
        }
    }
    // CLI overrides (testing)
    for w in args.windows(2) {
        match w[0].as_str() {
            "--port" => if let Ok(p) = w[1].parse() { cfg.port = p; },
            "--workdir" => cfg.workdir = w[1].clone(),
            "--token" => cfg.tokens.push(TokenEntry { name: "cli".into(), token: w[1].clone(), scope: "exec".into() }),
            _ => {}
        }
    }
    let shared = Arc::new(Mutex::new(Shared {
        cfg, cfg_path, cfg_dir, exe_dir, pending: vec![], next_id: 0, log: vec![],
        bind_ips: bind_ips(), et_instance: None, et_starting: false, et_retries: 0,
        et_started_at: None, et_error: String::new(), headless,
    }));
    if shared.lock().unwrap().cfg.tokens.is_empty() && !headless {
        let tok = gen_token();
        let mut s = shared.lock().unwrap();
        s.cfg.tokens.push(TokenEntry { name: "default".into(), token: tok.clone(), scope: "read".into() });
        s.save_to_disk();
        s.log(format!("first token generated: {tok}"));
    }
    install_et_log_forwarding(&shared);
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
    // Auto check update on startup (background; downloads automatically,
    // GUI asks before restarting into the new build).
    let upd: Upd = Arc::new(Mutex::new(UpdateState::Idle));
    {
        let (sh2, upd2) = (shared.clone(), upd.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            check_update(&sh2, &upd2);
        });
    }
    #[cfg(windows)] let sh_for_tray = shared.clone();
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut app = App {
        sh: shared, tab: 0, new_token_name: String::new(), last_token: String::new(),
        proxy_name: String::new(), proxy_port: String::new(),
        proxy_target: "127.0.0.1:".into(), status: String::new(), pair_code: String::new(),
        import_code: String::new(),
        upd, upd_dismissed: false,
        muse_install: Arc::new(Mutex::new(MuseInstallState::Idle)),
        peers: Arc::new(Mutex::new(Ok(vec![]))), peers_at: None,
        #[cfg(windows)] _tray: None,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([640.0, 600.0])
            .with_min_inner_size([560.0, 520.0])
            .with_title("EasyMuse.cn")
            .with_icon(egui::IconData {
                rgba: ICON32.to_vec(), width: 32, height: 32,
            }),
        ..Default::default()
    };
    let _ = eframe::run_native("EasyMuse.cn", options, Box::new(move |cc| {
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
    #[test]
    fn display_path_strips_verbatim_prefix() {
        assert_eq!(display_path(r"\\?\C:\Users\Administrator\.openpnp2\scripts"),
                   r"C:\Users\Administrator\.openpnp2\scripts");
        assert_eq!(display_path(r"\\?\UNC\server\share\dir"), r"\\server\share\dir");
        assert_eq!(display_path(r"C:\plain"), r"C:\plain");
        assert_eq!(display_path("/home/user/dir"), "/home/user/dir");
    }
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
    fn sha256_vectors() {
        assert_eq!(sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256_hex(&vec![b'a'; 1000000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    #[test]
    fn version_compare() {
        assert!(version_newer("0.5.0", "0.4.5"));
        assert!(version_newer("v1.0.0", "0.9.9"));
        assert!(!version_newer("0.4.5", "0.4.5"));
        assert!(!version_newer("0.4.4", "0.4.5"));
        assert!(!version_newer("v0.5.5", "0.5.5")); // no re-download same version
        assert!(!version_newer("0.5", "0.5.0"));
        assert!(version_newer("0.5.10", "0.5.9"));
        assert!(!version_newer("", "0.5.5"));
        assert!(!version_newer("garbage", "0.5.5"));
    }

    #[test]
    fn download_progress() {
        assert_eq!(download_percent(0, 100), Some(0));
        assert_eq!(download_percent(42, 100), Some(42));
        assert_eq!(download_percent(150, 100), Some(100));
        assert_eq!(download_percent(42, 0), None);
        assert!(download_progress_label("0.5.7", 5_242_880, 12_582_912)
            .contains("41%"));
    }

    #[test]
    fn update_indicator_dot_and_label() {
        let green = egui::Color32::from_rgb(0x2e, 0xa8, 0x4e);
        let yellow = egui::Color32::from_rgb(0xf0, 0xb4, 0x00);
        let (dot, label, _) = update_indicator(&UpdateState::UpToDate);
        assert_eq!(dot, green);
        assert_eq!(label, format!("v{}", env!("CARGO_PKG_VERSION")));
        let (dot, label, _) = update_indicator(&UpdateState::Checking);
        assert_eq!(dot, yellow);
        assert_eq!(label, "正在检查…");
        let ready = UpdateState::Ready(UpdateInfo {
            version: "9.9.9".into(), url: String::new(),
            sha256: String::new(), size: 0 }, PathBuf::new());
        let (dot, _, hover) = update_indicator(&ready);
        assert_eq!(dot, yellow);
        assert!(hover.contains("9.9.9"));
        let (dot, label, _) = update_indicator(
            &UpdateState::Downloading("9.9.9".into(), 50, 100));
        assert_eq!(dot, yellow);
        assert_eq!(label, "下载 50%");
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
    fn pairing_import_parse() {
        let v = serde_json::json!({"v":1,"app":"EasyMuse",
            "network_name":"muse-abcdef123456","secret":"s3cret",
            "peers":"tcp://public.easymuse.cn:11010","token":"tok","port":27185});
        let code = format!("EasyMuse://pair/{}", b64url_encode(v.to_string().as_bytes()));
        let p = parse_pairing_code(&code).unwrap();
        assert_eq!(p.network_name, "muse-abcdef123456");
        assert_eq!(p.secret, "s3cret");
        // pasted with surrounding chat text
        let p2 = parse_pairing_code(&format!("配对码是 {code} 你加入吧")).unwrap();
        assert_eq!(p2.network_name, "muse-abcdef123456");
        // Muse-created code carries role + token for the PC to adopt
        let v2 = serde_json::json!({"v":1,"app":"EasyMuse","role":"muse",
            "network_name":"muse-abcdef123456","secret":"s3cret",
            "peers":"tcp://public.easymuse.cn:11010","token":"tok2","port":27185});
        let code2 = format!("EasyMuse://pair/{}", b64url_encode(v2.to_string().as_bytes()));
        let p3 = parse_pairing_code(&code2).unwrap();
        assert_eq!(p3.role, "muse");
        assert_eq!(p3.token, "tok2");
        assert!(parse_pairing_code("hello").is_err());
        assert!(parse_pairing_code("EasyMuse://pair/!!!").is_err());
        assert!(parse_pairing_code("EasyMuse://pair/aGVsbG8").is_err()); // not JSON
    }

    #[test]
    fn toml_static_ipv4_and_peers() {
        let et = EasyTierCfg { network_name: "n".into(), secret: "x".into(),
                               peers: "tcp://a:11010, udp://b:11010".into(),
                               hostname: "pc".into(), ipv4: "10.126.126.9".into() };
        let t = easytier_toml(&et);
        assert!(t.contains("ipv4 = \"10.126.126.9\""));
        // announced hostname carries the OS suffix for the 设备 page
        assert!(t.contains(&format!("hostname = \"pc [{}]\"", os_label())));
        assert_eq!(t.matches("[[peer]]").count(), 2);
    }

    #[test]
    fn peer_name_os_parse() {
        let mk = |hostname: &str, cost: &str| PeerInfo {
            hostname: hostname.into(), cost: cost.into(), ..Default::default() };
        assert_eq!(peer_name_os(&mk("zb-works [Windows]", "p2p")),
                   ("zb-works".into(), "Windows".into()));
        assert_eq!(peer_name_os(&mk("ZM-SMT [Linux]", "relay(2)")),
                   ("ZM-SMT".into(), "Linux".into()));
        assert_eq!(peer_name_os(&mk("muse-cloud [Muse云端]", "relay(2)")),
                   ("muse-cloud".into(), "Muse云端".into()));
        // untagged peers: infer only where safe
        assert_eq!(peer_name_os(&mk("muse-cloud", "relay(2)")).1, "Muse云端");
        assert_eq!(peer_name_os(&mk("PublicServer_public.easymuse.cn", "p2p")).1,
                   "Linux（公共节点）");
        assert_eq!(peer_name_os(&mk("old-pc", "Local")).1, os_label());
        assert_eq!(peer_name_os(&mk("old-pc", "p2p")),
                   ("old-pc".into(), "未知系统".into()));
        // a bracketed name that is not an OS tag stays untouched
        assert_eq!(peer_name_os(&mk("pc [office]", "p2p")).0, "pc [office]");
    }

    #[test]
    fn dir_rule_covers_subfiles() {
        // file rule = read+write, never exec; exec rule = exec only
        assert!(rule_covers("file", "read") && rule_covers("file", "write"));
        assert!(!rule_covers("file", "exec"));
        assert!(rule_covers("exec", "exec") && !rule_covers("exec", "write"));
        assert!(rule_covers("any", "exec")); // legacy meaning kept
        // remembering a file covers its directory; a directory itself
        let base = std::env::temp_dir().join("easymuse-rule-test");
        let sub = base.join("scripts").join("lib");
        std::fs::create_dir_all(&sub).unwrap();
        let f = sub.join("feeders.js");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(rule_dir_for(&f), sub);
        assert_eq!(rule_dir_for(&base.join("scripts")), base.join("scripts"));
        // old per-file/per-op rules merge into one directory file rule,
        // subsumed rules drop, exec stays separate
        let rules = normalize_rules(vec![
            Rule { prefix: base.join("scripts").to_string_lossy().into(), op: "read".into() },
            Rule { prefix: f.to_string_lossy().into(), op: "write".into() },
            Rule { prefix: sub.join("core.js").to_string_lossy().into(), op: "write".into() },
            Rule { prefix: base.join("scripts").to_string_lossy().into(), op: "exec".into() },
        ]);
        assert_eq!(rules.len(), 2);
        assert!(rules.iter().any(|r| r.op == "file"
            && Path::new(&r.prefix) == canonical(&base.join("scripts"))));
        assert!(rules.iter().any(|r| r.op == "exec"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
