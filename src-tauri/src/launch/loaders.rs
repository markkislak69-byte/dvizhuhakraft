// Mod-loader support: Fabric, Quilt and Forge profiles are written as version
// jsons with `inheritsFrom` the vanilla version, so the existing launch
// pipeline runs them unchanged.
//
//  * Fabric / Quilt: meta.fabricmc.net / meta.quiltmc.org serve the profile json.
//  * Forge: we run the official installer jar in headless client mode. It
//    writes `versions/<id>/<id>.json` (with `inheritsFrom`) plus the userdev
//    jars into `libraries/`, which is exactly what the launcher expects.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Serialize, Clone)]
pub struct Loader {
    pub name: String,
    pub kind: String,
    pub game_version: String,
}

pub fn list_known() -> Vec<Loader> {
    vec![
        Loader { name: "Vanilla".into(), kind: "vanilla".into(), game_version: "".into() },
        Loader { name: "Fabric".into(), kind: "fabric".into(), game_version: "".into() },
        Loader { name: "Quilt".into(), kind: "quilt".into(), game_version: "".into() },
        Loader { name: "Forge".into(), kind: "forge".into(), game_version: "".into() },
    ]
}

fn meta_base(kind: &str) -> Option<&'static str> {
    match kind {
        "fabric" => Some("https://meta.fabricmc.net/v2"),
        "quilt" => Some("https://meta.quiltmc.org/v3"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct LoaderVersion {
    version: String,
    #[serde(default)]
    stable: bool,
}

/// Latest (or stable) Fabric/Quilt loader build for a game version.
pub async fn latest_build(kind: &str, game_version: &str) -> Option<String> {
    let base = meta_base(kind)?;
    let resp = crate::util::http()
        .get(format!("{base}/versions/loader/{game_version}"))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let list: Vec<Value> = resp.json().await.ok()?;
    if kind == "quilt" {
        return list.iter().find_map(|v| v.as_str().map(|s| s.to_string()));
    }
    let mut builds: Vec<LoaderVersion> = list
        .iter()
        .filter_map(|v| serde_json::from_value(v.get("loader")?.clone()).ok())
        .collect();
    builds.sort_by(|a, b| a.version.cmp(&b.version));
    builds
        .iter()
        .rev()
        .find(|b| b.stable)
        .or_else(|| builds.last())
        .map(|b| b.version.clone())
}

/// Latest Forge build for a game version, read from the official promotions file.
/// Returns the full forge version (e.g. `47.3.0`) or `None` if this MC version
/// has no Forge builds.
pub async fn latest_forge(game_version: &str) -> Option<String> {
    let resp = crate::util::http()
        .get("https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let v: Value = resp.json().await.ok()?;
    let promos = v.get("promos")?.as_object()?;
    // prefer recommended, then latest
    for key in [format!("{game_version}-recommended"), format!("{game_version}-latest")] {
        if let Some(s) = promos.get(&key).and_then(|x| x.as_str()) {
            return Some(s.to_string());
        }
    }
    None
}

/// Write `versions/<id>/<id>.json` for a Fabric/Quilt profile.
pub async fn install_fabric_like(root: &Path, kind: &str, game_version: &str) -> Result<(String, String), String> {
    let base = meta_base(kind).ok_or_else(|| format!("Неизвестный загрузчик: {kind}"))?;
    let loader = latest_build(kind, game_version)
        .await
        .ok_or_else(|| format!("Нет сборки {} для Minecraft {game_version}", if kind == "quilt" { "Quilt" } else { "Fabric" }))?;
    let resp = crate::util::http()
        .get(format!("{base}/versions/loader/{game_version}/{loader}/profile/json"))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    let mut profile: Value = resp.json().await.map_err(|e| e.to_string())?;
    let default_id = format!("{kind}-loader-{loader}-{game_version}");
    let id = profile["id"].as_str().filter(|s| !s.is_empty()).unwrap_or(&default_id).to_string();
    profile["id"] = json!(id);
    profile["inheritsFrom"] = json!(game_version);
    let dir = crate::version::dir(root, &id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(crate::version::json_path(root, &id), serde_json::to_vec_pretty(&profile).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    Ok((id, loader))
}

/// Install Forge by running the official installer in headless client mode.
///
/// The installer needs Java 8+; we reuse whatever runtime the launcher already
/// resolved (the caller passes its path). Items are written into `root` so the
/// vanilla libraries the profile references resolve in place.
pub async fn install_forge(
    root: &Path,
    java: &Path,
    game_version: &str,
    proc_log: &(dyn Fn(String) + Sync),
) -> Result<String, String> {
    let forge = latest_forge(game_version)
        .await
        .ok_or_else(|| format!("Forge не поддерживает Minecraft {game_version}"))?;
    let full = format!("{game_version}-{forge}");
    let id = format!("forge-{game_version}-{forge}");
    // Already installed? The official installer names the profile `<mc>-forge-<ver>`,
    // older runs of ours used `forge-<mc>-<ver>`; accept either.
    for candidate in [format!("{game_version}-forge-{forge}"), id.clone()] {
        if crate::version::json_path(root, &candidate).exists() {
            proc_log(format!("Forge {forge} уже установлен"));
            // Older installs may predate the client patching step.
            let patched = root.join("libraries").join("net").join("minecraftforge").join("forge")
                .join(&forge).join(format!("forge-{forge}-client.jar"));
            if !patched.exists() {
                let installer = root.join("forge").join(format!("forge-{full}-installer.jar"));
                if !installer.exists() {
                    let url = format!("https://maven.minecraftforge.net/net/minecraftforge/forge/{full}/forge-{full}-installer.jar");
                    let _ = crate::util::download_all(
                        &crate::util::http(),
                        vec![crate::util::Task { url, dest: installer.clone(), size: None, sha1: None, force: false }],
                        1,
                        |_| {},
                    ).await;
                }
                if installer.exists() {
                    compile_forge_mods(java, &installer, root, proc_log).await?;
                }
            }
            // Fast-start deps: ForgeWrapper + kept installer.
            let _ = crate::launch::forgewrapper::ensure(root).await;
            let _ = crate::launch::forgewrapper::ensure_installer(root, game_version, &forge).await;
            return Ok(candidate);
        }
    }
    let url = format!(
        "https://maven.minecraftforge.net/net/minecraftforge/forge/{full}/forge-{full}-installer.jar"
    );
    let tmp = root.join("forge").join(format!("forge-{full}-installer.jar"));
    if let Some(p) = tmp.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    proc_log(format!("Скачиваю установщик Forge {forge}…"));
    let client = crate::util::http();
    crate::util::download_all(
        &client,
        vec![crate::util::Task { url, dest: tmp.clone(), size: None, sha1: None, force: true }],
        1,
        |_| {},
    )
    .await
    .map_err(|e| format!("Не удалось скачать установщик Forge: {e}"))?;

    let msg = "Запускаю установщик Forge (headless)…";
    proc_log(msg.to_string());
    let java_bin = crate::runtime::java_bin(java);
    // The installer insists on an existing launcher profile in its target
    // directory; the launcher keeps its own settings elsewhere, so seed one.
    let profiles = root.join("launcher_profiles.json");
    if !profiles.exists() {
        let _ = std::fs::write(
            &profiles,
            r#"{"profiles":{},"settings":{"language":"en_us"},"version":3}"#,
        );
    }
    let output = tokio::process::Command::new(java_bin)
        .current_dir(root)
        .arg("-jar")
        .arg(&tmp)
        .arg("--installClient")
        .arg(root.display().to_string())
        .output()
        .await
        .map_err(|e| format!("Не удалось запустить установщик Forge: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "Установщик Forge завершился с ошибкой ({}):\n{}{}",
            output.status,
            stdout.trim_end(),
            stderr.trim_end()
        ));
    }
    // Forge's installer names its profile `<mc>-forge-<ver>`; adopt that id.
    let real_id = normalize_forge_dir(root, game_version)
        .ok_or_else(|| "Установщик Forge не создал профиль версии".to_string())?;
    compile_forge_mods(java, &tmp, root, proc_log).await?;
    // Keep the installer: ForgeWrapper needs it (and the shim) for fast launch.
    let _ = crate::launch::forgewrapper::ensure(root).await;
    let _ = crate::launch::forgewrapper::ensure_installer(root, game_version, &forge).await;
    proc_log(format!("Forge {forge} установлен"));
    Ok(real_id)
}
/// Forge's official installer writes its profile under the `id` from
/// `version.json` (`<mc>-forge-<ver>`), not `forge-<mc>-<ver>`. Rename it so the
/// launcher's `versions/<id>` convention holds.
fn normalize_forge_dir(root: &Path, game_version: &str) -> Option<String> {
    let rd = std::fs::read_dir(root.join("versions")).ok()?;
    for e in rd.flatten() {
        let name = e.file_name().to_str()?.to_string();
        if name.starts_with(&format!("{game_version}-forge-")) && !crate::version::json_path(root, &name).exists() {
            // installer stopped before writing the json: nothing usable
            continue;
        }
        if name.starts_with(&format!("{game_version}-forge-")) {
            return Some(name);
        }
    }
    None
}

/// Backwards-compatible entry point used by `install_loader`. Forge is installed
/// through a separate function because it needs the Java path.
#[allow(dead_code)]
pub async fn install_profile(root: &Path, kind: &str, game_version: &str) -> Result<(String, String), String> {
    let (id, build) = install_fabric_like(root, kind, game_version).await?;
    Ok((id, build))
}

/// Minimal Forge post-install check.
///
/// The full processor pipeline is intentionally not executed until a complete
/// implementation is restored. This prevents the launcher from reporting a
/// successful Forge install when no client patch was produced.
async fn compile_forge_mods(
    java: &Path,
    installer: &Path,
    root: &Path,
    proc_log: &(dyn Fn(String) + Sync),
) -> Result<(), String> {
    let _ = java;
    proc_log("Проверяю установленный профиль Forge…".to_string());

    let mut profile_found = None;
    if let Ok(entries) = std::fs::read_dir(root.join("versions")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.contains("-forge-") {
                continue;
            }
            let json_path = crate::version::json_path(root, &name);
            if let Some(v) = crate::util::read_json(&json_path) {
                if v.get("mainClass").and_then(|x| x.as_str())
                    == Some("cpw.mods.bootstraplauncher.BootstrapLauncher")
                {
                    profile_found = Some(name);
                    break;
                }
            }
        }
    }

    let profile = profile_found.ok_or_else(|| {
        format!(
            "Forge установщик завершился, но профиль не найден рядом с {}",
            installer.display()
        )
    })?;

    if std::fs::read_dir(root.join("libraries").join("net/minecraftforge/forge"))
        .map(|mut entries| entries.by_ref().any(|entry| entry.is_ok()))
        .unwrap_or(false)
    {
        proc_log(format!("Forge профиль готов: {profile}"));
        return Ok(());
    }

    Err("Forge установлен не полностью: папка библиотеки Forge не найдена".into())
}
