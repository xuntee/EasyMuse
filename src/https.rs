// Built-in HTTPS GET client (v0.5.10).
//
// Why not system curl.exe: 360 安全卫士 flags "程序正在使用系统自带
// curl 下载文件" and blocks the auto-update download (user screenshot,
// 2027-01-01). Downloading inside the process with rustls removes the
// suspicious child process entirely; no external program is spawned.
//
// Scope is deliberately tiny: GET only, https only, redirects,
// chunked / content-length / close-delimited bodies, webpki root
// verification, optional HTTP proxy via https_proxy env (CONNECT).
// No gzip: we ask for identity encoding, the update file is already
// compressed (embedded xz assets) so nothing is lost.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Url {
    tls: bool,
    host: String,
    port: u16,
    path: String, // path + optional ?query, always starts with /
}

fn parse_url(url: &str) -> Result<Url, String> {
    // https everywhere, except Microsoft's delivery CDN which signs
    // plain-http URLs (Muse package download, v0.6.2).
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("only http(s):// urls supported: {url}"));
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return Err("urls with userinfo not supported".into());
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // [ipv6]:port
        let end = stripped.find(']').ok_or("bad ipv6 host")?;
        let host = &stripped[..end];
        let port = match stripped[end + 1..].strip_prefix(':') {
            Some(p) => p.parse().map_err(|_| "bad port")?,
            None => 443,
        };
        (host.to_string(), port)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().map_err(|_| "bad port")?),
            None => (authority.to_string(), 443),
        }
    };
    if host.is_empty() { return Err("empty host".into()); }
    let port = if authority.rsplit_once(':').map(|(_, p)| p.parse::<u16>().is_ok()).unwrap_or(false)
        || authority.starts_with('[') && authority.contains("]:") {
        port
    } else if tls { 443 } else { 80 };
    Ok(Url { tls, host, port, path: path.to_string() })
}

/// Resolve a possibly-relative redirect Location against the current URL.
fn resolve_redirect(cur: &Url, loc: &str) -> Result<String, String> {
    if loc.starts_with("https://") || loc.starts_with("http://") {
        return Ok(loc.to_string());
    }
    let scheme = if cur.tls { "https" } else { "http" };
    if let Some(rest) = loc.strip_prefix("//") {
        return Ok(format!("{scheme}://{rest}"));
    }
    let authority = if cur.host.contains(':') {
        format!("[{}]:{}", cur.host, cur.port)
    } else if cur.port == if cur.tls { 443 } else { 80 } {
        cur.host.clone()
    } else {
        format!("{}:{}", cur.host, cur.port)
    };
    if loc.starts_with('/') {
        return Ok(format!("{scheme}://{authority}{loc}"));
    }
    // Relative to the current path's directory.
    let dir = cur.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    Ok(format!("{scheme}://{authority}{dir}/{loc}"))
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    use std::sync::OnceLock;
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(
            rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }).clone()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Proxy from https_proxy/HTTPS_PROXY env (http://[user:pass@]host:port),
/// skipped for hosts listed in no_proxy/NO_PROXY. Returns
/// (proxy_host, proxy_port, Option<basic-auth-base64>).
fn env_proxy(host: &str) -> Option<(String, u16, Option<String>)> {
    for key in ["no_proxy", "NO_PROXY"] {
        if let Ok(list) = std::env::var(key) {
            for pat in list.split(',') {
                let pat = pat.trim().trim_start_matches('.');
                if pat == "*" || host == pat
                    || host.ends_with(&format!(".{pat}")) {
                    return None;
                }
            }
        }
    }
    let raw = std::env::var("https_proxy")
        .or_else(|_| std::env::var("HTTPS_PROXY")).ok()?;
    let rest = raw.trim().strip_prefix("http://")?;
    let authority = rest.split('/').next()?;
    let (auth, hostport) = match authority.rsplit_once('@') {
        Some((a, hp)) => (Some(base64(a.as_bytes())), hp),
        None => (None, authority),
    };
    let (h, p) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().ok()?),
        None => (hostport.to_string(), 8080),
    };
    if h.is_empty() { return None; }
    Some((h, p, auth))
}

fn connect_tcp(host: &str, port: u16, deadline: Instant) -> Result<TcpStream, String> {
    let addrs: Vec<_> = (host, port).to_socket_addrs()
        .map_err(|e| format!("dns {host}: {e}"))?.collect();
    if addrs.is_empty() { return Err(format!("dns {host}: no addresses")); }
    let mut last_err = String::new();
    for addr in addrs {
        let remain = deadline.saturating_duration_since(Instant::now());
        if remain.is_zero() { return Err("connect timeout".into()); }
        let timeout = remain.min(Duration::from_secs(15));
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => last_err = format!("connect {addr}: {e}"),
        }
    }
    Err(last_err)
}

