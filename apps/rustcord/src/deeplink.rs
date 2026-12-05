//! App links & browser-to-desktop invite handoff for Discord (Phoenix):
//!
//! 1. **Browser RPC server (`127.0.0.1:6463..=6472`)**: When you open a
//!    `discord.gg/<code>` or `discord.com/invite/<code>` link in your browser,
//!    Discord's web page connects to `ws://127.0.0.1:6463/?v=1&encoding=json`
//!    (or `POST /rpc`) and sends `INVITE_BROWSER` / `DEEP_LINK`. We validate
//!    the `Origin` header strictly against Discord's domains, surface Discord
//!    (Phoenix), and open the invite popup (or jump to the channel).
//! 2. **`discord://` URI scheme & CLI argument handoff**: Launching
//!    `discord-phoenix.exe "discord://-/invite/<code>"` (or `https://discord.gg/...`)
//!    forwards the link to the already-running instance over a dedicated local
//!    pipe/socket without closing it, or opens the invite right after startup
//!    if no instance is running yet.
//! 3. **OS protocol registration**: Registers `HKCU\Software\Classes\discord`
//!    on Windows (and `.desktop` `x-scheme-handler/discord` on Linux) so
//!    `discord://` links open directly in Discord (Phoenix).

use base64::Engine;
use discord::model::Id;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// A parsed Discord app link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepLink {
    /// A server invite (`discord.gg/<code>`, `discord://-/invite/<code>`, etc.).
    Invite { code: String, input: String },
    /// A channel or message link (`discord://-/channels/<guild|@me>/<channel>[/<msg>]`).
    Channel { guild: Option<Id>, channel: Id, message: Option<Id> },
}

/// Extract the first recognizable Discord deep link from command-line arguments.
pub fn extract_from_args() -> Option<(String, DeepLink)> {
    for arg in std::env::args().skip(1) {
        if let Some(link) = parse_url(&arg) {
            return Some((arg, link));
        }
    }
    None
}

/// Parse a `discord://`, `https://discord.gg/...`, or `https://discord.com/...` URL.
pub fn parse_url(raw: &str) -> Option<DeepLink> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    let scheme = parsed.scheme();

    // Collect non-empty path segments (normalizing `discord://invite/<code>` where
    // `invite` is the URL host, and `discord://-/invite/<code>` where `-` is the host).
    let mut segs: Vec<&str> = Vec::new();
    match scheme {
        "discord" => {
            if let Some(host) = parsed.host_str() {
                let h = host.to_ascii_lowercase();
                if matches!(h.as_str(), "invite" | "channels") {
                    segs.push(host);
                } else if !matches!(h.as_str(), "-" | "app" | "discord.com" | "discordapp.com" | "ptb.discord.com" | "canary.discord.com" | "discord.gg") {
                    return None;
                } else if h == "discord.gg" {
                    segs.push("invite");
                }
            }
            if let Some(iter) = parsed.path_segments() {
                segs.extend(iter.filter(|s| !s.is_empty()));
            }
        }
        "https" | "http" => {
            let host = parsed.host_str()?.to_ascii_lowercase();
            let is_gg = host == "discord.gg" || host == "www.discord.gg";
            let is_discord = matches!(
                host.as_str(),
                "discord.com" | "www.discord.com" | "ptb.discord.com" | "canary.discord.com" | "discordapp.com" | "www.discordapp.com"
            );
            if !is_gg && !is_discord {
                return None;
            }
            if is_gg {
                segs.push("invite");
            }
            if let Some(iter) = parsed.path_segments() {
                segs.extend(iter.filter(|s| !s.is_empty()));
            }
        }
        _ => return None,
    }

    // Strip optional leading "-" segment (e.g. `discord://discord.com/-/invite/abc`).
    let mut slice = segs.as_slice();
    if slice.first().copied() == Some("-") {
        slice = &slice[1..];
    }

    match slice {
        [first, code, ..] if first.eq_ignore_ascii_case("invite") => {
            let clean = discord::http::invite_code(code)?;
            Some(DeepLink::Invite { code: clean.clone(), input: format!("https://discord.gg/{clean}") })
        }
        [first, guild_s, channel_s, rest @ ..] if first.eq_ignore_ascii_case("channels") => {
            let guild = if *guild_s == "@me" { None } else { Some(Id(guild_s.parse::<u64>().ok()?)) };
            let channel = Id(channel_s.parse::<u64>().ok()?);
            let message = rest.first().and_then(|m| m.parse::<u64>().ok()).map(Id);
            Some(DeepLink::Channel { guild, channel, message })
        }
        _ => None,
    }
}

