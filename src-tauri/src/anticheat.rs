//! Anti-cheat module for protected modes (`capture` / ЗТ, `warpolitics` / ВП):
//!   1. Pre-launch integrity check (lockfile signature, mod whitelist/SHA-1,
//!      banned cheat/X-Ray signatures, suspicious JVM env vars).
//!   2. Runtime watchdog while the game process is alive (detects runtime file
//!      tampering in `mods/` or `resourcepacks/`, known injector processes,
//!      logs violations, sends optional Discord webhook alert, and terminates the game).

use crate::admin::{collect_mods, compute_lock_signature, load_config, lock_path, ModpackLock};
use crate::paths::{is_protected_mode, mode_game_dir, mode_mods_dir};
use crate::state::AppState;
use crate::util::{read_json, Res};
use serde_json::json;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager};

const BANNED_NAME_PATTERNS: &[&str] = &[
    "xray",
    "x-ray",
    "wurst",
    "meteor-client",
    "aristois",
    "impact",
    "baritone",
    "freecam",
    "seedcracker",
    "killaura",
    "hitbox",
    "wallhack",
    "esp-mod",
    "cheat",
];

const BANNED_PROCESS_PATTERNS: &[&str] = &[
    "cheatengine",
    "cheat engine",
    "processhacker",
    "x64dbg",
    "x32dbg",
    "frida-server",
];

fn has_banned_keyword(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    BANNED_NAME_PATTERNS.iter().copied().find(|pat| lower.contains(pat))
}

fn check_jvm_env() -> Res<()> {
    for var in ["JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"] {
        if let Ok(val) = std::env::var(var) {
            let lower = val.to_lowercase();
            if lower.contains("-javaagent") || lower.contains("agentlib") {
                return Err(format!(
                    "Обнаружен подозрительный флаг в {var} (запрещено для ЗТ/ВП)"
                ));
            }
        }
    }
    Ok(())
}

fn scan_resourcepacks(game_dir: &Path) -> Res<()> {
    let rp = game_dir.join("resourcepacks");
    if !rp.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(&rp).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(pat) = has_banned_keyword(&name) {
            return Err(format!(
                "Запрещённый ресурспак ({pat}): {name}. Удалите его перед входом в режим."
            ));
        }
    }
    Ok(())
}

fn verify_against_lock(root: &Path, mode: &str, mods_dir: &Path) -> Res<()> {
    let lp = lock_path(root, mode);
    if !lp.exists() {
        return Ok(());
    }
    let val = read_json(&lp).ok_or("Файл целостности сборки повреждён (manifest.lock.json)")?;
    let lock: ModpackLock = serde_json::from_value(val)
        .map_err(|_| "Некорректный формат manifest.lock.json".to_string())?;
    if lock.mode != mode {
        return Err("Манифест целостности не совпадает с выбранным режимом".into());
    }
    let expected_sig = compute_lock_signature(root, mode, &lock.mods);
    if lock.signature != expected_sig {
        return Err("Подпись сборки модов недействительна — возможна подмена файлов".into());
    }

    let current = collect_mods(mods_dir)?;
    let expected_map: HashMap<&str, (&str, u64)> = lock
        .mods
        .iter()
        .map(|m| (m.name.as_str(), (m.sha1.as_str(), m.size)))
        .collect();

    for m in &current {
        match expected_map.get(m.name.as_str()) {
            None => {
                return Err(format!(
                    "Обнаружен неразрешённый мод в защищённом режиме: {}",
                    m.name
                ));
            }
            Some((sha, size)) => {
                if m.sha1 != *sha || m.size != *size {
                    return Err(format!(
                        "Файл мода изменён или повреждён: {}",
                        m.name
                    ));
                }
            }
        }
    }

    let current_names: std::collections::HashSet<&str> =
        current.iter().map(|m| m.name.as_str()).collect();
    for m in &lock.mods {
        if !current_names.contains(m.name.as_str()) {
            return Err(format!(
                "Отсутствует обязательный мод режима: {}",
                m.name
            ));
        }
    }

    Ok(())
}