/// Open a TLS stream to url.host, tunnelling through the env proxy
/// when one is configured.
trait ReadWrite: Read + Write {}
impl ReadWrite for TcpStream {}
impl ReadWrite for rustls::StreamOwned<rustls::ClientConnection, TcpStream> {}

fn connect_tls(url: &Url, deadline: Instant)
    -> Result<Box<dyn ReadWrite>, String>
{
    let sock = match env_proxy(&url.host) {
        Some((ph, pp, auth)) => {
            let mut s = connect_tcp(&ph, pp, deadline)?;
            s.set_read_timeout(Some(Duration::from_secs(30))).ok();
            s.set_write_timeout(Some(Duration::from_secs(30))).ok();
            let mut req = format!(
                "CONNECT {h}:{p} HTTP/1.1\r\nHost: {h}:{p}\r\n",
                h = url.host, p = url.port);
            if let Some(a) = auth {
                req.push_str(&format!("Proxy-Authorization: Basic {a}\r\n"));
            }
            req.push_str("\r\n");
            s.write_all(req.as_bytes()).map_err(|e| format!("proxy connect: {e}"))?;
            // Read the proxy response head byte-wise so no TLS bytes
            // are swallowed by a buffered reader.
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                let n = s.read(&mut byte).map_err(|e| format!("proxy connect: {e}"))?;
                if n == 0 { return Err("proxy closed during CONNECT".into()); }
                head.push(byte[0]);
                if head.ends_with(b"\r\n\r\n") { break; }
                if head.len() > 16384 { return Err("proxy response too large".into()); }
            }
            let head = String::from_utf8_lossy(&head);
            let status = head.lines().next().unwrap_or("");
            if !status.contains(" 200") {
                return Err(format!("proxy CONNECT failed: {status}"));
            }
            s
        }
        None => connect_tcp(&url.host, url.port, deadline)?,
    };
    sock.set_read_timeout(Some(Duration::from_secs(30))).ok();
    sock.set_write_timeout(Some(Duration::from_secs(30))).ok();
    if !url.tls {
        return Ok(Box::new(sock));
    }
    let server_name = rustls::pki_types::ServerName::try_from(url.host.clone())
        .map_err(|_| format!("bad server name {}", url.host))?;
    let conn = rustls::ClientConnection::new(tls_config(), server_name)
        .map_err(|e| format!("tls: {e}"))?;
    Ok(Box::new(rustls::StreamOwned::new(conn, sock)))
}

enum BodyKind { Chunked, Length(u64), UntilClose }

/// One GET (no redirect following). On 3xx returns the Location.
/// Body bytes go to `sink`; returns total body bytes written.
fn get_once(url: &Url, deadline: Instant,
            sink: &mut dyn FnMut(&[u8]) -> Result<(), String>)
    -> Result<Result<u64, String>, String>
{
    let stream = connect_tls(url, deadline)?;
    let mut reader = BufReader::with_capacity(64 * 1024, stream);
    let host_hdr = if url.host.contains(':') {
        format!("[{}]:{}", url.host, url.port)
    } else if url.port == 443 {
        url.host.clone()
    } else {
        format!("{}:{}", url.host, url.port)
    };
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: EasyMuse/{}\r\n\
         Accept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        url.path, host_hdr, env!("CARGO_PKG_VERSION"));
    reader.get_mut().write_all(req.as_bytes())
        .map_err(|e| format!("send request: {e}"))?;
    reader.get_mut().flush().ok();

    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| format!("read status: {e}"))?;
    let status: u16 = line.split_whitespace().nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("bad http status line: {}", line.trim()))?;
    let mut location = None;
    let mut kind = BodyKind::UntilClose;
    loop {
        line.clear();
        let n = reader.read_line(&mut line)
            .map_err(|e| format!("read headers: {e}"))?;
        if n == 0 || line == "\r\n" || line == "\n" { break; }
        if let Some((k, v)) = line.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "location" => location = Some(v.to_string()),
                "content-length" => {
                    if let Ok(len) = v.parse::<u64>() { kind = BodyKind::Length(len); }
                }
                "transfer-encoding" if v.to_ascii_lowercase().contains("chunked") => {
                    kind = BodyKind::Chunked;
                }
                _ => {}
            }
        }
    }
    if (300..400).contains(&status) {
        return match location {
            Some(loc) => Ok(Err(loc)),
            None => Err(format!("http {status} without location")),
        };
    }
    if status != 200 {
        return Err(format!("http {status} from {}", url.host));
    }

    let mut total: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    let mut emit = |data: &[u8], total: &mut u64| -> Result<(), String> {
        if Instant::now() > deadline { return Err("download timeout".into()); }
        sink(data)?;
        *total += data.len() as u64;
        Ok(())
    };
    match kind {
        BodyKind::Length(mut remain) => {
            while remain > 0 {
                let want = remain.min(buf.len() as u64) as usize;
                let n = reader.read(&mut buf[..want])
                    .map_err(|e| format!("read body: {e}"))?;
                if n == 0 { return Err("connection closed early".into()); }
                emit(&buf[..n], &mut total)?;
                remain -= n as u64;
            }
        }
        BodyKind::Chunked => loop {
            line.clear();
            let n = reader.read_line(&mut line)
                .map_err(|e| format!("read chunk size: {e}"))?;
            if n == 0 { return Err("connection closed in chunked body".into()); }
            let size_str = line.trim().split(';').next().unwrap_or("");
            let mut remain = u64::from_str_radix(size_str, 16)
                .map_err(|_| format!("bad chunk size: {}", line.trim()))?;
            if remain == 0 {
                // Trailer headers until blank line (best effort).
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) if line == "\r\n" || line == "\n" => break,
                        Ok(_) => continue,
                        Err(_) => break,
                    }
                }
                break;
            }
            while remain > 0 {
                let want = remain.min(buf.len() as u64) as usize;
                let n = reader.read(&mut buf[..want])
                    .map_err(|e| format!("read chunk: {e}"))?;
                if n == 0 { return Err("connection closed in chunk".into()); }
                emit(&buf[..n], &mut total)?;
                remain -= n as u64;
            }
            // Chunk-terminating CRLF.
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf)
                .map_err(|e| format!("read chunk terminator: {e}"))?;
        },
        BodyKind::UntilClose => loop {
            let n = reader.read(&mut buf)
                .map_err(|e| format!("read body: {e}"))?;
            if n == 0 { break; }
            emit(&buf[..n], &mut total)?;
        },
    }
    Ok(Ok(total))
}

