//! Bridge from Rust to the page.
//!
//! The launcher has no JavaScript application code: the webview loads the
//! static `index.html` / `style.css` from `src-tauri/assets`, and every screen
//! switch, click handler and DOM update is issued from Rust through the
//! webview's own `eval`. This module provides the plumbing (a small helper shim
//! and the click/input bindings); the UI behaviour itself lives in `ui_logic`.
//!
//! Everything is best-effort: if a window vanished mid-call the UI simply stops
//! updating instead of bringing the launcher down.

use tauri::{AppHandle, Manager};

/// Append a line to `debug.log` in the data folder. Only errors and page
/// exceptions are recorded (no click/boot noise) so a release build still
/// leaves a trace of a broken screen without growing the file on every click.
pub fn debug_log(app: &AppHandle, msg: &str) {
    let line = msg.chars().take(600).collect::<String>().replace('\n', " ");
    let quiet = ["CLICK ", "boot", "== boot =="];
    if quiet.iter().any(|q| line.trim_start().starts_with(q)) {
        return;
    }
    let Ok(path) = crate::paths::root().map(|r| r.join("debug.log")) else { return };
    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| {
        use std::io::Write;
        writeln!(f, "{line}")
    });
    let _ = app;
}

pub fn js_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// Run JavaScript in every open window (there is only the launcher window)
/// without waiting for a result; all windows host the same page.
pub fn run(app: &AppHandle, js: &str) {
    for w in app.webview_windows().values() {
        let _ = w.eval(js);
    }
}

/// Run JavaScript in the page and wait for the expression's value as JSON.
pub async fn eval(app: &AppHandle, expr: &str) -> Result<serde_json::Value, String> {
    let w = app
        .get_webview_window("main")
        .ok_or_else(|| "Окно лаунчера закрыто".to_string())?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = std::sync::Mutex::new(Some(tx));
    // `eval_with_callback` only reports the value of the evaluated script when
    // its result is a string, so the expression is wrapped in JSON.stringify and
    // unwrapped here.
    w.eval_with_callback(format!("JSON.stringify(({expr}))"), move |r| {
        let raw = serde_json::from_str::<serde_json::Value>(&r)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let v = serde_json::from_str::<serde_json::Value>(&raw).unwrap_or(serde_json::Value::Null);
        if let Some(tx) = tx.lock().unwrap().take() {
            let _ = tx.send(v);
        }
    })
    .map_err(|e| e.to_string())?;
    match tokio::time::timeout(std::time::Duration::from_secs(5), rx).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(_)) => Err("Страница не ответила".into()),
        Err(_) => Err("Время ответа страницы истекло".into()),
    }
}