// ============================================================================
// Single-instance handoff (CLI / OS protocol handler -> running app)
// ============================================================================

#[cfg(windows)]
const HANDOFF_PIPE: &str = r"\\.\pipe\discord-phoenix-deeplink";

#[cfg(unix)]
fn handoff_socket_path() -> std::path::PathBuf {
    let dir = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .iter()
        .find_map(std::env::var_os)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "/tmp".into());
    dir.join("discord-phoenix-deeplink.sock")
}

/// Forward a deep link URL to an already-running Discord (Phoenix) instance.
/// Returns `true` if the running instance accepted it (so this launch can exit).
pub fn forward_to_running(raw_url: &str) -> bool {
    #[cfg(windows)]
    {
        use std::io::Write;
        // Grant the running instance permission to take foreground focus.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY,
            );
        }
        let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(HANDOFF_PIPE) else {
            return false;
        };
        if writeln!(file, "{raw_url}").is_ok() && file.flush().is_ok() {
            return true;
        }
        false
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        let path = handoff_socket_path();
        let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&path) else {
            return false;
        };
        if writeln!(stream, "{raw_url}").is_ok() && stream.flush().is_ok() {
            return true;
        }
        false
    }
}

/// Listen for deep links forwarded by secondary launches (protocol handler clicks).
pub async fn serve_handoff<F>(on_link: F)
where
    F: Fn(DeepLink) + Send + Sync + Clone + 'static,
{
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let mut server = match ServerOptions::new().first_pipe_instance(true).create(HANDOFF_PIPE) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("deeplink: couldn't create handoff pipe: {e}");
                return;
            }
        };
        log::info!("deeplink: listening for app links on {HANDOFF_PIPE}");
        loop {
            if let Err(e) = server.connect().await {
                log::warn!("deeplink: pipe accept failed: {e}");
            } else {
                let conn = server;
                let on_link = on_link.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(conn);
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.is_ok() {
                        if let Some(link) = parse_url(&line) {
                            log::info!("deeplink: received forwarded link {link:?}");
                            on_link(link);
                        }
                    }
                });
            }
            server = match ServerOptions::new().create(HANDOFF_PIPE) {
                Ok(s) => s,
                Err(e) => {
                    log::warn!("deeplink: couldn't reopen handoff pipe: {e}");
                    return;
                }
            };
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use tokio::net::UnixListener;
        let path = handoff_socket_path();
        if path.exists() && std::os::unix::net::UnixStream::connect(&path).is_err() {
            let _ = std::fs::remove_file(&path);
        }
        let listener = match UnixListener::bind(&path) {
            Ok(l) => l,
            Err(e) => {
                log::warn!("deeplink: couldn't bind {}: {e}", path.display());
                return;
            }
        };
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        log::info!("deeplink: listening for app links on {}", path.display());
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let on_link = on_link.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).await.is_ok() {
                    if let Some(link) = parse_url(&line) {
                        log::info!("deeplink: received forwarded link {link:?}");
                        on_link(link);
                    }
                }
            });
        }
    }
}

// ============================================================================
// Browser Local RPC Server (127.0.0.1:6463..=6472)
// ============================================================================

const MAX_HTTP_HEADER: usize = 16 * 1024;
const MAX_WS_FRAME: usize = 64 * 1024;

/// Strictly allow only official Discord web origins to invoke browser RPC.
fn allowed_origin(origin: &str) -> bool {
    let o = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    matches!(
        o.as_str(),
        "https://discord.com"
            | "https://ptb.discord.com"
            | "https://canary.discord.com"
            | "https://discordapp.com"
            | "https://discord.gg"
    )
}

