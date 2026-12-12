//! All launcher screens, driven from Rust.
//!
//! The page is static HTML. This module reacts to `ui_event` calls from the
//! `data-act` / `data-mode` / input bindings and paints the screens with
//! `ui::run`; it also forwards launcher progress to the page. Nothing here
//! needs a JavaScript framework.

use crate::state::{AppState, Settings};
use crate::ui;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};

const LANGUAGES: [(&str, &str, &str); 3] =
    [("ru_ru", "Русский", "RU"), ("en_us", "English", "EN"), ("", "Как в игре", "—")];

const BIND_IDS: [&str; 8] = [
    "nicknameInput",
    "ramSlider",
    "resolutionPreset",
    "resolutionWidth",
    "resolutionHeight",
    "uiScale",
    "fullscreenToggle",
    "skinModel",
];

#[derive(Default)]
struct Ui {
    session: Option<crate::auth::Session>,
    nick: String,
    mode: String,
    playing: bool,
    launching: bool,
    logging_in: bool,
    generation: u64,
    mods_open: bool,
}

static UI: Mutex<Option<Ui>> = Mutex::new(None);
/// Bumped on every login start so a stale loopback attempt can be ignored.
static LOGIN_LIVE: Mutex<u64> = Mutex::new(0);
/// Last known game versions (id, latest), filled from Minecraft's manifest.
static VERSIONS: Mutex<Option<(Vec<String>, String)>> = Mutex::new(None);

fn with<T: Default>(f: impl FnOnce(&mut Ui) -> T) -> T {
    let mut guard = UI.lock().unwrap();
    let ui = guard.get_or_insert_with(Ui::default);
    f(ui)
}

fn gen_now() -> u64 {
    with(|u| {
        u.generation += 1;
        u.generation
    })
}

fn root() -> std::path::PathBuf {
    crate::paths::root().unwrap_or_else(|_| std::path::PathBuf::from("."))
}

fn settings() -> Settings {
    AppState::load_settings(&root())
}

fn s(v: &str) -> String {
    ui::js_str(v)
}

/// JS string literal for a string that may go into `innerHTML`.
fn jsh(v: &str) -> String {
    s(v).replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026")
}

fn n(v: usize) -> String {
    v.to_string()
}

fn script(app: &AppHandle, body: &str) {
    ui::run(app, &format!("try {{ {body} }} catch (e) {{ console.error('ui', e); }}"));
}

fn spawn<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    tauri::async_runtime::spawn(fut);
}

pub fn ui_alive(app: &AppHandle) -> bool {
    app.get_webview_window("main").is_some()
}

fn html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn human_size(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{:.1} МБ", bytes as f64 / (1u64 << 20) as f64)
    } else if bytes >= 1 << 10 {
        format!("{:.0} КБ", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} Б")
    }
}

// ---- Boot -------------------------------------------------------------------

