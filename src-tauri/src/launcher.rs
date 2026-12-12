use crate::state::{AppState, Settings};
use crate::util::Res;
use crate::manifest::Channel;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State};

pub fn log(app: &AppHandle, msg: &str) {
    let _ = app.emit("launcher-log", json!({ "message": msg }));
}

fn progress(app: &AppHandle, p: crate::util::Progress) {
    let _ = app.emit(
        "launcher-progress",
        json!({ "stage": p.stage, "done": p.done, "total": p.total }),
    );
}

#[tauri::command]
pub async fn get_versions(refresh: Option<bool>, snapshots: Option<bool>) -> Res<crate::manifest::VersionsList> {
    let root = crate::paths::root()?;
    let ch = if snapshots.unwrap_or(false) { Channel::Snapshot } else { Channel::Release };
    crate::manifest::load(&root, ch, refresh.unwrap_or(false)).await
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Res<Settings> {
    let _ = state;
    Ok(AppState::load_settings(&crate::paths::root()?))
}

#[tauri::command]
pub async fn set_settings(settings: Settings) -> Res<Settings> {
    let root = crate::paths::root()?;
    let s = settings.fixed();
    AppState::save_settings(&root, &s)?;
    Ok(s)
}

#[tauri::command]
pub fn system_info() -> Res<serde_json::Value> {
    Ok(json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "user": std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default(),
        "total_ram_mb": total_ram_mb(),
        "data_dir": crate::paths::root().map(|p| p.display().to_string()).unwrap_or_default(),
    }))
}

