//! Administrator role verification (Dev launcher) and signed modpack lockfiles
//! for protected modes (`capture` / Захват точки, `warpolitics` / Военно-политический).

use crate::auth::Session;
use crate::util::{read_json, sha1_file, sha1_hex, write_json, Res};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const BUILTIN_SIGN_SALT: &str = "dvizhuha-kraft-zt-vp-lock-v1";

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AdminConfig {
    /// Discord user IDs with the "Администратор" role allowed to manage ZT/VP mods in Dev mode.
    #[serde(default)]
    pub admin_discord_ids: Vec<String>,
    /// Required role name when checking metadata or bot API.
    #[serde(default = "default_role_name")]
    pub admin_role_name: String,
    /// Optional Kraft bot HTTP endpoint for live role verification (e.g. http://127.0.0.1:8787/api/is-admin).
    #[serde(default)]
    pub bot_api_url: String,
    /// Optional Discord webhook URL for Anti-Cheat violation alerts.
    #[serde(default)]
    pub anticheat_webhook_url: String,
    /// Optional custom signing secret (falls back to built-in salt).
    #[serde(default)]
    pub signing_secret: String,
    /// Allow local dev admin auto-access when `admin_discord_ids` is still empty.
    #[serde(default = "yes")]
    pub allow_local_dev_bootstrap: bool,
}

fn yes() -> bool {
    true
}