#[tauri::command]
pub fn boot(app: AppHandle) {
    ui::debug_log(&app, "== boot ==");
    ui::run(&app, "window.__dvLogToRust && __dvLogToRust('boot');");
    ui::run(&app, ui::BOOTSTRAP);
    ui::run(&app, r#"
      if (!window.__dvErrHooked) {
        window.__dvErrHooked = true;
        window.addEventListener('error', (e) => window.__dvLogToRust('JSERR ' + (e.message || '') + ' @' + (e.filename || '') + ':' + (e.lineno || 0)));
        window.addEventListener('unhandledrejection', (e) => window.__dvLogToRust('JSREJ ' + ((e.reason && (e.reason.message || e.reason)) || '?')));
        const oe = console.error;
        console.error = function (...a) { try { window.__dvLogToRust('CERR ' + a.map((x) => (x && x.message) || String(x)).join(' ')); } catch (_) {} return oe.apply(console, a); };
        document.addEventListener('click', (e) => window.__dvLogToRust('CLICK ' + (e.target && (e.target.tagName + (e.target.id ? '#' + e.target.id : '') + (e.target.getAttribute && e.target.getAttribute('data-act') ? '[' + e.target.getAttribute('data-act') + ']' : '') || '?'))), true);
      }
    "#);
    ui::run(&app, "window.addEventListener('contextmenu', (e) => e.preventDefault());");
    ui::run(&app, ui::DRAG);
    ui::run(&app, &ui::listen_js());
    ui::run(&app, &ui::bind_js(&BIND_IDS));
    ui::run(&app, &ui::escape_to("uiClose"));
    let platform_class = if cfg!(target_os = "macos") {
        "mac"
    } else if cfg!(target_os = "windows") {
        "win"
    } else {
        "linux"
    };
    script(
        &app,
        &format!(
            "document.body.classList.remove('mac','win','linux'); \
             document.body.classList.add({});",
            ui::js_str(platform_class)
        ),
    );
    spawn(boot_rest(app));
}

async fn boot_rest(app: AppHandle) {
    with(|u| u.nick = settings().username);
    paint_static(&app);
    paint_settings(&app);
    select_mode(&app, "capture");
    ui::run(&app, &ui::bind_js(&BIND_IDS));
    refresh_versions(&app);

    // Remembering is the default: the checkbox is hidden and always on, so a
    // session survives restarts and Discord stays linked.
    match crate::auth::load() {
        Some(sess) => match crate::auth::valid(sess).await {
            Ok(s) => {
                enter_app(&app, s);
                return;
            }
            Err(_e) => {
                crate::auth::clear();
                with(|u| u.session = None);
            }
        },
        None => {}
    }
    paint_login(&app);
}

fn paint_static(app: &AppHandle) {
    let mut langs = String::new();
    for (id, label, short) in LANGUAGES {
        langs.push_str(&format!(
            "<button type=\"button\" class=\"lang-option\" data-lang=\"{id}\"><b>{label}</b><span>{short}</span></button>"
        ));
    }
    script(
        app,
        &format!(
            "var lo = document.getElementById('langOptions'); if (lo) lo.innerHTML = {}; \
             var m = document.getElementById('loginMessage'); if (m) m.textContent = ''; \
             var mods = document.getElementById('modsButton'); if (mods) mods.hidden = {}; \
             var pc = document.querySelector('.mode-card[data-mode=\\\"private\\\"]'); if (pc) pc.hidden = {}; \
             document.body.classList.toggle('dev-build', {});",
            jsh(&langs),
            if cfg!(debug_assertions) { "false" } else { "true" },
            if cfg!(debug_assertions) { "false" } else { "true" },
            if cfg!(debug_assertions) { "true" } else { "false" }
        ),
    );
}

fn paint_login(app: &AppHandle) {
    script(
        app,
        "__dvShow('loginScreen', true); __dvShow('app', false); \
         __dvShow('settingsModal', false); __dvShow('modsModal', false); \
         __dvShow('rememberRow', false); __dvShow('switchAccount', false); __dvShow('discordStatus', false); \
         __dvChecked('rememberMe', true); \
         var b = document.getElementById('discordLogin'); if (b) b.disabled = false; \
         __dvText('discordLoginLabel', 'ВОЙТИ ЧЕРЕЗ DISCORD'); \
         __dvText('authTitle', 'С возвращением!'); __dvText('authSubtitle', 'Войди через Discord, чтобы продолжить'); \
         __dvText('authNote', 'Вход и регистрация — через Discord. Нажми кнопку ниже: войдёшь в свой Discord-аккаунт или новый создастся автоматически.'); \
         document.querySelectorAll('.auth-tab').forEach(function (t) { t.classList.toggle('active', t.getAttribute('data-tab') === 'login'); }); \
         var m = document.getElementById('loginMessage'); if (m) m.textContent = '';",
    );
}

fn login_message(app: &AppHandle, msg: &str) {
    script(app, &format!("var m = document.getElementById('loginMessage'); if (m) m.textContent = {};", s(msg)));
}

fn ready(app: &AppHandle) {
    script(
        app,
        "__dvShow('loginScreen', false); __dvShow('app', true); \
         __dvShow('settingsModal', false); __dvShow('modsModal', false); \
         var pm = document.getElementById('profileMenu'); if (pm) pm.hidden = true; \
         var d = document.querySelector('.mods-dropzone'); if (d) d.classList.remove('active');",
    );
}

// ---- Events -----------------------------------------------------------------

#[derive(Deserialize)]
pub struct EventArgs {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub args: Value,
}

#[tauri::command]
pub async fn ui_event(app: AppHandle, event: EventArgs) {
    let a = &event.args;
    if let Some(v) = a.get("mode").and_then(Value::as_str) {
        return select_mode(&app, v);
    }
    if let Some(v) = a.get("tab").and_then(Value::as_str) {
        return select_tab(&app, v);
    }
    if let Some(v) = a.get("lang").and_then(Value::as_str) {
        return select_lang(&app, v);
    }
    match event.name.as_str() {
        "nicknameInput" => {
            let v = ui::str_of(a, "value").chars().filter(|c| c.is_alphanumeric() || *c == '_').take(16).collect::<String>();
            with(|u| u.nick = v.clone());
            script(&app, &format!("__dvText('nickCount', '{}');", n(v.chars().count())));
        }
        "ramSlider" => {
            let gb = a.get("value").and_then(Value::as_f64).unwrap_or(4.0).round().clamp(2.0, 48.0);
            script(
                &app,
                &format!(
                    "__dvText('ramValue', '{} ГБ'); __dvText('ramMb', '{} MB');",
                    gb as u32,
                    gb as u32 * 1024
                ),
            );
        }
        "resolutionPreset" => {
            let preset = ui::str_of(a, "value");
            if let Some((w, h)) = preset.split_once('x') {
                if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                    script(
                        &app,
                        &format!(
                            "var rw=document.getElementById('resolutionWidth'); var rh=document.getElementById('resolutionHeight'); if(rw)rw.value='{w}'; if(rh)rh.value='{h}';",
                            w = w,
                            h = h
                        ),
                    );
                }
            }
        }
        "resolutionChoice" => {
            let preset = ui::str_of(a, "preset");
            let custom = preset == "custom";
            script(
                &app,
                &format!(
                    "var hp=document.getElementById('resolutionPreset'); if(hp) hp.value={preset}; \
                     document.querySelectorAll('.resolution-option').forEach(function(b){{ b.classList.toggle('active', b.getAttribute('data-preset')=== {preset}); }}); \
                     var rc=document.getElementById('resolutionCustom'); if(rc) rc.hidden={custom};",
                    preset = s(&preset),
                    custom = if custom { "false" } else { "true" },
                ),
            );
            if let Some((w,h)) = preset.split_once('x') {
                if let (Ok(w),Ok(h))=(w.parse::<u32>(),h.parse::<u32>()) {
                    script(&app,&format!("var rw=document.getElementById('resolutionWidth');var rh=document.getElementById('resolutionHeight');if(rw)rw.value='{w}';if(rh)rh.value='{h}';"));
                }
            }
        }
        "drop-enter" => {
            if with(|u| u.mods_open) {
                script(&app, "var d = document.querySelector('.mods-dropzone'); if (d) d.classList.add('active');");
            }
        }
        "drop-leave" => {
            script(&app, "var d = document.querySelector('.mods-dropzone'); if (d) d.classList.remove('active');");
        }
        "drop-files" => {
            script(&app, "var d = document.querySelector('.mods-dropzone'); if (d) d.classList.remove('active');");
            let paths: Vec<String> = a
                .get("paths")
                .and_then(Value::as_array)
                .map(|v| v.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            if !paths.is_empty() {
                let open = with(|u| u.mods_open);
                if open {
                    import_paths(&app, paths);
                } else {
                    open_mods(&app);
                    import_paths(&app, paths);
                }
            }
        }
        "__rust" => rust_event(&app, a),
        "mod-remove" => remove_mod(&app, &ui::str_of(a, "name")),
        "uiClose" => close_modals(&app),
        "navHome" => {
            ready(&app);
            script(&app, "if (location.hash !== '#home') history.pushState(null, '', '#home');");
            status(&app, "Лаунчер готов", "Выбери игровой режим");
        }
        "navMods" => {
            if !cfg!(debug_assertions) {
                status(&app, "Лаунчер готов", "Выбери игровой режим");
                return;
            }
            script(&app, "if (location.hash !== '#mods') history.pushState(null, '', '#mods');");
            open_mods(&app);
        }
        "navSettings" => {
            script(&app, "if (location.hash !== '#settings') history.pushState(null, '', '#settings');");
            open_settings(&app);
        }
        "closeSettings" => close_modals(&app),
        "closeMods" => close_modals(&app),
        "closeMenu" => {
            script(&app, "var pm = document.getElementById('profileMenu'); if (pm) pm.hidden = true;");
        }
        "switchDiscord" => logout(&app),
        "saveSettings" => save_settings(&app),
        "chooseSkin" => choose_skin(&app),
        "resetSkin" => reset_skin(&app),
        "settingsPage" => {
            let page = ui::str_of(a, "page");
            if ["account", "game", "display"].contains(&page.as_str()) {
                script(
                    &app,
                    &format!(
                        "document.querySelectorAll('.settings-nav-button').forEach(function (b) {{ b.classList.toggle('active', b.getAttribute('data-page') === {page}); }}); \
                         document.querySelectorAll('.settings-page').forEach(function (p) {{ p.classList.toggle('active', p.getAttribute('data-settings-panel') === {page}); }});",
                        page = s(&page)
                    ),
                );
            }
        }
        "play" => {
            // Leave the launcher's page before the game window takes over, so no
            // control on the launcher keeps keyboard focus (S and Escape must go
            // to Minecraft, not to a button here).
            script(&app, "if (document.activeElement && document.activeElement.blur) document.activeElement.blur();");
            start_launch(&app)
        }
        "loginDiscord" => start_login(&app),
        "switchAccount" => start_login(&app),
        "terms" => {
            let _ = crate::oauth::open_in_browser("https://discord.com/guidelines");
        }
        "editNick" => {
            script(&app, "var pm = document.getElementById('profileMenu'); if (pm) pm.hidden = true;");
            open_settings(&app);
            script(
                &app,
                "setTimeout(function () { var el = document.getElementById('nicknameInput'); if (el) { el.focus(); el.select(); } }, 80);",
            );
        }
        "logout" => logout(&app),
        "profile" => {
            script(
                &app,
                "var pm = document.getElementById('profileMenu'); var pc = document.getElementById('profileCard'); \
                 if (pm) pm.hidden = !pm.hidden; \
                 if (pc) pc.classList.toggle('open', pm ? !pm.hidden : false);",
            );
        }
        "account" => logout(&app),
        "openModsDir" => {
            let mode = with(|u| if u.mode.is_empty() { "private".into() } else { u.mode.clone() });
            if let Err(e) = crate::mods::open_mods_folder(Some(mode)) {
                mods_message(&app, &e, true);
            }
        }
        "lockModeMods" => {
            let mode = with(|u| if u.mode.is_empty() { "capture".into() } else { u.mode.clone() });
            match crate::admin::lock_mode_mods(mode) {
                Ok(v) => {
                    let count = v.get("count").and_then(Value::as_u64).unwrap_or(0);
                    mods_message(&app, &format!("Сборка зафиксирована и подписана ({count} модов)"), false);
                }
                Err(e) => mods_message(&app, &e, true),
            }
        }
        "modsBrowse" => browse_mods(&app),
        "removeAllMods" => remove_all_mods(&app),
        _ => {}
    }
}

fn rust_event(app: &AppHandle, a: &Value) {
    let ev = ui::str_of(a, "ev");
    let p = a.get("payload").cloned().unwrap_or(Value::Null);
    match ev.as_str() {
        "launcher-progress" => {
            let stage = ui::str_of(&p, "stage");
            let done = p.get("done").and_then(Value::as_f64).unwrap_or(0.0);
            let total = p.get("total").and_then(Value::as_f64).unwrap_or(0.0);
            let title = match stage.as_str() {
                "download" => "Скачиваю файлы",
                "java" => "Скачиваю Java",
                "forge" => "Устанавливаю Forge",
                "prepare" => "Подготовка",
                "assets" => "Скачиваю ресурсы",
                "launch" => "Запускаю игру",
                other if !other.is_empty() => other,
                _ => "Подготовка",
            };
            let (pct, k) = if total > 0.0 { (done / total * 100.0, Some(done / total)) } else { (0.0, None) };
            progress(app, title, pct, k);
        }
        "launcher-log" => log(app, &ui::str_of(&p, "message"), "info"),
        "game-log" => log(app, &ui::str_of(&p, "line"), if ui::str_of(&p, "stream") == "err" { "error" } else { "info" }),
        "game-started" => {
            let mode = with(|u| {
                u.playing = true;
                u.launching = false;
                u.mode.clone()
            });
            let nick = with(|u| u.nick.clone());
            crate::presence::set_playing(&nick, mode_name(&mode));
            status(app, "Игра запущена", "Хорошей игры!");
            script(app, "var b = document.getElementById('playButton'); if (b) b.classList.remove('busy');");
        }
        "game-ready" => {
            status(app, "Игра запущена", "Хорошей игры!");
        }
        "game-exited" => {
            let early = p.get("early").and_then(Value::as_bool).unwrap_or(false);
            let code = p.get("code").and_then(Value::as_i64);
            let was_launching = with(|u| {
                let busy = u.launching;
                u.launching = false;
                u.playing = false;
                busy
            });
            let nick = with(|u| u.nick.clone());
            crate::presence::set_base(&nick);
            if early {
                status(app, "Игра закрылась при запуске", "Смотри лог справа — там причина");
                let detail = code.map(|c| format!("Код выхода: {c}")).unwrap_or_default();
                log(app, &format!("Игра завершилась сразу после запуска. {detail}"), "error");
            } else {
                status(app, "Игра закрыта", "Можно запускать снова");
            }
            let _ = was_launching;
            script(app, "var b = document.getElementById('playButton'); if (b) b.classList.remove('busy');");
        }
        "mods-changed" => {
            if with(|u| u.mods_open) {
                paint_mods(app);
            }
        }
        "anticheat-violation" => {
            let reason = ui::str_of(&p, "reason");
            with(|u| {
                u.launching = false;
                u.playing = false;
            });
            let nick = with(|u| u.nick.clone());
            crate::presence::set_base(&nick);
            status(app, "Античит: игра остановлена", &reason);
            log(app, &format!("Античит: {reason}"), "error");
            script(app, "var b = document.getElementById('playButton'); if (b) b.classList.remove('busy');");
        }
        "skin-changed" => paint_skin(app),
        _ => {}
    }
}

/// Titlebar buttons. A plain command (not `ui_event`): the page awaits the call, so
/// the IPCs stay ordered and the last one lands even if the window closes right away.
#[tauri::command]
pub fn win_action(app: AppHandle, action: String) {
    window_action(&app, &action);
}

fn window_action(app: &AppHandle, action: &str) {
    let Some(w) = app.get_webview_window("main") else { return };
    match action {
        "minimize" => {
            let _ = w.minimize();
        }
        "maximize" => {
            if w.is_maximized().unwrap_or(false) {
                let _ = w.unmaximize();
            } else {
                let _ = w.maximize();
            }
        }
        _ => {
            let _ = w.close();
        }
    }
}

// ---- Login ------------------------------------------------------------------

fn start_login(app: &AppHandle) {
    if with(|u| {
        if u.logging_in {
            return true;
        }
        u.logging_in = true;
        false
    }) {
        return;
    }
    let ticket = gen_now();
    *LOGIN_LIVE.lock().unwrap() = ticket;
    script(
        app,
        "{ var b = document.getElementById('discordLogin'); if (b) b.disabled = true; \
          __dvText('discordLoginLabel', 'ЖДУ ВХОДА В БРАУЗЕРЕ…'); \
          __dvShow('discordStatus', true); \
          var st = document.getElementById('discordStatus'); if (st) st.textContent = 'Войди в Discord в открывшемся браузере — эта вкладка закроется сама.'; \
          __dvShow('loginScreen', true); __dvShow('app', false); \
          var m = document.getElementById('loginMessage'); if (m) m.textContent = ''; }",
    );
    let app = app.clone();
    spawn(async move {
        let res = crate::auth::open(app.clone()).await;
        with(|u| u.logging_in = false);
        script(
            &app,
            "{ var b = document.getElementById('discordLogin'); if (b) b.disabled = false; \
              __dvText('discordLoginLabel', 'ВОЙТИ ЧЕРЕЗ DISCORD'); __dvShow('discordStatus', false); }",
        );
        if *LOGIN_LIVE.lock().unwrap() != ticket {
            return;
        }
        if let Err(e) = res {
            login_message(&app, &e);
        }
    });
}

fn enter_app(app: &AppHandle, session: crate::auth::Session) {
    let prof = crate::auth::profile(&session.user);
    let name = ui::str_of(&prof, "name");
    let avatar = ui::str_of(&prof, "avatar");
    let nick = {
        let fallback = settings().username;
        with(|u| {
            if u.nick.is_empty() {
                u.nick = if name.is_empty() { "Steve".into() } else { name.clone() };
            }
            let n = u.nick.clone();
            let _ = fallback;
            u.session = Some(session);
            u.playing = false;
            u.launching = false;
            u.generation += 1;
            n
        })
    };
    *LOGIN_LIVE.lock().unwrap() = gen_now();
    ready(app);
    let initial: String = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "D".into());
    script(
        app,
        &format!(
            "__dvText('profileName', {nm}); __dvText('profileMenuName', {nm}); __dvText('menuNick', {nm}); \
             __dvText('accountName', {nm}); __dvText('accountSource', 'Discord аккаунт'); __dvText('accountAction', 'Выйти'); \
             __dvText('profileAvatar', {ini}); __dvText('profileMenuAvatar', {ini}); __dvText('accountAvatar', {ini}); \
             __dvShow('accountAction', true); __dvShow('accountLoggedOut', false); \
             __dvToggle('profileCard', 'has-account', true);",
            nm = jsh(&name),
            ini = jsh(&initial),
        ),
    );
    set_avatar(app, &avatar, &initial, &nick);
    paint_app(app);
}