fn total_ram_mb() -> u64 {
    #[cfg(target_os = "macos")]
    {
        if let Ok(o) = std::process::Command::new("sysctl").args(["-n", "hw.memsize"]).output() {
            if let Ok(n) = String::from_utf8(o.stdout).unwrap_or_default().trim().parse::<u64>() {
                return n / 1024 / 1024;
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(o) = std::process::Command::new("wmic").args(["ComputerSystem", "get", "TotalPhysicalMemory"]).output() {
            if let Some(n) = String::from_utf8_lossy(&o.stdout).split_whitespace().filter_map(|s| s.parse::<u64>().ok()).next() {
                return n / 1024 / 1024;
            }
        }
    }
    8192
}

/// Ensure a version is fully installed. Emits progress/log events.
pub async fn install(app: &AppHandle, data: &std::path::Path, version: &str) -> Res<()> {
    // Everything the game needs (versions/libraries/assets) lives in `game/`,
    // which is also the working directory Minecraft runs from.
    let root = &crate::paths::game_dir(data);
    log(app, &format!("Получаю список версий… ({})", root.display()));
    let list = crate::manifest::load(root, Channel::Both, false).await?;
    let row = list
        .versions
        .iter()
        .find(|v| v.id == version)
        .cloned()
        .ok_or_else(|| format!("Версия {version} не найдена"))?;

    log(app, &format!("Загружаю описание версии {version}…"));
    crate::version::fetch_remote(root, &row.url, version).await?;
    log(app, &format!("  → {}", crate::version::json_path(root, version).display()));
    let ch = crate::version::chain(root, version)?;
    let resolved = crate::version::resolve(&ch);
    log(app, &format!("Библиотек: {}", resolved.maven_files.len()));

    // Java major from the runtime component the version asks for
    let major = java_major(&ch);
    log(app, &format!("Java {major}: проверяю…"));
    let (_java, jdesc) = crate::runtime::ensure(root, major, |p| progress(app, p)).await?;
    log(app, &format!("Java: {jdesc} → {}", _java.display()));

    // client jar
    if let Some(t) = crate::version::client_jar_task(root, version, &ch) {
        let client = crate::util::http();
        crate::util::download_all(&client, vec![t], 1, |p| progress(app, p)).await?;
        log(app, &format!("Клиентский jar готов → {}", crate::version::dir(root, version).join(format!("{version}.jar")).display()));
    }

    // libraries
    let client = crate::util::http();
    let libdir = root.join("libraries");
    let tasks: Vec<crate::util::Task> = resolved
        .maven_files
        .iter()
        .map(|(path, url)| crate::util::Task {
            url: url.clone(),
            dest: libdir.join(path),
            size: None,
            sha1: None,
            force: false,
        })
        .collect();
    log(app, &format!("Скачиваю библиотеки ({}) → {}", tasks.len(), libdir.display()));
    crate::util::download_all(&client, tasks, 12, |p| progress(app, p)).await?;

    // assets
    if let Some((id, url)) = crate::version::asset_index(&ch) {
        let v = crate::assets::ensure_index(root, &id, &url).await?;
        let idx = crate::assets::parse(&id, &v);
        log(app, &format!("Ресурсы: {} объектов → {}", idx.objects.len(), root.join("assets").display()));
        crate::assets::ensure_all(root, &idx, |p| progress(app, p)).await?;
        if needs_virtual(root, &id) {
            crate::assets::virtual_dir(root, &idx)?;
        }
        log(app, "Ресурсы готовы");
    }

    // natives
    crate::assets::extract_natives(root, version, &ch, &resolved)?;
    log(app, &format!("Нативные библиотеки распакованы → {}", root.join("versions").join(version).join("natives").display()));
    // mods folder for the player
    let _ = std::fs::create_dir_all(root.join("mods"));
    Ok(())
}

fn needs_virtual(root: &std::path::Path, id: &str) -> bool {
    // legacy_ prefixes and pre-1.7.3 indexes use the virtual dir
    let legacy = id.starts_with("legacy") || id.starts_with("pre-1.7") || id == "1.6" || id == "1.5";
    legacy && root.join("assets").join("indexes").join(format!("{id}.json")).exists()
}

pub fn java_major(ch: &[crate::version::VersionJson]) -> u32 {
    for v in ch {
        if let Some(c) = v.v.get("javaVersion").and_then(|j| j.get("majorVersion")).and_then(|x| x.as_u64()) {
            return c as u32;
        }
        if let Some(s) = v.v.get("javaVersion").and_then(|j| j.get("component")).and_then(|x| x.as_str()) {
            if s.contains("jre-legacy") {
                return 8;
            }
            if s.contains("alpha") {
                return 16;
            }
        }
    }
    // old versions default to Java 8
    8
}

/// Install a version without a loader (vanilla path for the play button).
#[tauri::command]
pub async fn prepare_version(app: AppHandle, version: String) -> Res<String> {
    let data = crate::paths::root()?;
    install(&app, &data, &version).await?;
    Ok(version)
}

/// Does a Forge/NeoForge profile for `version` already exist on disk?
#[tauri::command]
pub fn loader_installed(version: String, loader: String) -> Res<Option<String>> {
    let root = crate::paths::game_dir(&crate::paths::root()?);
    let kind = loader.to_lowercase();
    let dir = root.join("versions");
    let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(None) };
    let vdir = crate::version::dir(&root, &version);
    let mut candidates: Vec<String> = rd.flatten().filter_map(|e| e.file_name().to_str().map(|s| s.to_string())).collect();
    candidates.sort();
    for name in candidates {
        let ok = match kind.as_str() {
            // Fabric/Quilt ids look like `fabric-loader-0.15.11-1.20.1`
            "fabric" | "quilt" => name.starts_with(&format!("{kind}-loader-")) && name.ends_with(&format!("-{version}")),
            "forge" => name == version || name.starts_with(&format!("{version}-forge-")) || name.starts_with(&format!("forge-{version}-")),
            "neoforge" => name.starts_with("neoforge-"),
            _ => false,
        };
        if ok {
            let json_path = crate::version::json_path(&root, &name);
            if json_path.exists() {
                if let Some(v) = crate::util::read_json(&json_path) {
                    let main_class = v.get("mainClass").and_then(|x| x.as_str()).unwrap_or("");
                    if kind.as_str() == "forge"
                        && (main_class == "cpw.mods.bootstraplauncher.BootstrapLauncher"
                            || v.get("inheritsFrom").and_then(|x| x.as_str()) == Some(version.as_str()))
                    {
                        return Ok(Some(name));
                    }
                    if kind.as_str() != "forge" {
                        return Ok(Some(name));
                    }
                }
            }
        }
    }
    let _ = vdir;
    Ok(None)
}

/// Create `versions/<loader>-<mc>` for Fabric/Quilt/Forge so the selected
/// version can run mods. Returns the new version id (vanilla returns the input
/// unchanged).
#[tauri::command]
pub async fn install_loader(app: AppHandle, version: String, loader: String) -> Res<String> {
    let data = crate::paths::root()?;
    let root = crate::paths::game_dir(&data);
    // Vanilla needs nothing beyond the normal install. Loaders need the base
    // version installed first because their profile `inheritsFrom` it.
    let kind = loader.to_lowercase();
    let pretty = match kind.as_str() {
        "fabric" => "Fabric",
        "quilt" => "Quilt",
        "forge" => "Forge",
        _ => "Vanilla",
    };
    log(&app, &format!("Подготавливаю Minecraft {version}…"));
    install(&app, &data, &version).await?;
    match kind.as_str() {
        "fabric" | "quilt" => {
            log(&app, &format!("Ставлю {pretty} для {version}…"));
            let (id, build) = crate::launch::loaders::install_fabric_like(&root, &kind, &version).await?;
            log(&app, &format!("Загрузчик {pretty} {build} готов: {id}"));
            Ok(id)
        }
        "forge" => {
            let major = {
                let ch = crate::version::chain(&root, &version)?;
                java_major(&ch)
            };
            // The Forge installer is a Java program of its own; give it a modern
            // runtime (the game itself is started later with its own Java).
            let (java, _) = crate::runtime::ensure(&root, major.max(17), |_| {}).await?;
            log(&app, &format!("Ставлю Forge для {version} (Java {})…", major.max(17)));
            let app2 = app.clone();
            let id = crate::launch::loaders::install_forge(&root, &java, &version, &|m: String| log(&app2, &m)).await?;
            log(&app, &format!("Загрузчик Forge готов: {id}"));
            Ok(id)
        }
        _ => Ok(version),
    }
}

#[tauri::command]
pub async fn launch(app: AppHandle, state: State<'_, AppState>, version: String, memory: Option<u32>, username: Option<String>, mode: Option<String>) -> Res<()> {
    {
        let mut cur = state.current.lock().unwrap();
        if let Some(c) = cur.as_mut() {
            if let Ok(None) = c.try_wait() {
                return Err("Игра уже запущена".into());
            }
            *cur = None;
        }
    }
    if *state.busy.lock().unwrap() {
        return Err("Установка уже идёт".into());
    }
    let data = crate::paths::root()?;
    let game = crate::paths::game_dir(&data);
    let mode = mode.unwrap_or_else(|| "capture".into());
    let mut cfg: Settings = AppState::load_settings(&data);
    *state.busy.lock().unwrap() = true;
    let result = run(&app, &data, &game, &mut cfg, &version, memory, username, &mode).await;
    if result.is_ok() {
        cfg.version = version;
        let _ = AppState::save_settings(&data, &cfg);
    }
    *state.busy.lock().unwrap() = false;
    result
}

async fn run(app: &AppHandle, data_root: &std::path::Path, root: &std::path::Path, cfg: &mut Settings, version: &str, memory: Option<u32>, username: Option<String>, mode: &str) -> Res<()> {
    crate::anticheat::pre_launch_check(data_root, mode)?;
    // `install_loader` already prepared the version; reinstalling here would
    // re-verify every asset on every launch.
    let ch = crate::version::chain(root, version)?;
    let resolved = crate::version::resolve(&ch);
    let major = java_major(&ch);
    // Fast Forge start needs the shim + a kept installer; fetch them on demand so
    // an already-installed Forge works without a reinstall.
    if cfg.fast_launch {
        let gv = crate::version::root_version(&ch).id.clone();
        if let Some(fv) = crate::launch::forgewrapper::forge_version(version, &gv) {
            let _ = crate::launch::forgewrapper::ensure(root).await;
            let _ = crate::launch::forgewrapper::ensure_installer(root, &gv, &fv).await;
        }
    }
    let (java, _) = crate::runtime::ensure(root, major, |_| {}).await?;
    crate::assets::extract_natives(root, version, &ch, &resolved)?;

    // Signed-in Microsoft account wins; otherwise the game runs offline.
    let account = crate::launch::microsoft::ensure_fresh(crate::util::http(), root.to_path_buf()).await?;
    let (uuid, name) = match &account {
        Some(a) => (a.uuid.clone(), a.name.clone()),
        None => crate::launch::login::offline(&username.unwrap_or_else(|| cfg.username.clone())),
    };
    let mode_dir = crate::paths::mode_game_dir(data_root, mode);
    std::fs::create_dir_all(mode_dir.join("mods")).ok();
    let spec = crate::launch::LaunchSpec {
        id: version.to_string(),
        java,
        memory_mb: memory.unwrap_or(cfg.ram_mb).max(1024),
        width: cfg.width,
        height: cfg.height,
        username: name.clone(),
        uuid: uuid.clone(),
        account,
        language: cfg.language.clone(),
        fast_launch: cfg.fast_launch,
        game_dir: Some(mode_dir),
    };
    let built = crate::launch::build(root, &spec)?;
    std::fs::create_dir_all(&built.cwd).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(root.join("logs")).ok();
    let options_path = built.cwd.join("options.txt");
    let mut options = std::fs::read_to_string(&options_path).unwrap_or_default();
    options = options
        .lines()
        .filter(|line| !line.starts_with("guiScale:") && !line.starts_with("fullscreen:"))
        .collect::<Vec<_>>()
        .join("\n");
    options.push_str(&format!(
        "\n guiScale:{}\nfullscreen:{}\n",
        cfg.ui_scale.max(1).min(4),
        cfg.fullscreen
    ).replace("\n guiScale:", "\nguiScale:")
    );
    let _ = std::fs::write(&options_path, options);

    log(app, &format!("Запускаю Minecraft {version} ({name})…"));
    log(app, &format!("  Java: {}", built.program.display()));
    log(app, &format!("  Игровая папка: {}", built.cwd.display()));
    log(app, &format!("  Аргументов: {}", built.args.len()));
    log(app, &format!("  Память: {} MB", spec.memory_mb));
    let mut cmd = tokio::process::Command::new(&built.program);
    cmd.args(&built.args).current_dir(&built.cwd);
    // The game logs go to a file next to the launcher log: a GUI app has no
    // terminal, and a crashed game must leave its output behind.
    let stderr_path = root.join("logs").join("game-stderr.log");
    let stderr_file = std::fs::File::create(&stderr_path).ok();
    cmd.stdout(std::process::Stdio::piped()).stdin(std::process::Stdio::null());
    let stderr_to_file = stderr_file.is_some();
    match stderr_file {
        Some(f) => cmd.stderr(std::process::Stdio::from(f)),
        None => cmd.stderr(std::process::Stdio::piped()),
    };
    // Same path spelling as the folders above (old builds used "DvizhuhaCraft",
    // which is a different directory on a case-sensitive volume).
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.as_std_mut().process_group(0);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.as_std_mut().creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Не удалось запустить Java: {e}"))?;
    let pid = child.id().unwrap_or(0);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    if !cfg.language.is_empty() {
        log(app, &format!("  Язык игры: {}", cfg.language));
    }
    log(app, &format!("Игра запущена (pid {pid})"));
    let _ = app.emit("game-started", json!({ "pid": pid, "username": name, "uuid": uuid }));

    let state = app.state::<AppState>();
    *state.current.lock().unwrap() = Some(child);

    // Watch for the moment the game is really up, and report a crash instead of
    // a cheerful "Игра запущена" when Java exits right away.
    crate::state::watch_game(app.clone(), pid);
    crate::anticheat::start_watchdog(
        app.clone(),
        data_root.to_path_buf(),
        mode.to_string(),
        pid,
        name.clone(),
    );

    let app2 = app.clone();
    let app3 = app.clone();
    if let Some(out) = stdout {
        tokio::spawn(async move { pipe(app2, out, "game").await });
    }
    if let Some(err) = stderr {
        tokio::spawn(async move { pipe(app3, err, "game").await });
    }
    if stderr_to_file {
        log(app, &format!("  Ошибки игры пишутся в {}", stderr_path.display()));
    }

    Ok(())
}

async fn pipe(app: AppHandle, r: impl tokio::io::AsyncRead + Unpin + Send + 'static, kind: &'static str) {
    use tokio::io::AsyncBufReadExt;
    let mut lines = tokio::io::BufReader::new(r).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let _ = app.emit("game-log", json!({ "line": line, "stream": kind }));
    }
    let _ = kind;
}