/// Runs before launching Minecraft. Enforces strict integrity for `capture` and `warpolitics`.
pub fn pre_launch_check(root: &Path, mode: &str) -> Res<()> {
    if !is_protected_mode(mode) {
        return Ok(());
    }

    check_jvm_env()?;

    let gdir = mode_game_dir(root, mode);
    let mdir = mode_mods_dir(root, mode);
    std::fs::create_dir_all(&mdir).map_err(|e| e.to_string())?;

    for m in collect_mods(&mdir)? {
        if let Some(pat) = has_banned_keyword(&m.name) {
            return Err(format!(
                "Античит: обнаружен запрещённый мод ({pat}) — {}",
                m.name
            ));
        }
    }

    scan_resourcepacks(&gdir)?;
    verify_against_lock(root, mode, &mdir)?;

    Ok(())
}

fn check_suspicious_processes() -> Option<String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let out = std::process::Command::new("ps")
        .args(["-eo", "comm="])
        .output()
        .ok()?;
    #[cfg(target_os = "windows")]
    let out = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .output()
        .ok()?;

    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    for pat in BANNED_PROCESS_PATTERNS {
        if text.contains(pat) {
            return Some((*pat).to_string());
        }
    }
    None
}

fn log_violation(root: &Path, mode: &str, nick: &str, reason: &str) {
    let dir = crate::paths::logs_dir(root);
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("anticheat.log");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "[{ts}] mode={mode} nick={nick} violation={reason}");
    }
}

async fn send_webhook_alert(root: &Path, mode: &str, nick: &str, reason: &str) {
    let cfg = load_config(root);
    let url = cfg.anticheat_webhook_url.trim().to_string();
    if url.is_empty() {
        return;
    }
    let payload = json!({
        "content": format!("🛡 **Античит Движуха Kraft**\nИгрок: `{nick}`\nРежим: `{mode}`\nНарушение: {reason}")
    });
    let _ = crate::util::http().post(&url).json(&payload).send().await;
}

/// Starts a background watchdog for protected modes while the game is running.
pub fn start_watchdog(app: AppHandle, root: std::path::PathBuf, mode: String, pid: u32, nick: String) {
    if !is_protected_mode(&mode) {
        return;
    }
    let mdir = mode_mods_dir(&root, &mode);
    let gdir = mode_game_dir(&root, &mode);
    let baseline: HashMap<String, (String, u64)> = collect_mods(&mdir)
        .unwrap_or_default()
        .into_iter()
        .map(|m| (m.name, (m.sha1, m.size)))
        .collect();

    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;

            // Stop watching once the game exits or another instance replaces it.
            let still_running = {
                let st = app.state::<AppState>();
                let mut cur = st.current.lock().unwrap();
                match cur.as_mut() {
                    Some(c) if c.id() == Some(pid) => matches!(c.try_wait(), Ok(None)),
                    _ => false,
                }
            };
            if !still_running {
                return;
            }

            let mut violation: Option<String> = None;

            if let Ok(now_mods) = collect_mods(&mdir) {
                if now_mods.len() != baseline.len() {
                    violation = Some("Изменено количество файлов в папке mods во время игры".into());
                } else {
                    for m in now_mods {
                        match baseline.get(&m.name) {
                            None => {
                                violation = Some(format!("Добавлен сторонний мод во время игры: {}", m.name));
                                break;
                            }
                            Some((sha, size)) if *sha != m.sha1 || *size != m.size => {
                                violation = Some(format!("Модифицирован файл мода во время игры: {}", m.name));
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            if violation.is_none() {
                if let Err(e) = scan_resourcepacks(&gdir) {
                    violation = Some(e);
                }
            }

            if violation.is_none() {
                if let Some(proc_name) = check_suspicious_processes() {
                    violation = Some(format!("Обнаружен запрещённый процесс: {proc_name}"));
                }
            }

            if let Some(reason) = violation {
                log_violation(&root, &mode, &nick, &reason);
                {
                    let st = app.state::<AppState>();
                    let mut cur = st.current.lock().unwrap();
                    if let Some(c) = cur.as_mut() {
                        if c.id() == Some(pid) {
                            let _ = c.start_kill();
                            *cur = None;
                        }
                    }
                }
                let _ = app.emit(
                    "anticheat-violation",
                    json!({ "pid": pid, "mode": mode, "reason": reason }),
                );
                send_webhook_alert(&root, &mode, &nick, &reason).await;
                return;
            }
        }
    });
}