fn set_avatar(app: &AppHandle, avatar: &str, initial: &str, _nick: &str) {
    if avatar.is_empty() {
        return;
    }
    script(
        app,
        &format!(
            "['profileAvatar','profileMenuAvatar','accountAvatar'].forEach(function (id) {{ \
               var el = document.getElementById(id); if (!el) return; \
               el.innerHTML = '<img src=\"{}\" alt=\"\">'; \
               var img = el.querySelector('img'); \
               if (img) img.addEventListener('error', function () {{ el.innerHTML = {}; }}); \
               el.classList.add('has-photo'); }});",
            avatar.replace('\\', "\\\\").replace('"', "&quot;").replace('\'', "&#39;"),
            jsh(initial)
        ),
    );
}

fn paint_app(app: &AppHandle) {
    paint_settings(app);
    let (mode, nick) = with(|u| (u.mode.clone(), u.nick.clone()));
    select_mode(app, if mode.is_empty() { "capture" } else { &mode });
    status(app, "Лаунчер готов", "Выбери игровой режим");
    crate::presence::set_base(&nick);
    script(app, "var p = document.getElementById('progressPanel'); if (p) p.hidden = false;");
}

fn logout(app: &AppHandle) {
    let old = with(|u| {
        let s = u.session.take();
        u.playing = false;
        u.launching = false;
        u.generation += 1;
        s
    });
    *LOGIN_LIVE.lock().unwrap() = gen_now();
    script(
        app,
        "['profileAvatar','profileMenuAvatar','accountAvatar'].forEach(function (id) { \
           var el = document.getElementById(id); if (el) { el.style.backgroundImage = ''; el.classList.remove('has-photo'); } }); \
         ['profileAvatar','profileMenuAvatar','accountAvatar'].forEach(function (id) { \
            var el = document.getElementById(id); if (el) el.innerHTML = '<img src=\"launcher.png\" alt=\"\">'; }); \
         __dvToggle('profileCard', 'has-account', false);",
    );
    let app = app.clone();
    spawn(async move {
        crate::auth::logout(old.as_ref()).await;
        crate::presence::set_base("");
        paint_login(&app);
    });
}