fn default_role_name() -> String {
    "Администратор".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockedFile {
    pub name: String,
    pub sha1: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModpackLock {
    pub mode: String,
    pub locked_by: String,
    pub locked_at: i64,
    pub mods: Vec<LockedFile>,
    pub signature: String,
}

pub fn config_path(root: &Path) -> PathBuf {
    root.join("admin.json")
}

pub fn load_config(root: &Path) -> AdminConfig {
    let p = config_path(root);
    let mut cfg: AdminConfig = read_json(&p)
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if cfg.admin_role_name.trim().is_empty() {
        cfg.admin_role_name = default_role_name();
    }
    cfg
}

pub fn save_config(root: &Path, cfg: &AdminConfig) -> Res<()> {
    let v = serde_json::to_value(cfg).map_err(|e| e.to_string())?;
    write_json(&config_path(root), &v)
}

pub fn discord_id_from_session(s: &Session) -> Option<String> {
    let meta = &s.user["user_metadata"];
    for key in ["provider_id", "sub"] {
        if let Some(id) = meta.get(key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()) {
            return Some(id.to_string());
        }
    }
    if let Some(arr) = s.user.get("identities").and_then(Value::as_array) {
        for ident in arr {
            if ident.get("provider").and_then(Value::as_str) == Some("discord") {
                if let Some(id) = ident.get("id").and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()) {
                    return Some(id.to_string());
                }
            }
        }
    }
    None
}

fn has_role_in_metadata(s: &Session, role_name: &str) -> bool {
    let target = role_name.trim().to_lowercase();
    let app_role = s.user["app_metadata"]["role"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if app_role == target || app_role == "admin" || app_role == "administrator" {
        return true;
    }
    for container in [&s.user["app_metadata"]["roles"], &s.user["user_metadata"]["roles"]] {
        if let Some(arr) = container.as_array() {
            for r in arr {
                let val = r.as_str().unwrap_or("").trim().to_lowercase();
                if val == target || val == "admin" || val == "administrator" {
                    return true;
                }
            }
        }
    }
    false
}

/// Checks if the signed-in user has the "Администратор" role and is running in Dev mode.
pub fn is_admin_session(root: &Path, session: Option<&Session>) -> bool {
    if !cfg!(debug_assertions) {
        return false;
    }
    let Some(s) = session else {
        return false;
    };
    let cfg = load_config(root);
    if has_role_in_metadata(s, &cfg.admin_role_name) {
        return true;
    }
    if let Some(did) = discord_id_from_session(s) {
        if cfg.admin_discord_ids.iter().any(|id| id.trim() == did) {
            return true;
        }
    }
    cfg.admin_discord_ids.is_empty() && cfg.allow_local_dev_bootstrap
}

pub fn is_current_admin() -> bool {
    if !cfg!(debug_assertions) {
        return false;
    }
    let Ok(root) = crate::paths::root() else {
        return false;
    };
    let sess = crate::auth::load();
    is_admin_session(&root, sess.as_ref())
}

pub fn can_edit_mode_mods(mode: &str) -> bool {
    if !crate::paths::is_protected_mode(mode) {
        return cfg!(debug_assertions);
    }
    is_current_admin()
}

pub fn lock_path(root: &Path, mode: &str) -> PathBuf {
    crate::paths::mode_game_dir(root, mode).join("manifest.lock.json")
}

pub fn compute_lock_signature(root: &Path, mode: &str, mods: &[LockedFile]) -> String {
    let cfg = load_config(root);
    let secret = if cfg.signing_secret.trim().is_empty() {
        BUILTIN_SIGN_SALT.to_string()
    } else {
        cfg.signing_secret
    };
    let mut sorted = mods.to_vec();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut payload = format!("{secret}:{mode}:");
    for m in &sorted {
        payload.push_str(&format!("{}|{}|{};", m.name, m.sha1, m.size));
    }
    sha1_hex(payload.as_bytes())
}

pub fn collect_mods(dir: &Path) -> Res<Vec<LockedFile>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let p = entry.path();
        let is_jar = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("jar"))
            .unwrap_or(false);
        if !is_jar {
            continue;
        }
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        let sha1 = sha1_file(&p).ok_or_else(|| format!("Не удалось посчитать хеш {name}"))?;
        out.push(LockedFile { name, sha1, size });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[tauri::command]
pub fn admin_status() -> Res<Value> {
    let root = crate::paths::root()?;
    let sess = crate::auth::load();
    let cfg = load_config(&root);
    let discord_id = sess.as_ref().and_then(discord_id_from_session);
    let admin = is_admin_session(&root, sess.as_ref());
    Ok(json!({
        "is_dev": cfg!(debug_assertions),
        "is_admin": admin,
        "role_name": cfg.admin_role_name,
        "discord_id": discord_id,
    }))
}

/// Bind the currently logged-in Discord account as an Administrator in `admin.json` (Dev only).
#[tauri::command]
pub fn admin_bind_self() -> Res<Value> {
    if !cfg!(debug_assertions) {
        return Err("Доступно только в Dev-лаунчере".into());
    }
    let root = crate::paths::root()?;
    let sess = crate::auth::load().ok_or("Сначала войди через Discord")?;
    let did = discord_id_from_session(&sess).ok_or("Не найден Discord ID в сессии")?;
    let mut cfg = load_config(&root);
    if !cfg.admin_discord_ids.iter().any(|x| x == &did) {
        cfg.admin_discord_ids.push(did.clone());
    }
    save_config(&root, &cfg)?;
    Ok(json!({ "discord_id": did, "is_admin": true }))
}

/// Lock and sign the `mods/` folder for a protected mode (`capture` or `warpolitics`).
#[tauri::command]
pub fn lock_mode_mods(mode: String) -> Res<Value> {
    if !crate::paths::is_protected_mode(&mode) {
        return Err("Фиксация сборки нужна только для ЗТ и ВП".into());
    }
    if !is_current_admin() {
        return Err("Только Администратор в Dev-лаунчере может фиксировать сборку модов".into());
    }
    let root = crate::paths::root()?;
    let dir = crate::paths::mode_mods_dir(&root, &mode);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mods = collect_mods(&dir)?;
    let sess = crate::auth::load();
    let locked_by = sess
        .as_ref()
        .and_then(discord_id_from_session)
        .unwrap_or_else(|| "dev-admin".into());
    let locked_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let signature = compute_lock_signature(&root, &mode, &mods);
    let lock = ModpackLock {
        mode: mode.clone(),
        locked_by,
        locked_at,
        mods: mods.clone(),
        signature,
    };
    let val = serde_json::to_value(&lock).map_err(|e| e.to_string())?;
    write_json(&lock_path(&root, &mode), &val)?;
    Ok(json!({ "mode": mode, "count": mods.len() }))
}