/// Serve Discord's browser RPC protocol on `127.0.0.1:6463..=6472` so opening
/// a `discord.gg/<code>` or `discord.com/invite/<code>` link in a browser
/// immediately pops up Discord (Phoenix) with the server invite.
pub async fn serve_browser_rpc<F>(on_link: F)
where
    F: Fn(DeepLink) + Send + Sync + Clone + 'static,
{
    let mut bound = None;
    for port in 6463u16..=6472 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            bound = Some((port, listener));
            break;
        }
    }
    let Some((port, listener)) = bound else {
        log::warn!("deeplink: ports 6463-6472 are all in use; browser invite handoff is off");
        return;
    };
    log::info!("deeplink: browser RPC listening on 127.0.0.1:{port}");
    loop {
        let Ok((stream, _)) = listener.accept().await else { continue };
        let on_link = on_link.clone();
        tokio::spawn(async move {
            let _ = handle_rpc_conn(stream, on_link).await;
        });
    }
}

async fn handle_rpc_conn<F>(mut stream: TcpStream, on_link: F) -> std::io::Result<()>
where
    F: Fn(DeepLink) + Send + Sync + 'static,
{
    // Read HTTP request head up to `\r\n\r\n`.
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let head_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            head_end = pos + 4;
            break;
        }
        if buf.len() > MAX_HTTP_HEADER {
            stream.write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n").await?;
            return Ok(());
        }
    }

    let head = String::from_utf8_lossy(&buf[..head_end]);
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let _path = parts.next().unwrap_or("/");

    let mut origin = String::new();
    let mut upgrade = String::new();
    let mut ws_key = String::new();
    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            match k.as_str() {
                "origin" => origin = v.to_string(),
                "upgrade" => upgrade = v.to_ascii_lowercase(),
                "sec-websocket-key" => ws_key = v.to_string(),
                "content-length" => content_length = v.parse().unwrap_or(0),
                _ => {}
            }
        }
    }

    if !allowed_origin(&origin) {
        stream.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n").await?;
        return Ok(());
    }

    // CORS preflight (Chrome Private Network Access included).
    if method == "OPTIONS" {
        let resp = format!(
            "HTTP/1.1 204 No Content\r\n\
             Access-Control-Allow-Origin: {origin}\r\n\
             Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
             Access-Control-Allow-Headers: Content-Type\r\n\
             Access-Control-Allow-Private-Network: true\r\n\
             Content-Length: 0\r\n\
             Connection: close\r\n\r\n"
        );
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    // HTTP POST /rpc fallback.
    if method == "POST" {
        if content_length > MAX_WS_FRAME {
            stream.write_all(b"HTTP/1.1 413 Payload Too Large\r\nConnection: close\r\n\r\n").await?;
            return Ok(());
        }
        let mut body = buf[head_end..].to_vec();
        while body.len() < content_length {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(content_length);
        let reply = match serde_json::from_slice::<Value>(&body) {
            Ok(v) => dispatch_rpc_command(&v, &on_link),
            Err(_) => json!({ "evt": "ERROR", "data": { "code": 4000, "message": "Invalid JSON" } }),
        };
        let payload = reply.to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: application/json\r\n\
             Access-Control-Allow-Origin: {origin}\r\n\
             Access-Control-Allow-Private-Network: true\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    // WebSocket upgrade (`ws://127.0.0.1:6463/?v=1&encoding=json`).
    if method == "GET" && upgrade == "websocket" && !ws_key.is_empty() {
        let accept = ws_accept_key(&ws_key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(resp.as_bytes()).await?;

        // Send Discord's READY dispatch immediately so the browser proceeds to INVITE_BROWSER.
        let ready = json!({
            "cmd": "DISPATCH",
            "data": {
                "v": 1,
                "config": {
                    "cdn_host": "cdn.discordapp.com",
                    "api_endpoint": "//discord.com/api",
                    "environment": "production"
                }
            },
            "evt": "READY",
            "nonce": null
        });
        ws_write_frame(&mut stream, 0x1, ready.to_string().as_bytes()).await?;

        // Any leftover bytes after the HTTP header belong to the first WS frame.
        let mut leftover = buf[head_end..].to_vec();
        while let Some((opcode, payload)) = ws_read_frame(&mut stream, &mut leftover).await? {
            match opcode {
                0x1 => {
                    if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                        let reply = dispatch_rpc_command(&v, &on_link);
                        ws_write_frame(&mut stream, 0x1, reply.to_string().as_bytes()).await?;
                    }
                }
                0x8 => {
                    let _ = ws_write_frame(&mut stream, 0x8, &[]).await;
                    break;
                }
                0x9 => {
                    ws_write_frame(&mut stream, 0xA, &payload).await?;
                }
                _ => {}
            }
        }
        return Ok(());
    }

    stream.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n").await?;
    Ok(())
}

/// Process a browser RPC command (`INVITE_BROWSER` / `DEEP_LINK`).
fn dispatch_rpc_command<F>(msg: &Value, on_link: &F) -> Value
where
    F: Fn(DeepLink),
{
    let cmd = msg["cmd"].as_str().unwrap_or("");
    let nonce = msg["nonce"].clone();
    let args = &msg["args"];
    match cmd {
        "INVITE_BROWSER" => {
            if let Some(code) = args["code"].as_str().and_then(discord::http::invite_code) {
                log::info!("deeplink: browser RPC INVITE_BROWSER code={code}");
                on_link(DeepLink::Invite { code: code.clone(), input: format!("https://discord.gg/{code}") });
                json!({
                    "cmd": "INVITE_BROWSER",
                    "data": { "code": code },
                    "evt": null,
                    "nonce": nonce
                })
            } else {
                json!({
                    "cmd": "INVITE_BROWSER",
                    "data": { "code": 4000, "message": "Invalid invite code" },
                    "evt": "ERROR",
                    "nonce": nonce
                })
            }
        }
        "DEEP_LINK" => {
            let kind = args["type"].as_str().unwrap_or("");
            let params = &args["params"];
            let handled = if kind.eq_ignore_ascii_case("CHANNEL") {
                let guild = params["guildId"].as_str().and_then(|s| if s == "@me" { None } else { s.parse::<u64>().ok().map(Id) });
                let channel = params["channelId"].as_str().and_then(|s| s.parse::<u64>().ok().map(Id));
                let message = params["messageId"].as_str().and_then(|s| s.parse::<u64>().ok().map(Id));
                if let Some(channel) = channel {
                    log::info!("deeplink: browser RPC DEEP_LINK channel={channel}");
                    on_link(DeepLink::Channel { guild, channel, message });
                    true
                } else {
                    false
                }
            } else if let Some(path) = params["path"].as_str() {
                if let Some(link) = parse_url(&format!("discord://-/{}", path.trim_start_matches('/'))) {
                    log::info!("deeplink: browser RPC DEEP_LINK path={path}");
                    on_link(link);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if handled {
                json!({ "cmd": "DEEP_LINK", "data": true, "evt": null, "nonce": nonce })
            } else {
                json!({ "cmd": "DEEP_LINK", "data": { "code": 4000, "message": "Unsupported deep link" }, "evt": "ERROR", "nonce": nonce })
            }
        }
        _ => json!({
            "cmd": cmd,
            "data": { "code": 4000, "message": "Unsupported command" },
            "evt": "ERROR",
            "nonce": nonce
        }),
    }
}

async fn read_exact_buffered(stream: &mut TcpStream, leftover: &mut Vec<u8>, n: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut out = Vec::with_capacity(n);
    if !leftover.is_empty() {
        let take = leftover.len().min(n);
        out.extend_from_slice(&leftover[..take]);
        leftover.drain(..take);
    }
    let mut buf = [0u8; 4096];
    while out.len() < n {
        let want = (n - out.len()).min(buf.len());
        let read = stream.read(&mut buf[..want]).await?;
        if read == 0 {
            return Ok(None);
        }
        out.extend_from_slice(&buf[..read]);
    }
    Ok(Some(out))
}

async fn ws_read_frame(stream: &mut TcpStream, leftover: &mut Vec<u8>) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let Some(hdr) = read_exact_buffered(stream, leftover, 2).await? else { return Ok(None) };
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    let mut len = (hdr[1] & 0x7F) as usize;
    if len == 126 {
        let Some(ext) = read_exact_buffered(stream, leftover, 2).await? else { return Ok(None) };
        len = u16::from_be_bytes([ext[0], ext[1]]) as usize;
    } else if len == 127 {
        let Some(ext) = read_exact_buffered(stream, leftover, 8).await? else { return Ok(None) };
        len = u64::from_be_bytes(ext.try_into().unwrap_or([0; 8])) as usize;
    }
    if len > MAX_WS_FRAME {
        return Ok(None);
    }
    let mask = if masked {
        let Some(m) = read_exact_buffered(stream, leftover, 4).await? else { return Ok(None) };
        Some([m[0], m[1], m[2], m[3]])
    } else {
        None
    };
    let Some(mut payload) = read_exact_buffered(stream, leftover, len).await? else { return Ok(None) };
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i & 3];
        }
    }
    Ok(Some((opcode, payload)))
}