/// The helper shim: DOM helpers, the Rust bridge, the console / progress
/// painters, the `bind` and `dump` helpers used by `ui_logic`.
pub const BOOTSTRAP: &str = r#"
(function () {
  if (window.__dvReady) return;
  window.__dvReady = true;
  const byId = (id) => document.getElementById(id);
  window.__$ = byId;
  window.__dvText = (id, v) => { const el = byId(id); if (el) el.textContent = v == null ? '' : String(v); };
  window.__dvShow = (id, on) => { const el = byId(id); if (!el) return; el.hidden = !on; if (on) el.style.display = ''; else el.style.display = 'none'; };
  window.__dvAdd = (id, c) => { const el = byId(id); if (el) el.classList.add(c); };
  window.__dvRemove = (id, c) => { const el = byId(id); if (el) el.classList.remove(c); };
  window.__dvToggle = (id, c, on) => { const el = byId(id); if (el) el.classList.toggle(c, !!on); };
  window.__dvStyle = (id, prop, val) => { const el = byId(id); if (el) el.style.setProperty(prop, val); };
  window.__dvChecked = (id, on) => { const el = byId(id); if (el) el.checked = !!on; };
  window.__dvCall = (name, args) => {
    if (!window.__TAURI__ || !window.__TAURI__.core) { console.error('ui_event: Tauri bridge missing'); return null; }
    // Tauri 2 reserves the argument name `event` for commands, so the payload
    // travels as `{ event: { name, args } }`.
    return window.__TAURI__.core.invoke('ui_event', { event: { name, args: args || {} } }).catch((e) => { console.error('ui_event', name, e); return null; });
  };
  window.__dvCallWin = (action) => {
    return window.__TAURI__.core.invoke('win_action', { action }).catch((e) => { console.error('win_action', action, e); return null; });
  };
  window.__dvLogToRust = (m) => { try { window.__TAURI__.core.invoke('dv_debug', { msg: String(m) }); } catch (e) {} };
  window.__dvListen = (event, fn) => {
    try { return window.__TAURI__.event.listen(event, (e) => fn(e.payload)); }
    catch (e) { return null; }
  };
  window.__dvLogCount = 0;
  window.__dvLog = (line, kind) => {
    const box = byId('progressLog');
    if (!box) return;
    const row = document.createElement('div');
    row.className = 'console-line ' + (kind || 'info');
    row.textContent = line;
    box.appendChild(row);
    box.scrollTop = box.scrollHeight;
    if (++window.__dvLogCount > 400) { box.firstChild && box.removeChild(box.firstChild); window.__dvLogCount--; }
  };
  window.__dvProgress = (stage, pct, k) => {
    window.__dvText('progressStage', stage);
    window.__dvText('progressPercent', Math.round(pct) + '%');
    const fill = byId('progressFill');
    if (fill) fill.style.width = k == null ? Math.round(pct) + '%' : Math.round(Math.min(1, Math.max(0, k)) * 100) + '%';
  };
  window.__dvKey = null;
  window.__dvEscape = null;
  document.addEventListener('keydown', (e) => {
    // Only a plain key in the launcher's page: while Minecraft is in front the
    // launcher must not consume Escape (or type into a focused field).
    if (!document.hasFocus()) return;
    const t = e.target;
    if (t && /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName)) return;
    if (t === document.body && window.__dvKey && e.key === window.__dvKey) {
      const fn = window.__dvEscape;
      window.__dvKey = null;
      window.__dvEscape = null;
      if (fn) fn();
    }
  });
})();
"#;

/// Bindings, run after every paint of the page (elements injected later get
/// their handlers too; an element is bound only once).
///
/// * `[data-act]` — click; sends `{id, act, ...data-*}`.
/// * ids in `bind` — input fields; sends `{id, value}`.
/// * `[data-mode]` cards, `[data-tab]`, `[data-lang]` — click; sends the value
///   plus `{id}`.
pub fn bind_js(bind: &[&str]) -> String {
    let ids = serde_json::to_string(bind).unwrap_or_else(|_| "[]".into());
    format!(
        r#"(function () {{
  const flag = 'data-dv-bound';
  const extra = (el) => {{
    const out = {{}};
    for (const a of el.attributes) {{
      if (!a.name.startsWith('data-') || a.name === flag) continue;
      const key = a.name.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
      out[key] = a.value;
    }}
    return out;
  }};
  const stop = (e) => e.target && e.target.closest && e.target.closest('[data-dv-stop]');
  // Native window controls get their own command; everything else goes to ui_event.
  const winAction = (name) => ({{
    minimize: 'minimize', win_min: 'minimize', winMin: 'minimize',
    maximize: 'maximize', win_max: 'maximize', winMax: 'maximize',
    close: 'close', win_close: 'close', winClose: 'close',
  }})[name] || null;
  const click = (el, name, argsOf) => {{
    el.setAttribute(flag, 'click');
    el.addEventListener('click', (e) => {{
      e.preventDefault();
      e.stopPropagation();
      if (stop(e)) return;
      const win = winAction(name);
      if (win) {{ window.__dvCallWin(win); return; }}
      const args = Object.assign({{ id: el.id || null }}, extra(el), argsOf ? argsOf(el) : {{}});
      window.__dvCall(name, args);
    }});
  }};
  // Clicks are bound to the document in the capture phase, so they fire even
  // when another element (an overlay, an animated hero, a label over a button)
  // sits on top of the control the user aimed at.
  if (!window.__dvDocClick) {{
    window.__dvDocClick = true;
    document.addEventListener('click', (e) => {{
      const t = e.target;
      const sel = '[data-act],.mode-card[data-mode],[data-tab],[data-lang]' + {ids}.map((i) => ',#' + i).join('');
      const el = t && t.closest ? t.closest(sel) : null;
      if (!el) return;
      e.preventDefault();
      e.stopPropagation();
      if (el.closest('[data-dv-stop]')) return;
      if (el.hasAttribute('data-act')) {{
        const name = el.getAttribute('data-act');
        const win = winAction(name);
        if (win) {{ window.__dvCallWin(win); return; }}
        window.__dvCall(name, Object.assign({{ id: el.id || null }}, extra(el)));
        return;
      }}
      if (el.hasAttribute('data-mode')) return window.__dvCall('mode', {{ id: el.id || null, mode: el.getAttribute('data-mode') }});
      if (el.hasAttribute('data-tab')) return window.__dvCall('tab', {{ id: el.id || null, tab: el.getAttribute('data-tab') }});
      if (el.hasAttribute('data-lang')) return window.__dvCall('lang', {{ id: el.id || null, lang: el.getAttribute('data-lang') }});
    }}, true);
  }}
  for (const id of {ids}) {{
    const el = document.getElementById(id);
    if (!el || el.getAttribute(flag)) continue;
    el.setAttribute(flag, 'input');
    el.addEventListener('input', () => {{
      const value = el.type === 'range' ? Number(el.value) : el.type === 'checkbox' ? el.checked : el.value;
      window.__dvCall(id, {{ id, value }});
    }});
  }}
}})()"#
    )
}