/// GET with redirect following; body streamed to `sink`.
pub fn get_stream(url: &str, timeout: Duration,
                  sink: &mut dyn FnMut(&[u8]) -> Result<(), String>)
    -> Result<u64, String>
{
    let deadline = Instant::now() + timeout;
    let mut current = url.to_string();
    for _ in 0..6 {
        let parsed = parse_url(&current)?;
        match get_once(&parsed, deadline, sink)? {
            Ok(total) => return Ok(total),
            Err(loc) => current = resolve_redirect(&parsed, &loc)?,
        }
    }
    Err("too many redirects".into())
}

pub fn get_text(url: &str, timeout: Duration) -> Result<String, String> {
    let mut data = Vec::new();
    get_stream(url, timeout, &mut |chunk| {
        data.extend_from_slice(chunk);
        if data.len() > 4 * 1024 * 1024 { return Err("response too large".into()); }
        Ok(())
    })?;
    Ok(String::from_utf8_lossy(&data).to_string())
}

/// Download to `dest` (written as-is; caller uses a .part path and
/// renames after verification), reporting cumulative bytes.
pub fn download(url: &str, dest: &std::path::Path, timeout: Duration,
                progress: &mut dyn FnMut(u64)) -> Result<u64, String> {
    use std::io::BufWriter;
    let file = std::fs::File::create(dest)
        .map_err(|e| format!("create {}: {e}", dest.display()))?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let mut got: u64 = 0;
    let total = get_stream(url, timeout, &mut |chunk| {
        writer.write_all(chunk).map_err(|e| format!("write download: {e}"))?;
        got += chunk.len() as u64;
        progress(got);
        Ok(())
    })?;
    writer.flush().map_err(|e| format!("write download: {e}"))?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_redirect() {
        let u = parse_url("https://easymuse.cn/version.json").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.path.as_str()),
                   ("easymuse.cn", 443, "/version.json"));
        let u = parse_url("https://example.com:8443/a/b?x=1").unwrap();
        assert_eq!((u.port, u.path.as_str()), (8443, "/a/b?x=1"));
        assert_eq!(parse_url("http://example.com/").unwrap().port, 80);
        assert!(parse_url("ftp://example.com/").is_err());
        let cur = parse_url("https://easymuse.cn/downloads/a.exe").unwrap();
        assert_eq!(resolve_redirect(&cur, "/downloads/b.exe").unwrap(),
                   "https://easymuse.cn/downloads/b.exe");
        assert_eq!(resolve_redirect(&cur, "b.exe").unwrap(),
                   "https://easymuse.cn/downloads/b.exe");
        assert_eq!(resolve_redirect(&cur, "https://cdn.example.com/b").unwrap(),
                   "https://cdn.example.com/b");
    }

    #[test]
    fn base64_basic() {
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
    }
}