async fn ws_write_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0F));
    if payload.len() < 126 {
        header.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        header.push(126);
        header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    stream.write_all(&header).await?;
    stream.write_all(payload).await?;
    stream.flush().await
}

/// RFC 6455 `Sec-WebSocket-Accept` computation (`base64(SHA-1(key + GUID))`).
fn ws_accept_key(key: &str) -> String {
    const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let mut input = Vec::with_capacity(key.len() + GUID.len());
    input.extend_from_slice(key.trim().as_bytes());
    input.extend_from_slice(GUID.as_bytes());
    let digest = sha1(&input);
    base64::engine::general_purpose::STANDARD.encode(digest)
}

/// Minimal FIPS 180-4 SHA-1 used solely for the RFC 6455 WebSocket handshake.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

// ============================================================================
// OS Protocol Registration (`discord://`)
// ============================================================================

/// Register Discord (Phoenix) as the current user's `discord://` URI handler.
pub fn register_protocol() -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
        let exe = std::env::current_exe().map_err(|e| format!("couldn't locate exe: {e}"))?;
        let exe_s = exe.display().to_string();
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let set_sz = |subkey: &str, name: Option<&str>, val: &str| -> Result<(), String> {
            let sk = wide(subkey);
            let nm = name.map(wide);
            let vl = wide(val);
            let rc = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    sk.as_ptr(),
                    nm.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                    REG_SZ,
                    vl.as_ptr().cast(),
                    (vl.len() * 2) as u32,
                )
            };
            if rc != 0 {
                return Err(format!("registry write failed for {subkey} (error {rc})"));
            }
            Ok(())
        };
        set_sz(r"Software\Classes\discord", None, "URL:Discord Protocol")?;
        set_sz(r"Software\Classes\discord", Some("URL Protocol"), "")?;
        set_sz(r"Software\Classes\discord\DefaultIcon", None, &format!("\"{exe_s}\",0"))?;
        set_sz(r"Software\Classes\discord\shell\open\command", None, &format!("\"{exe_s}\" \"%1\""))?;
        log::info!("deeplink: registered discord:// protocol handler -> {exe_s}");
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let exe = std::env::current_exe().map_err(|e| format!("couldn't locate exe: {e}"))?;
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share")))
            .ok_or_else(|| "couldn't locate ~/.local/share".to_string())?;
        let apps = data_home.join("applications");
        std::fs::create_dir_all(&apps).map_err(|e| e.to_string())?;
        let desktop = apps.join("discord-phoenix.desktop");
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Discord (Phoenix)\nGenericName=Discord Client\nExec=\"{}\" %u\nTerminal=false\nCategories=Network;InstantMessaging;Chat;\nMimeType=x-scheme-handler/discord;\nStartupWMClass=discord-phoenix\n",
            exe.display()
        );
        std::fs::write(&desktop, content).map_err(|e| e.to_string())?;
        let _ = std::process::Command::new("xdg-mime")
            .args(["default", "discord-phoenix.desktop", "x-scheme-handler/discord"])
            .status();
        log::info!("deeplink: registered discord:// protocol handler via {}", desktop.display());
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Ok(())
    }
}