/// Escape closes the open modal.
pub fn escape_to(name: &str) -> String {
    format!(
        "window.__dvKey = 'Escape'; window.__dvEscape = () => window.__dvCall({}, {{}});",
        js_str(name)
    )
}

/// Native file drag-and-drop from the OS into the window.
pub const DRAG: &str = r#"(function () {
  if (window.__dvDragOn) return;
  // `__TAURI__.webview` is only present when the webview API is enabled; drag
  // and drop then falls back to the mods drop zone's own dragover handling.
  const wv = window.__TAURI__ && window.__TAURI__.webview;
  if (!wv || typeof wv.onDragDropEvent !== 'function') return;
  window.__dvDragOn = true;
  wv.onDragDropEvent((e) => {
    const p = e.payload || {};
    if (p.type === 'enter' || p.type === 'over') window.__dvCall('drop-enter', {});
    else if (p.type === 'leave') window.__dvCall('drop-leave', {});
    else if (p.type === 'drop') window.__dvCall('drop-files', { paths: p.paths || [] });
  });
})()"#;

/// Launcher events (progress, logs, game output) forwarded to the page.
pub fn listen_js() -> String {
    let events = [
        "launcher-log",
        "launcher-progress",
        "game-log",
        "game-started",
        "game-ready",
        "game-exited",
        "mods-changed",
        "skin-changed",
        "anticheat-violation",
    ];
    format!(
        r#"(function () {{
  if (window.__dvListening) return;
  window.__dvListening = true;
  // The outer `{{ }}` delimit the loop body, so the payload must be written as an
  // object literal with doubled braces (the old single-brace form was a block
  // with a label — the page then got no event at all).
  for (const ev of {}) window.__dvListen(ev, (p) => window.__dvCall('__rust', {{ ev: ev, payload: p }}));
}})()"#,
        serde_json::to_string(&events).unwrap_or_else(|_| "[]".into())
    )
}

pub fn as_array(v: &serde_json::Value) -> Vec<serde_json::Value> {
    v.as_array().cloned().unwrap_or_default()
}

pub fn str_of(v: &serde_json::Value, key: &str) -> String {
    v.get(key).and_then(|s| s.as_str()).unwrap_or("").to_string()
}

pub fn bool_of(v: &serde_json::Value, key: &str) -> bool {
    v.get(key).and_then(|b| b.as_bool()).unwrap_or(false)
}