pub async fn signed_in(app: &AppHandle, session: crate::auth::Session) {
    enter_app(app, session);
}

// ---- Settings ---------------------------------------------------------------

fn choose_skin(app: &AppHandle) {
    let app = app.clone();
    spawn(async move {
        match crate::launcher::choose_skin(app.clone()) {
            Ok(v) => {
                if v.get("cancelled").and_then(Value::as_bool).unwrap_or(false) {
                    return;
                }
                paint_skin(&app);
                status(&app, "Скин выбран", "Сохранён в профиле лаунчера");
            }
            Err(e) => status(&app, "Не удалось выбрать скин", &e),
        }
    });
}

fn reset_skin(app: &AppHandle) {
    match crate::launcher::reset_skin(app.clone()) {
        Ok(()) => {
            paint_skin(app);
            status(app, "Скин сброшен", "Будет использован стандартный скин");
        }
        Err(e) => status(app, "Не удалось сбросить скин", &e),
    }
}

fn paint_skin(app: &AppHandle) {
    let Ok(status) = crate::launcher::skin_status() else {
        return;
    };
    let path = ui::str_of(&status, "path");
    let model = ui::str_of(&status, "model");
    let name = ui::str_of(&status, "name");
    script(
        app,
        &format!(
            "var img=document.getElementById('skinPreviewImage'); \
             var name=document.getElementById('skinName'); \
             var model=document.getElementById('skinModel'); \
             if(name) name.textContent={name}; \
             if(model) model.value={model}; \
             if(img) {{ if({has_path}) {{ var core=window.__TAURI__&&window.__TAURI__.core; var src=core&&core.convertFileSrc ? core.convertFileSrc({path}) : {path}; img.src=src; }} else {{ img.src='launcher.png'; }} }}",
            name = jsh(if name.is_empty() { "Стандартный скин" } else { &name }),
            model = s(if model.is_empty() { "classic" } else { &model }),
            has_path = if path.is_empty() { "false" } else { "true" },
            path = s(&path),
        ),
    );
}

