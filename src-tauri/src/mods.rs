//! Mods management: list / import / remove jars in the game's `mods` folder,
//! and search/install from CurseForge when an API key is configured.

use crate::util::Res;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

fn mods_dir(root: &Path, mode: &str) -> PathBuf {
    crate::paths::mode_mods_dir(root, mode)
}

fn ensure_can_edit(mode: &str) -> Res<()> {
    if crate::paths::is_protected_mode(mode) && !crate::admin::can_edit_mode_mods(mode) {
        return Err("Управление модами для ЗТ и ВП доступно только с ролью «Администратор» в Dev-лаунчере".into());
    }
    Ok(())
}

fn is_jar(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("jar"))
        .unwrap_or(false)
}

fn entry(p: &Path) -> Value {
    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    json!({
        "name": p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string(),
        "size": size,
    })
}

#[tauri::command]
pub fn list_mods(mode: Option<String>) -> Res<Vec<Value>> {
    let mode = mode.unwrap_or_else(|| "private".into());
    let root = crate::paths::root()?;
    let dir = mods_dir(&root, &mode);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut out: Vec<Value> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| is_jar(p))
        .map(|p| entry(&p))
        .collect();
    out.sort_by(|a, b| {
        a["name"].as_str().unwrap_or("").to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    Ok(out)
}

#[tauri::command]
pub fn mods_dir_path(mode: Option<String>) -> Res<String> {
    let mode = mode.unwrap_or_else(|| "private".into());
    Ok(mods_dir(&crate::paths::root()?, &mode).display().to_string())
}

/// Take file paths (drag-and-drop / file picker) or raw bytes and copy them as
/// jars into the mods folder. Existing files with the same name are replaced.
fn save_one(name: &str, data: Option<Vec<u8>>, path: Option<String>, dir: &Path) -> Res<String> {
    let file_name = path
        .as_deref()
        .map(Path::new)
        .map(|p| p.file_name().and_then(|n| n.to_str()).unwrap_or(""))
        .filter(|n| !n.is_empty())
        .or_else(|| {
            let n = Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or("");
            Some(n).filter(|n| !n.is_empty()).map(|_| n)
        })
        .ok_or("Некорректное имя файла")?
        .to_string();
    if !file_name.to_lowercase().ends_with(".jar") {
        return Err(format!("{file_name}: нужен .jar файл"));
    }
    let dest = dir.join(&file_name);
    match (data, path) {
        (Some(bytes), _) => std::fs::write(&dest, bytes).map_err(|e| e.to_string())?,
        (None, Some(src)) => {
            std::fs::copy(&src, &dest).map_err(|e| e.to_string())?;
        }
        _ => return Err(format!("{file_name}: нет данных")),
    }
    Ok(file_name)
}

#[tauri::command]
pub fn import_mods(paths: Vec<String>, files: Vec<ImportFile>, mode: Option<String>) -> Res<Vec<String>> {
    let mode = mode.unwrap_or_else(|| "private".into());
    ensure_can_edit(&mode)?;
    let root = crate::paths::root()?;
    let dir = mods_dir(&root, &mode);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut saved = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for p in paths {
        match save_one("", None, Some(p), &dir) {
            Ok(n) => saved.push(n),
            Err(e) => errors.push(e),
        }
    }
    for f in files {
        match save_one(&f.name, Some(f.data), None, &dir) {
            Ok(n) => saved.push(n),
            Err(e) => errors.push(e),
        }
    }
    if saved.is_empty() && !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    Ok(saved)
}

/// Import one mod file by absolute path. The webview learns nothing but the name,
/// which avoids sending jar bytes through the IPC (Multi-MB arrays are slow and
/// can trip the size limit). Used by native drag-and-drop from Finder / Explorer.
#[tauri::command]
pub fn import_mod_file(path: String, mode: Option<String>) -> Res<String> {
    let mode = mode.unwrap_or_else(|| "private".into());
    ensure_can_edit(&mode)?;
    let root = crate::paths::root()?;
    let dir = mods_dir(&root, &mode);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let src = Path::new(&path);
    if !src.exists() {
        return Err(format!("Файл не найден: {path}"));
    }
    save_one("", None, Some(path), &dir)
}

#[derive(serde::Deserialize)]
pub struct ImportFile {
    name: String,
    data: Vec<u8>,
}

#[tauri::command]
pub fn remove_mod(name: String, mode: Option<String>) -> Res<()> {
    let mode = mode.unwrap_or_else(|| "private".into());
    ensure_can_edit(&mode)?;
    let root = crate::paths::root()?;
    let file = Path::new(&name)
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Некорректное имя файла")?;
    let p = mods_dir(&root, &mode).join(file);
    std::fs::remove_file(&p).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn remove_all_mods(mode: Option<String>) -> Res<u32> {
    let mode = mode.unwrap_or_else(|| "private".into());
    ensure_can_edit(&mode)?;
    let root = crate::paths::root()?;
    let dir = mods_dir(&root, &mode);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut removed = 0u32;
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if is_jar(&path) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[tauri::command]
pub fn open_mods_folder(mode: Option<String>) -> Res<()> {
    let mode = mode.unwrap_or_else(|| "private".into());
    ensure_can_edit(&mode)?;
    let root = crate::paths::root()?;
    let p = mods_dir(&root, &mode);
    std::fs::create_dir_all(&p).ok();
    let prog = if cfg!(target_os = "windows") { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(prog).arg(&p).spawn();
    Ok(())
}

// ---------------------------------------------------------------- CurseForge

const CF_BASE: &str = "https://api.curseforge.com";

fn cf_key() -> Option<String> {
    let root = crate::paths::root().ok()?;
    let v = crate::util::read_json(&root.join("curseforge.json"))?;
    v["api_key"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[tauri::command]
pub fn set_curseforge_key(key: String) -> Res<()> {
    let root = crate::paths::root()?;
    crate::util::write_json(&root.join("curseforge.json"), &json!({ "api_key": key.trim() }))
}

#[tauri::command]
pub fn curseforge_status() -> Res<bool> {
    Ok(cf_key().is_some())
}

#[tauri::command]
pub async fn curseforge_search(query: String, page: Option<u32>) -> Res<Value> {
    let key = cf_key().ok_or("Ключ CurseForge не указан")?;
    let page = page.unwrap_or(0);
    let client = crate::util::http();
    let resp = client
        .get(format!("{CF_BASE}/v1/mods/search"))
        .header("x-api-key", key)
        .query(&[
            ("gameId", "432"),
            ("classId", "6"), // Minecraft mods
            ("searchFilter", &query),
            ("sortField", "2"),
            ("sortOrder", "desc"),
            ("pageSize", "20"),
            ("index", &page.to_string()),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(body
            .get("error")
            .and_then(|e| e.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("CurseForge: {} {}", status, body["error"].as_str().unwrap_or(""))));
    }
    // classId 6 covers everything; keep actual mods (classId 6) only.
    let raw: Vec<Value> = body["data"].as_array().cloned().unwrap_or_default()
        .into_iter()
        .filter(|m| m["classId"].as_u64() == Some(6))
        .collect();
    let list: Vec<Value> = raw
        .into_iter()
        .map(|m| {
            json!({
                "id": m["id"],
                "slug": m["slug"],
                "name": m["name"],
                "summary": m["summary"],
                "downloads": m["downloadCount"],
                "logo": m["logo"].get("thumbnailUrl").cloned().unwrap_or(Value::Null),
                "url": m["links"]["websiteUrl"],
                "lastUpdate": m["dateModified"],
                "gameVersion": m["latestFilesIndexes"].as_array().and_then(|a| a.last()).and_then(|f| f["gameVersion"].as_str()).unwrap_or(""),
            })
        })
        .collect();
    Ok(json!({ "mods": list, "total": body["pagination"]["totalCount"] }))
}

/// Pick the newest file of a project for the requested MC version + mod loader.
#[tauri::command]
pub async fn curseforge_install(app: AppHandle, mod_id: u64, game_version: String, loader: String, mode: Option<String>) -> Res<String> {
    let mode = mode.unwrap_or_else(|| "private".into());
    ensure_can_edit(&mode)?;
    // CurseForge modLoaderType ids: Forge=1, Fabric=4, Quilt=5.
    let (_loader_kind, mod_loader_type) = match loader.to_lowercase().as_str() {
        "fabric" => ("fabric", "4"),
        "quilt" => ("quilt", "5"),
        _ => ("forge", "1"),
    };
    let key = cf_key().ok_or("Ключ CurseForge не указан")?;
    let client = crate::util::http();
    let resp = client
        .get(format!("{CF_BASE}/v1/mods/{mod_id}/files"))
        .header("x-api-key", key)
        .query(&[("gameVersion", game_version.as_str()), ("modLoaderType", mod_loader_type), ("pageSize", "50")])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    let files = body["data"].as_array().cloned().unwrap_or_default();
    let pick = files
        .iter()
        .filter(|f| f["releaseType"].as_u64() == Some(1))
        .filter(|f| {
            f["gameVersions"]
                .as_array()
                .map(|a| a.iter().any(|g| g.as_str() == Some(game_version.as_str())))
                .unwrap_or(false)
        })
        .max_by_key(|f| f["fileDate"].as_str().map(|s| s.to_string()))
        .or_else(|| files.iter().max_by_key(|f| f["fileDate"].as_str().map(|s| s.to_string())))
        .ok_or("Для этой версии игры файлов не найдено")?
        .clone();
    let url = pick["downloadUrl"].as_str().unwrap_or("");
    if url.is_empty() {
        return Err("Автор запретил прямую загрузку этого файла — скачай в банке CurseForge и перетащи сюда".into());
    }
    let name = pick["fileName"].as_str().unwrap_or("mod.jar").to_string();
    let bytes = match client.get(url).send().await.map_err(|e| e.to_string())? {
        r if r.status().is_success() => r.bytes().await.map_err(|e| e.to_string())?,
        r => {
            return Err(format!(
                "Скачивание CurseForge не удалось (HTTP {}) — автор отключил API-загрузку, скачай файл вручную на curseforge.com",
                r.status()
            ))
        }
    };
    let root = crate::paths::root()?;
    let dir = mods_dir(&root, &mode);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(&name), &bytes).map_err(|e| e.to_string())?;
    let _ = app.emit("mods-changed", json!({}));
    Ok(name)
}
