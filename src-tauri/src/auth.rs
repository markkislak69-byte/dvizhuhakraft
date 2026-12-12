//! Discord sign-in through Supabase, entirely in Rust.
//!
//! Flow (PKCE, S256):
//!   1. a random verifier + challenge is made and kept in memory;
//!   2. the system browser opens Supabase's `/auth/v1/authorize?provider=discord`
//!      with `redirect_to = http://127.0.0.1:<port>/auth/callback`;
//!   3. Supabase sends the browser back to that loopback address, where the
//!      small server started by [`open`] catches `?code=` and shows a page that
//!      says the tab can be closed;
//!   4. the code is exchanged here with the verifier, and the session is stored
//!      in the data folder so "remember me" works across launches.
//!
//! The loopback server replaces the old `http://localhost:3000` Site URL, which
//! pointed at nothing and produced "error 3000" in Discord.

use crate::util::{http, read_json, write_json, Res};
use serde_json::{json, Value};
use std::sync::Mutex;

pub const SUPABASE_URL: &str = "https://rqyhpnzmzwbwqosarskl.supabase.co";
const SUPABASE_KEY: &str = "sb_publishable_bXEaQnYmThftpdSbdVs_MA_m7mNPh_u";
/// Fixed local port: it is what Supabase's Redirect URLs must allow.
pub const PORT: u16 = 53682;
const TIMEOUT_MIN: u64 = 10;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Default)]
pub struct Session {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix seconds.
    pub expires_at: i64,
    pub user: Value,
}

static PKCE: Mutex<Option<(String, String)>> = Mutex::new(None);

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn session_path() -> Option<std::path::PathBuf> {
    crate::paths::root().ok().map(|r| r.join("session.json"))
}

pub fn remember() -> bool {
    crate::paths::root()
        .ok()
        .and_then(|r| read_json(&r.join("auth.json")))
        .and_then(|v| v.get("remember").and_then(Value::as_bool))
        .unwrap_or(true)
}

pub fn set_remember(on: bool) {
    if let Ok(root) = crate::paths::root() {
        let _ = write_json(&root.join("auth.json"), &json!({ "remember": on }));
    }
}

pub fn load() -> Option<Session> {
    if !remember() {
        return None;
    }
    let s: Session = read_json(&session_path()?).and_then(|v| serde_json::from_value(v).ok())?;
    if s.access_token.is_empty() {
        return None;
    }
    Some(s)
}

pub fn save(s: &Session) {
    if let Some(p) = session_path() {
        if let Ok(v) = serde_json::to_value(s) {
            let _ = write_json(&p, &v);
        }
    }
}

pub fn clear() {
    if let Some(p) = session_path() {
        let _ = std::fs::remove_file(p);
    }
}