fn paint_settings(app: &AppHandle) {
    let st = settings();
    let nick = {
        let v = with(|u| u.nick.clone());
        if v.is_empty() { st.username.clone() } else { v }
    };
    let gb = (st.ram_mb as f64 / 1024.0).round().clamp(2.0, 48.0) as u32;
    let pct = ((gb as f64 - 2.0) / 46.0 * 100.0).clamp(0.0, 100.0);
    script(
        app,
        &format!(
            "var r = document.getElementById('ramSlider'); if (r) {{ r.value = {gb}; r.style.setProperty('--fill', '{pct:.1}%'); }} \
             __dvText('ramValue', '{gb} ГБ'); __dvText('ramMb', {ram_mb}); \
             var ni = document.getElementById('nicknameInput'); if (ni && document.activeElement !== ni) ni.value = {nick}; \
             if (ni) ni.readOnly = {locked}; \
             var rw = document.getElementById('resolutionWidth'); if (rw) rw.value = '{width}'; \
             var rh = document.getElementById('resolutionHeight'); if (rh) rh.value = '{height}'; \
             var rp = document.getElementById('resolutionPreset'); if (rp) rp.value = {preset}; \
             var us = document.getElementById('uiScale'); if (us) us.value = '{ui_scale}'; \
             var fs = document.getElementById('fullscreenToggle'); if (fs) fs.checked = {fullscreen}; \
             var fl = document.getElementById('fastLaunchToggle'); if (fl) fl.checked = {fast_launch}; \
             document.querySelectorAll('.resolution-option').forEach(function(b){{ b.classList.toggle('active', b.getAttribute('data-preset')=== {preset}); }}); \
             var rc=document.getElementById('resolutionCustom'); if(rc)rc.hidden={custom}; \
             var sm=document.getElementById('skinModel'); if(sm)sm.value={skin_model}; \
             document.querySelectorAll('.choice-button').forEach(function(b){{ b.classList.toggle('active',b.getAttribute('data-model')=== {skin_model}); }}); \
             __dvText('nickCount', '{}'); \
             __dvText('nicknameHint', {hint});",
            st.username.chars().count(),
            ram_mb = st.ram_mb,
            nick = jsh(&nick),
            locked = if st.nickname_locked { "true" } else { "false" },
            width = st.width,
            height = st.height,
            preset = s(if (st.width, st.height) == (1280,720) { "1280x720" } else if (st.width, st.height) == (1920,1080) { "1920x1080" } else if (st.width,st.height)==(2560,1440){ "2560x1440"} else {"custom"}),
            ui_scale = st.ui_scale,
            fullscreen = if st.fullscreen { "true" } else { "false" },
            fast_launch = if st.fast_launch { "true" } else { "false" },
            custom = if (st.width, st.height) == (1280,720)
                || (st.width, st.height) == (1920,1080)
                || (st.width, st.height) == (2560,1440) { "true" } else { "false" },
            skin_model = s(if st.skin_model == "slim" { "slim" } else { "classic" }),
            hint = jsh(if st.nickname_locked {
                "Ник установлен. Для смены нужен код разработчика."
            } else {
                "Ник устанавливается один раз."
            })
        ),
    );
    loader_hint(app, if st.loader == "vanilla" { "vanilla" } else { "forge" });
    paint_languages(app, &st.language);
    paint_skin(app);
}

fn loader_hint(app: &AppHandle, loader: &str) {
    let hint = if loader == "vanilla" {
        "Ванильный клиент: моды не подключаются."
    } else {
        "Forge ставится автоматически при запуске — нужен для модов."
    };
    script(app, &format!("__dvText('loaderHint', {});", s(hint)));
}

fn paint_languages(app: &AppHandle, lang: &str) {
    script(
        app,
        &format!(
            "document.querySelectorAll('.lang-option').forEach(function (o) {{ \
               var on = o.getAttribute('data-lang') === {}; \
               o.classList.toggle('selected', on); o.classList.toggle('active', on); }});",
            s(lang)
        ),
    );
}

fn select_lang(app: &AppHandle, lang: &str) {
    let mut st = settings();
    st.language = if LANGUAGES.iter().any(|l| l.0 == lang) { lang.to_string() } else { "ru_ru".into() };
    if let Err(e) = AppState::save_settings(&root(), &st) {
        log(app, &format!("Не удалось сохранить язык: {e}"), "error");
    }
    paint_languages(app, &st.language);
}

fn select_tab(app: &AppHandle, tab: &str) {
    let register = tab == "register";
    script(
        app,
        &format!(
            "document.querySelectorAll('.auth-tab').forEach(function (t) {{ \
               t.classList.toggle('active', t.getAttribute('data-tab') === {}); }}); \
             __dvText('authTitle', {}); __dvText('authSubtitle', {}); \
             __dvText('authNote', {}); \
             __dvText('discordLoginLabel', {});",
            s(if register { "register" } else { "login" }),
            s(if register { "Создаём аккаунт" } else { "С возвращением!" }),
            s(if register {
                "Нет аккаунта? Регистрация — в один клик через Discord"
            } else {
                "Войди через Discord, чтобы продолжить"
            }),
            s(if register {
                "Нажми кнопку ниже — откроется Discord. Аккаунт Движуха Kraft создастся автоматически на твоём Discord-аккаунте, придумывать пароль не нужно."
            } else {
                "Вход и регистрация — через Discord. Нажми кнопку ниже: войдёшь в свой Discord-аккаунт или новый создастся автоматически."
            }),
            s(if register { "СОЗДАТЬ АККАУНТ ЧЕРЕЗ DISCORD" } else { "ВОЙТИ ЧЕРЕЗ DISCORD" })
        ),
    );
}