#[tauri::command]
pub async fn open_folder(which: String) -> Res<()> {
    let root = crate::paths::root()?;
    let p = match which.as_str() {
        "game" => crate::paths::game_dir(&root),
        "mods" => crate::paths::game_dir(&root).join("mods"),
        "logs" => crate::paths::logs_dir(&root),
        _ => root,
    };
    std::fs::create_dir_all(&p).ok();
    let prog = if cfg!(target_os = "windows") { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(prog).arg(&p).spawn();
    Ok(())
}

fn png_size(path: &std::path::Path) -> Option<(u32, u32)> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 24 || &data[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    Some((w, h))
}

#[tauri::command]
pub fn skin_status() -> Res<serde_json::Value> {
    let root = crate::paths::root()?;
    let mut settings = AppState::load_settings(&root);
    settings.skin_path = settings.skin_path.trim().to_string();
    Ok(json!({
        "path": settings.skin_path,
        "model": settings.skin_model,
        "name": if settings.skin_path.is_empty() {
            String::new()
        } else {
            std::path::Path::new(&settings.skin_path).file_name().and_then(|n| n.to_str()).unwrap_or("Скин").to_string()
        }
    }))
}

#[tauri::command]
pub fn choose_skin(app: AppHandle) -> Res<serde_json::Value> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel::<Option<std::path::PathBuf>>();
    app.dialog().file().add_filter("Skin PNG", &["png"]).pick_file(move |path| {
        let p = path.and_then(|v| v.into_path().ok());
        let _ = tx.send(p);
    });
    let Some(source) = rx.recv_timeout(std::time::Duration::from_secs(30)).ok().flatten() else {
        return Ok(json!({ "cancelled": true }));
    };
    let _ = png_size(&source).ok_or("Файл не является PNG-изображением")?;
    let root = crate::paths::root()?;
    let dir = root.join("skins");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join("current.png");
    std::fs::copy(&source, &dest).map_err(|e| e.to_string())?;

    let mut settings = AppState::load_settings(&root);
    settings.skin_path = dest.display().to_string();
    if settings.skin_model.trim().is_empty() {
        settings.skin_model = "classic".into();
    }
    AppState::save_settings(&root, &settings)?;
    let _ = app.emit("skin-changed", json!({ "path": settings.skin_path, "model": settings.skin_model }));

    Ok(json!({
        "cancelled": false,
        "path": settings.skin_path,
        "model": settings.skin_model,
        "name": source.file_name().and_then(|n| n.to_str()).unwrap_or("Скин").to_string()
    }))
}