/// Remove our `discord://` URI registration (only if it still points to this app).
pub fn unregister_protocol() {
    #[cfg(windows)]
    {
        if !is_protocol_registered() {
            return;
        }
        use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
        let sk: Vec<u16> = r"Software\Classes\discord".encode_utf16().chain(Some(0)).collect();
        unsafe {
            RegDeleteTreeW(HKEY_CURRENT_USER, sk.as_ptr());
        }
        log::info!("deeplink: unregistered discord:// protocol handler");
    }
    #[cfg(not(windows))]
    {}
}

/// Whether `discord://` is currently registered to Discord (Phoenix).
pub fn is_protocol_registered() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
        let sk: Vec<u16> = r"Software\Classes\discord\shell\open\command".encode_utf16().chain(Some(0)).collect();
        let mut buf = [0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                sk.as_ptr(),
                std::ptr::null(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc != 0 {
            return false;
        }
        let len = (size as usize / 2).saturating_sub(1);
        let cmd = String::from_utf16_lossy(&buf[..len]).to_ascii_lowercase();
        cmd.contains("discord-phoenix")
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_invite_links() {
        for url in [
            "discord://-/invite/hTKzmak",
            "discord://invite/hTKzmak",
            "discord://discord.com/invite/hTKzmak",
            "discord://discord.gg/hTKzmak",
            "https://discord.gg/hTKzmak",
            "https://discord.com/invite/hTKzmak?event=123",
            "https://ptb.discord.com/invite/hTKzmak/",
            "https://canary.discord.com/invite/hTKzmak",
            "https://discordapp.com/invite/hTKzmak",
        ] {
            assert_eq!(
                parse_url(url),
                Some(DeepLink::Invite { code: "hTKzmak".into(), input: "https://discord.gg/hTKzmak".into() }),
                "failed to parse {url}"
            );
        }
    }

    #[test]
    fn parses_channel_links() {
        assert_eq!(
            parse_url("discord://-/channels/111/222/333"),
            Some(DeepLink::Channel { guild: Some(Id(111)), channel: Id(222), message: Some(Id(333)) })
        );
        assert_eq!(
            parse_url("https://discord.com/channels/@me/222"),
            Some(DeepLink::Channel { guild: None, channel: Id(222), message: None })
        );
    }

    #[test]
    fn rejects_invalid_and_non_discord_links() {
        assert_eq!(parse_url("https://example.com/invite/abc"), None);
        assert_eq!(parse_url("discord://-/invite/../../users/@me"), None);
        assert_eq!(parse_url("javascript:alert(1)"), None);
        assert_eq!(parse_url("--demo"), None);
    }

    #[test]
    fn rfc6455_accept_key_matches_spec() {
        assert_eq!(ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn origin_allowlist_blocks_other_sites() {
        assert!(allowed_origin("https://discord.com"));
        assert!(allowed_origin("https://ptb.discord.com/"));
        assert!(allowed_origin("https://canary.discord.com"));
        assert!(!allowed_origin("https://evil.example"));
        assert!(!allowed_origin("https://discord.com.evil.example"));
        assert!(!allowed_origin("http://discord.com"));
        assert!(!allowed_origin(""));
    }

    #[test]
    fn rpc_invite_browser_emits_invite_and_replies() {
        let got = std::sync::Mutex::new(None);
        let msg = json!({ "cmd": "INVITE_BROWSER", "args": { "code": "rust-lang" }, "nonce": "n1" });
        let reply = dispatch_rpc_command(&msg, &|link| *got.lock().unwrap() = Some(link));
        assert_eq!(reply["cmd"], "INVITE_BROWSER");
        assert_eq!(reply["data"]["code"], "rust-lang");
        assert_eq!(reply["nonce"], "n1");
        assert!(reply["evt"].is_null());
        assert_eq!(
            *got.lock().unwrap(),
            Some(DeepLink::Invite { code: "rust-lang".into(), input: "https://discord.gg/rust-lang".into() })
        );
    }
}