fn refresh_versions(app: &AppHandle) {
    let app = app.clone();
    spawn(async move {
        let Ok(root) = crate::paths::root() else { return };
        let Ok(list) = crate::manifest::load(&root, crate::manifest::Channel::Release, false).await else { return };
        let ids: Vec<String> = list.versions.iter().map(|v| v.id.clone()).collect();
        let latest = list.latest_release.clone();
        *VERSIONS.lock().unwrap() = Some((ids, latest));
        let st = settings();
        paint_versions(&app, &st.version, &st.loader);
        paint_versions_sel(&app, &st.version, &st.loader);
    });
}

/// Fill the dropdown; the selected value is applied separately.
fn paint_versions(app: &AppHandle, current: &str, _loader: &str) {
    let guard = VERSIONS.lock().unwrap();
    let Some((ids, latest)) = guard.as_ref() else {
        drop(guard);
        let _ = (current, _loader);
        return;
    };
    let mut opts = String::new();
    let mut seen: Vec<&str> = Vec::new();
    for id in ids.iter().take(60) {
        if seen.contains(&id.as_str()) {
            continue;
        }
        seen.push(id);
        let mark = if id == latest { " · последняя" } else { "" };
        opts.push_str(&format!("<option value=\"{0}\">Minecraft {0}{mark}</option>", html(id)));
    }
    drop(guard);
    script(
        app,
        &format!(
            "var sel = document.getElementById('versionSelect'); if (sel) sel.innerHTML = {};",
            jsh(&opts)
        ),
    );
}

fn paint_versions_sel(app: &AppHandle, version: &str, loader: &str) {
    let has_current = VERSIONS
        .lock()
        .unwrap()
        .as_ref()
        .map(|(ids, _)| ids.iter().any(|i| i == version))
        .unwrap_or(true);
    script(
        app,
        &format!(
            "var sel = document.getElementById('versionSelect'); \
             if (sel && {has}) {{ sel.value = {v}; }} \
             var ls = document.getElementById('loaderSelect'); if (ls) ls.value = {l};",
            has = has_current,
            v = s(version),
            l = s(if loader == "vanilla" { "vanilla" } else { "forge" })
        ),
    );
}


// ---- Modes ------------------------------------------------------------------

struct ModeDef {
    id: &'static str,
    upper_label: &'static str,
    subtitle: &'static str,
    description: &'static str,
    accent: &'static str,
    grad_a: &'static str,
    grad_b: &'static str,
}

const MODES_DEV: [ModeDef; 3] = [
    ModeDef {
        id: "capture",
        upper_label: "ЗАХВАТ ТОЧКИ",
        subtitle: "Современные бои",
        description: "Командные сражения за точки: техника, оружие и тактика. Удерживай позиции и веди команду к победе.",
        accent: "#4f9cf0",
        grad_a: "#0f2a45",
        grad_b: "#2a7ab0",
    },
    ModeDef {
        id: "warpolitics",
        upper_label: "ВОЕННО-ПОЛИТИЧЕСКИЙ",
        subtitle: "Страны, войны и дипломатия",
        description: "Глобальная карта, альянсы, экономика и масштабные войны между государствами.",
        accent: "#e06c4f",
        grad_a: "#3b1712",
        grad_b: "#a8442a",
    },
    ModeDef {
        id: "private",
        upper_label: "ПРИВАТ",
        subtitle: "Свой мир и приватный сервер",
        description: "Приватный режим: играй в своём мире или заходи на свой сервер по IP. Можно добавлять любые свои моды.",
        accent: "#7c6cf0",
        grad_a: "#241640",
        grad_b: "#5b4bd0",
    },
];

/// Публичная (релизная) сборка: ЗТ и ВП (без режима «Приват» и без редактирования модов).
const MODES_RELEASE: [ModeDef; 2] = [
    ModeDef {
        id: "capture",
        upper_label: "ЗАХВАТ ТОЧКИ",
        subtitle: "Современные бои",
        description: "Командные сражения за точки: техника, оружие и тактика. Удерживай позиции и веди команду к победе.",
        accent: "#4f9cf0",
        grad_a: "#0f2a45",
        grad_b: "#2a7ab0",
    },
    ModeDef {
        id: "warpolitics",
        upper_label: "ВОЕННО-ПОЛИТИЧЕСКИЙ",
        subtitle: "Страны, войны и дипломатия",
        description: "Глобальная карта, альянсы, экономика и масштабные войны между государствами.",
        accent: "#e06c4f",
        grad_a: "#3b1712",
        grad_b: "#a8442a",
    },
];

/// Доступные режимы: релиз — только основной, dev — плюс «Приват».
fn modes() -> &'static [ModeDef] {
    if cfg!(debug_assertions) {
        &MODES_DEV
    } else {
        &MODES_RELEASE
    }
}

fn mode_of(id: &str) -> &'static ModeDef {
    let list = modes();
    list.iter().find(|m| m.id == id).unwrap_or(&list[0])
}

fn mode_name(id: &str) -> &'static str {
    mode_of(id).subtitle
}