#[tauri::command]
pub fn reset_skin(app: AppHandle) -> Res<()> {
    let root = crate::paths::root()?;
    let mut settings = AppState::load_settings(&root);
    settings.skin_path.clear();
    AppState::save_settings(&root, &settings)?;
    let skin = root.join("skins").join("current.png");
    let _ = std::fs::remove_file(skin);
    let _ = app.emit("skin-changed", json!({ "path": "", "model": settings.skin_model }));
    Ok(())
}

#[tauri::command]
pub fn drag_lock(window: tauri::WebviewWindow, locked: bool) -> Res<()> {
    let _ = window.set_ignore_cursor_events(locked);
    Ok(())
}

#[tauri::command]
pub fn window_action(window: tauri::WebviewWindow, action: String) -> Res<()> {
    match action.as_str() {
        "minimize" => { let _ = window.minimize(); }
        "maximize" => {
            if window.is_maximized().unwrap_or(false) { let _ = window.unmaximize(); } else { let _ = window.maximize(); }
        }
        "fullscreen" => {
            let fs = window.is_fullscreen().unwrap_or(false);
            let _ = window.set_fullscreen(!fs);
        }
        // Hide to tray instead of quitting: the game keeps running and the launcher
        // stays reachable from the Dock / taskbar, like on Windows.
        "close" => { let _ = window.hide(); }
        _ => {}
    }
    Ok(())
}