fn random_hex(n: usize) -> String {
    use sha1::{Digest, Sha1};
    let mut seed = Vec::with_capacity(96);
    for _ in 0..2 {
        seed.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    seed.extend_from_slice(&(now() as u128).to_le_bytes());
    seed.extend_from_slice(&(std::process::id() as u128).to_le_bytes());
    let mut out = String::new();
    let mut counter = 0u8;
    while out.len() < n * 2 {
        let mut h = Sha1::new();
        h.update(&seed);
        h.update([counter]);
        out.extend(h.finalize().iter().map(|b| format!("{b:02x}")));
        counter = counter.wrapping_add(1);
    }
    out.truncate(n * 2);
    out
}

fn b64url(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | (*chunk.get(2).unwrap_or(&0) as u32);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(T[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(T[n as usize & 63] as char);
        }
    }
    out
}

fn verifier() -> String {
    random_hex(32)[..43].to_string()
}

/// SHA-256 (FIPS 180-4), implemented here so the crate needs no extra dependency.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

fn challenge(v: &str) -> String {
    b64url(&sha256(v.as_bytes()))
}

/// Percent-encode everything outside the unreserved set (RFC 3986).
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn redirect() -> String {
    format!("http://127.0.0.1:{PORT}/auth/callback")
}

pub fn authorize_url() -> String {
    let v = verifier();
    let c = challenge(&v);
    *PKCE.lock().unwrap() = Some((v, c.clone()));
    format!(
        "{SUPABASE_URL}/auth/v1/authorize?provider=discord&redirect_to={}&code_challenge={}&code_challenge_method=s256&scopes=identify+email&skip_http_redirect=true",
        enc(&redirect()),
        c
    )
}

fn header(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    req.header("apikey", SUPABASE_KEY)
        .header("Authorization", format!("Bearer {SUPABASE_KEY}"))
        .header("X-Supabase-Api-Version", "2024-01-01")
}

async fn read_error(r: reqwest::Response) -> String {
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    let msg = serde_json::from_str::<Value>(&body)
        .ok()
        .map(|v| {
            v.get("msg")
                .or(v.get("error_description"))
                .or(v.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("HTTP {status}"));
    format!("{msg} ({status})")
}

fn session_from(v: &Value) -> Res<Session> {
    let access = v.get("access_token").and_then(Value::as_str).unwrap_or("");
    if access.is_empty() {
        return Err(format!("Supabase не вернул сессию: {v}"));
    }
    let expires_in = v.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
    Ok(Session {
        access_token: access.to_string(),
        refresh_token: v.get("refresh_token").and_then(Value::as_str).unwrap_or("").to_string(),
        expires_at: now() + expires_in,
        user: v.get("user").cloned().unwrap_or(Value::Null),
    })
}

/// Exchange the OAuth code (or a pasted callback URL / bare code) for a session.
pub async fn exchange(code: &str) -> Res<Session> {
    let code = code.trim();
    let code = code
        .split_once("code=")
        .map(|(_, rest)| rest.split('&').next().unwrap_or(""))
        .unwrap_or(code);
    if code.is_empty() {
        return Err("В ссылке нет кода входа (?code=...)".into());
    }
    let Some((v, _)) = PKCE.lock().unwrap().take() else {
        return Err("Вход устарел — нажми кнопку Discord ещё раз".into());
    };
    let r = header(http().post(format!("{SUPABASE_URL}/auth/v1/token?grant_type=pkce")))
        .json(&json!({ "auth_code": code, "code_verifier": v }))
        .send()
        .await
        .map_err(|e| format!("Нет связи с сервером: {e}"))?;
    if !r.status().is_success() {
        return Err(read_error(r).await);
    }
    let v: Value = r.json().await.map_err(|e| e.to_string())?;
    let s = session_from(&v)?;
    save(&s);
    Ok(s)
}

pub async fn refresh(s: &Session) -> Res<Session> {
    if s.refresh_token.is_empty() {
        return Err("Сессия истекла — войди снова".into());
    }
    let r = header(http().post(format!("{SUPABASE_URL}/auth/v1/token?grant_type=refresh_token")))
        .json(&json!({ "refresh_token": s.refresh_token }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(read_error(r).await);
    }
    let v: Value = r.json().await.map_err(|e| e.to_string())?;
    let mut next = session_from(&v)?;
    if next.refresh_token.is_empty() {
        next.refresh_token = s.refresh_token.clone();
    }
    save(&next);
    Ok(next)
}

/// A valid session, refreshing the token when it is close to expiring.
pub async fn valid(s: Session) -> Res<Session> {
    if s.expires_at > now() + 60 {
        return Ok(s);
    }
    refresh(&s).await
}

pub async fn logout(s: Option<&Session>) {
    if let Some(s) = s {
        let r = header(http().post(format!("{SUPABASE_URL}/auth/v1/logout")))
            .header("Authorization", format!("Bearer {}", s.access_token))
            .send();
        let _ = r.await;
    }
    clear();
}

pub fn profile(user: &Value) -> Value {
    let meta = user.get("user_metadata").cloned().unwrap_or(Value::Null);
    let name = ["username", "full_name", "name", "preferred_username", "user_name"]
        .iter()
        .find_map(|k| meta.get(*k).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or("Игрок")
        .to_string();
    let avatar = meta
        .get("avatar_url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let id = meta
                .get("provider_id")
                .or_else(|| meta.get("sub"))
                .and_then(Value::as_str)?;
            let av = meta.get("avatar").and_then(Value::as_str)?;
            let ext = if av.starts_with("a_") { "gif" } else { "png" };
            Some(format!("https://cdn.discordapp.com/avatars/{id}/{av}.{ext}?size=128"))
        })
        .unwrap_or_default();
    json!({ "name": name, "avatar": avatar })
}

// ---- Browser login ---------------------------------------------------------

const DONE_PAGE: &str = r#"<!doctype html><html lang="ru"><head><meta charset="utf-8"><title>Движуха Kraft</title>
<style>body{margin:0;height:100vh;display:flex;align-items:center;justify-content:center;background:#111720;color:#e9eef5;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}
.card{text-align:center;max-width:420px;padding:32px}.mark{width:64px;height:64px;line-height:64px;border-radius:50%;margin:0 auto 18px;font-size:32px}
.ok{background:#2f8f5b}.bad{background:#a63e3e}h1{font-size:22px;margin:0 0 10px}p{opacity:.75;line-height:1.5}</style></head>
<body><div class="card"><div class="mark __CLS__">__ICON__</div><h1>__TITLE__</h1><p>__TEXT__</p></div></body></html>"#;

fn done_page(ok: bool, title: &str, text: &str) -> String {
    DONE_PAGE
        .replace("__CLS__", if ok { "ok" } else { "bad" })
        .replace("__ICON__", if ok { "✓" } else { "!" })
        .replace("__TITLE__", title)
        .replace("__TEXT__", text)
}

fn query(url: &str, key: &str) -> Option<String> {
    let q = url.split_once('?')?.1.split('#').next()?;
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(dec(v));
        }
    }
    None
}

fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn respond(stream: &mut std::net::TcpStream, status: &str, body: &str) {
    use std::io::Write;
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

/// Start the loopback server for one login attempt. Returns the code once the
/// browser arrives at `/auth/callback?code=…` (or after [`TIMEOUT_MIN`] minutes).
pub async fn open(app: tauri::AppHandle) -> Res<()> {
    if !crate::ui_logic::ui_alive(&app) {
        return Err("Окно лаунчера закрыто".into());
    }
    // A fresh listener each time: if a previous attempt still holds the port,
    // retry briefly while that attempt times out instead of failing at once.
    let mut listener = None;
    for _ in 0..40 {
        match std::net::TcpListener::bind(("127.0.0.1", PORT)) {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            Err(e) => return Err(format!("Порт {PORT} занят: {e}")),
        }
    }
    let listener = listener.ok_or_else(|| format!("Порт {PORT} занят другим приложением"))?;
    listener.set_nonblocking(true).ok();
    let url = authorize_url();
    crate::oauth::open_in_browser(&url).map_err(|e| format!("Не удалось открыть браузер: {e}"))?;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(TIMEOUT_MIN * 60);
    loop {
        if std::time::Instant::now() > deadline {
            return Err("Время входа истекло. Попробуй снова.".into());
        }
        if !crate::ui_logic::ui_alive(&app) {
            return Err("Окно лаунчера закрыто".into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                use std::io::{Read, Write};
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let target = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                if !target.starts_with("/auth/callback") && target != "/favicon.ico" {
                        if target.starts_with("/auth/login") {
                        // Supabase's default Site URL is this server: start a fresh attempt.
                        let fresh = authorize_url();
                        crate::oauth::open_in_browser(&fresh).ok();
                        respond(&mut stream, "200 OK", &done_page(true, "Движуха Kraft", "Открываю Discord — войди и вернись сюда."));
                        continue;
                    }
                    if target.starts_with("/auth/silent") || target.starts_with("/auth/welcome") {
                        respond(&mut stream, "200 OK", &done_page(true, "Движуха Kraft", &format!("Адрес входа работает. Вернись в лаунчер и нажми «Войти через Discord».")));
                        continue;
                    }
                    respond(&mut stream, "200 OK", &done_page(true, "Движуха Kraft", "Открой лаунчер и нажми «Войти через Discord»."));
                    continue;
                }
                if target.starts_with("/favicon.ico") {
                    respond(&mut stream, "204 No Content", "");
                    continue;
                }
                let err = query(&target, "error_description")
                    .or_else(|| query(&target, "error"))
                    .map(|e| e.replace('+', " "));
                if let Some(e) = err {
                    respond(&mut stream, "200 OK", &done_page(false, "Вход не завершился", &e));
                    return Err(e);
                }
                let Some(code) = query(&target, "code") else {
                    respond(&mut stream, "200 OK", &done_page(false, "Вход не завершился", "Нет кода входа в адресе."));
                    continue;
                };
                match exchange(&code).await {
                    Ok(s) => {
                        respond(&mut stream, "200 OK", &done_page(true, "Ты вошёл!", "Можно закрыть эту вкладку и вернуться в лаунчер."));
                        let _ = stream.flush();
                        drop(stream);
                        crate::ui_logic::signed_in(&app, s).await;
                        return Ok(());
                    }
                    Err(e) => {
                        respond(&mut stream, "200 OK", &done_page(false, "Вход не завершился", &e));
                        return Err(e);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}