fn select_mode(app: &AppHandle, id: &str) {
    let def = mode_of(id);
    with(|u| {
        let changed = u.mode != def.id;
        u.mode = def.id.to_string();
        // The RPC card shows the lobby until a mode is actually launched.
        if changed && !u.launching && !u.playing && !u.nick.is_empty() {
            crate::presence::set_base(&u.nick);
        }
    });
    let can_edit = crate::admin::can_edit_mode_mods(def.id);
    script(
        app,
        &format!(
            "document.querySelectorAll('.mode-card').forEach(function (c) {{ \
               var on = c.getAttribute('data-mode') === {id}; c.classList.toggle('selected', on); }}); \
             var mods = document.getElementById('modsButton'); if (mods) mods.hidden = {hide_mods}; \
             __dvText('heroTitle', {title}); __dvText('heroSubtitle', {sub}); __dvText('heroDescription', {desc}); \
             var hb = document.getElementById('heroBackground'); if (hb) hb.style.backgroundImage = 'url(' + {img} + ')'; \
             __dvText('selectedModeTitle', {upper}); \
             __dvStyle('heroTopicFill', 'background', {grad}); \
             __dvStyle('playButton', '--accent', {accent});",
            id = s(def.id),
            hide_mods = !can_edit,
            title = jsh(def.subtitle),
            sub = jsh(def.subtitle),
            desc = jsh(def.description),
            upper = jsh(&format!("ВЫБРАН РЕЖИМ: {}", def.upper_label)),
            grad = s(&format!("linear-gradient(135deg, {} 0%, {} 100%)", def.grad_a, def.grad_b)),
            img = s(&format!("'modes/{}.jpg'", def.id)),
            accent = s(def.accent),
        ),
    );
}