/// Install without an AppHandle (used by the headless check binary).
pub async fn install_headless(
    root: &std::path::Path,
    version: &str,
    mut progress: impl FnMut(crate::util::Progress),
) -> Res<()> {
    let list = crate::manifest::load(root, Channel::Both, false).await?;
    let row = list.versions.iter().find(|v| v.id == version).cloned()
        .ok_or_else(|| format!("Версия {version} не найдена"))?;
    crate::version::fetch_remote(root, &row.url, version).await?;
    let ch = crate::version::chain(root, version)?;
    let resolved = crate::version::resolve(&ch);
    let major = java_major(&ch);
    let (_, _) = crate::runtime::ensure(root, major, &mut progress).await?;
    let client = crate::util::http();
    if let Some(t) = crate::version::client_jar_task(root, version, &ch) {
        crate::util::download_all(&client, vec![t], 1, &mut progress).await?;
    }
    let tasks: Vec<crate::util::Task> = resolved.maven_files.iter().map(|(p, u)| crate::util::Task {
        url: u.clone(), dest: root.join("libraries").join(p), size: None, sha1: None, force: false,
    }).collect();
    crate::util::download_all(&client, tasks, 12, &mut progress).await?;
    if let Some((id, url)) = crate::version::asset_index(&ch) {
        let v = crate::assets::ensure_index(root, &id, &url).await?;
        crate::assets::ensure_all(root, &crate::assets::parse(&id, &v), &mut progress).await?;
    }
    crate::assets::extract_natives(root, version, &ch, &resolved)?;
    Ok(())
}

#[tauri::command]
pub async fn mc_login_start() -> Res<String> {
    let code = crate::launch::microsoft::start(crate::util::http()).await?;
    let uri = code.split('|').next().unwrap_or_default().to_string();
    let _ = crate::oauth::open_in_browser(&uri);
    Ok(code)
}

#[tauri::command]
pub async fn mc_login_poll() -> Res<Option<serde_json::Value>> {
    crate::launch::microsoft::poll(&crate::paths::root()?)
}

#[tauri::command]
pub async fn mc_account() -> Res<serde_json::Value> {
    Ok(crate::launch::microsoft::public(&crate::launch::microsoft::load(&crate::paths::root()?)))
}

#[tauri::command]
pub async fn mc_logout() -> Res<()> {
    let root = crate::paths::root()?;
    let _ = std::fs::remove_file(crate::launch::microsoft::path(&root));
    Ok(())
}