fn start_launch(app: &AppHandle) {
    if with(|u| u.launching || u.playing) {
        status(app, "Запуск уже идёт", "Подожди, пока клиент подготовится");
        return;
    }
    let (nick, mode) = with(|u| {
        u.launching = true;
        (u.nick.clone(), u.mode.clone())
    });
    let st = settings();
    crate::presence::set_launching(&nick, mode_name(&mode));
    script(
        app,
        "{ var b = document.getElementById('playButton'); if (b) b.classList.add('busy'); \
          __dvShow('progressPanel', true); var l = document.getElementById('progressLog'); if (l) l.innerHTML = ''; \
          window.__dvLogCount = 0; }",
    );
    status(app, "Подготовка", "Скачиваю и собираю клиент…");
    progress(app, "Подготовка", 0.0, None);
    let version = if crate::paths::is_protected_mode(&mode) {
        "1.20.1".to_string()
    } else {
        st.version.clone()
    };
    let ram = st.ram_mb;
    let app = app.clone();
    spawn(async move {
        let existing = crate::launcher::loader_installed(version.clone(), "forge".into())
            .ok()
            .flatten();
        let prepared: crate::util::Res<String> = match existing {
            Some(run_version) => Ok(run_version),
            None => crate::launcher::install_loader(app.clone(), version.clone(), "forge".into()).await,
        };
        let res = match prepared {
            Ok(run_version) => {
                let state = app.state::<AppState>();
                crate::launcher::launch(app.clone(), state, run_version, Some(ram), Some(nick.clone()), Some(mode.clone())).await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            if with(|u| {
                let busy = u.launching;
                u.launching = false;
                busy
            }) {
                crate::presence::set_base(&nick);
                status(&app, "Ошибка запуска", &e);
                log(&app, &format!("Ошибка: {e}"), "error");
                script(&app, "var b = document.getElementById('playButton'); if (b) b.classList.remove('busy');");
            }
        }
    });
}

// ---- Settings save ----------------------------------------------------------

fn save_settings(app: &AppHandle) {
    let app = app.clone();
    spawn(async move {
        // What is actually on screen wins over the cached settings.
        let form = ui::eval(
            &app,
            "(function(){ var g = function (id) { var e = document.getElementById(id); return e ? e.value : null; }; \
             var c = function (id) { var e = document.getElementById(id); return !!(e && e.checked); }; \
             return { nick: g('nicknameInput'), ram: g('ramSlider'), width: g('resolutionWidth'), height: g('resolutionHeight'), ui_scale: g('uiScale'), fullscreen: c('fullscreenToggle'), fast: c('fastLaunchToggle'), skin_model: g('skinModel') }; })()",
        )
        .await
        .ok()
        .filter(|v| v.is_object());
        let mut st = settings();
        if let Some(f) = &form {
            if let Some(v) = f.get("ram").and_then(Value::as_str).and_then(|s| s.parse::<u32>().ok()) {
                st.ram_mb = v.clamp(2, 48) * 1024;
            }
            if let Some(v) = f.get("width").and_then(Value::as_str).and_then(|s| s.parse::<u32>().ok()) {
                st.width = v.clamp(854, 7680);
            }
            if let Some(v) = f.get("height").and_then(Value::as_str).and_then(|s| s.parse::<u32>().ok()) {
                st.height = v.clamp(480, 4320);
            }
            if let Some(v) = f.get("ui_scale").and_then(Value::as_str).and_then(|s| s.parse::<u32>().ok()) {
                st.ui_scale = v.clamp(1, 4);
            }
            if let Some(v) = f.get("fullscreen").and_then(Value::as_bool) {
                st.fullscreen = v;
            }
            if let Some(v) = f.get("fast").and_then(Value::as_bool) {
                st.fast_launch = v;
            }
            if let Some(v) = f.get("skin_model").and_then(Value::as_str) {
                st.skin_model = if v == "slim" { "slim".into() } else { "classic".into() };
            }
        }
        st.version = "1.20.1".into();
        st.loader = "forge".into();
        let nick = sanitize_nick(&ui::str_of(&form.clone().unwrap_or(Value::Null), "nick"));
        if st.nickname_locked {
            // Locked nicks can only be changed by a developer-approved code,
            // which will be handled separately when that code flow is supplied.
            let existing = st.username.clone();
            st.username = if existing.is_empty() || existing == "Steve" { nick.clone() } else { existing };
        } else {
            st.username = nick.clone();
            st.nickname_locked = !nick.is_empty() && nick != "Steve";
        }
        if let Err(e) = AppState::save_settings(&root(), &st) {
            log(&app, &format!("Не удалось сохранить настройки: {e}"), "error");
        }
        with(|u| u.nick = nick.clone());
        let _ = app.emit(
            "skin-changed",
            serde_json::json!({ "path": st.skin_path, "model": st.skin_model }),
        );
        // Keep an empty language ("как в игре") instead of resetting it to ru_ru.
        st.language = st.language.clone();
        paint_settings(&app);
        paint_app(&app);
        close_modals(&app);
        status(&app, "Настройки сохранены", "Можно запускать игру");
        log(&app, "Настройки сохранены", "info");
    });
}

fn sanitize_nick(n: &str) -> String {
    let n: String = n.chars().filter(|c| c.is_alphanumeric() || *c == '_').take(16).collect();
    if n.is_empty() { "Steve".into() } else { n }
}

// ---- Mods -------------------------------------------------------------------

fn current_mode() -> String {
    with(|u| if u.mode.is_empty() { "capture".into() } else { u.mode.clone() })
}

fn paint_mods(app: &AppHandle) {
    let mode = current_mode();
    let def = mode_of(&mode);
    let items = crate::mods::list_mods(Some(mode.clone())).unwrap_or_default();
    let show_lock = crate::paths::is_protected_mode(&mode) && crate::admin::can_edit_mode_mods(&mode);
    let mut cards = String::new();
    for m in &items {
        let name = ui::str_of(m, "name");
        let size = human_size(m.get("size").and_then(Value::as_u64).unwrap_or(0));
        cards.push_str(&format!(
            "<div class=\"mod-card\"><div class=\"mod-icon\">JAR</div><div class=\"mod-meta\"><div class=\"mod-name\">{}</div><div class=\"mod-size\">{}</div></div><button type=\"button\" class=\"mod-remove\" data-name=\"{}\">Удалить</button></div>",
            html(&name),
            size,
            html(&name)
        ));
    }
    script(
        app,
        &format!(
            "var g = document.getElementById('modsGrid'); if (g) {{ g.innerHTML = {}; \
               g.querySelectorAll('.mod-remove').forEach(function (b) {{ \
                 b.addEventListener('click', function () {{ __dvCall('mod-remove', {{ name: b.getAttribute('data-name') }}); }}); }}); }} \
             var lb = document.getElementById('modsLockButton'); if (lb) lb.hidden = {}; \
             __dvText('modsModeLabel', {}); \
             __dvText('modsCount', {}); __dvShow('modsEmpty', {});",
            jsh(&cards),
            !show_lock,
            jsh(def.upper_label),
            items.len(),
            items.is_empty()
        ),
    );
}

fn open_mods(app: &AppHandle) {
    let mode = current_mode();
    if !crate::admin::can_edit_mode_mods(&mode) {
        status(
            app,
            "Доступ ограничен",
            "Моды для ЗТ и ВП может менять только Администратор в Dev-лаунчере",
        );
        return;
    }
    with(|u| u.mods_open = true);
    script(
        app,
        "var pm = document.getElementById('profileMenu'); if (pm) pm.hidden = true; \
         __dvShow('settingsModal', false); __dvShow('modsModal', true);",
    );
    mods_message(app, "", false);
    paint_mods(app);
}

fn close_modals(app: &AppHandle) {
    with(|u| u.mods_open = false);
    script(
        app,
        "__dvShow('settingsModal', false); __dvShow('modsModal', false); \
         var pm = document.getElementById('profileMenu'); if (pm) pm.hidden = true; \
         var d = document.querySelector('.mods-dropzone'); if (d) d.classList.remove('active');",
    );
}

fn open_settings(app: &AppHandle) {
    with(|u| u.mods_open = false);
    script(
        app,
        "var pm = document.getElementById('profileMenu'); if (pm) pm.hidden = true; \
         __dvShow('modsModal', false); __dvShow('settingsModal', true);",
    );
    paint_settings(app);
}

fn mods_message(app: &AppHandle, msg: &str, error: bool) {
    script(
        app,
        &format!(
            "var m = document.getElementById('modsMessage'); if (m) {{ m.textContent = {}; m.classList.toggle('error', {}); }}",
            s(msg),
            error
        ),
    );
}

fn import_paths(app: &AppHandle, paths: Vec<String>) {
    mods_message(app, "Добавляю…", false);
    let app = app.clone();
    let mode = current_mode();
    spawn(async move {
        let res = tauri::async_runtime::spawn_blocking(move || crate::mods::import_mods(paths, Vec::new(), Some(mode)))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        match res {
            Ok(done) if done.is_empty() => mods_message(&app, "Модов не выбрано", false),
            Ok(_) => mods_message(&app, "", false),
            Err(e) => mods_message(&app, &format!("Ошибка: {e}"), true),
        }
        paint_mods(&app);
    });
}

fn remove_mod(app: &AppHandle, name: &str) {
    if name.is_empty() {
        return;
    }
    let mode = current_mode();
    match crate::mods::remove_mod(name.to_string(), Some(mode)) {
        Ok(()) => mods_message(app, "", false),
        Err(e) => mods_message(app, &format!("Ошибка: {e}"), true),
    }
    paint_mods(app);
}

fn remove_all_mods(app: &AppHandle) {
    let mode = current_mode();
    match crate::mods::remove_all_mods(Some(mode)) {
        Ok(removed) => {
            mods_message(
                app,
                &format!(
                    "{}",
                    if removed == 0 {
                        "Моды уже отсутствуют".to_string()
                    } else {
                        format!("Удалено модов: {removed}")
                    }
                ),
                false,
            );
        }
        Err(e) => mods_message(app, &format!("Ошибка удаления: {e}"), true),
    }
    paint_mods(app);
}

fn browse_mods(app: &AppHandle) {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel::<Vec<String>>();
    app.dialog().file().add_filter("Моды (.jar)", &["jar"]).pick_files(move |files| {
        let paths = files
            .map(|f| f.into_iter().filter_map(|p| p.into_path().ok()).map(|p| p.to_string_lossy().to_string()).collect())
            .unwrap_or_default();
        let _ = tx.send(paths);
    });
    let app = app.clone();
    spawn(async move {
        let Ok(paths) = rx.recv() else { return };
        if !paths.is_empty() {
            import_paths(&app, paths);
        }
    });
}

// ---- Status / progress / log ------------------------------------------------

fn status(app: &AppHandle, title: &str, desc: &str) {
    script(app, &format!("__dvText('statusTitle', {}); __dvText('statusDescription', {});", s(title), s(desc)));
}

fn progress(app: &AppHandle, stage: &str, pct: f64, k: Option<f64>) {
    script(
        app,
        &format!(
            "__dvProgress({}, {pct}, {});",
            s(stage),
            k.map(|k| format!("{k}")).unwrap_or_else(|| "null".into())
        ),
    );
}

fn log(app: &AppHandle, line: &str, kind: &str) {
    if line.is_empty() {
        return;
    }
    script(app, &format!("__dvShow('progressPanel', true); __dvLog({}, {});", s(line), s(kind)));
}
