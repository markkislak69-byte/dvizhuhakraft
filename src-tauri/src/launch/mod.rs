use crate::util::Res;
use std::path::{Path, PathBuf};

pub mod args;
pub mod forgewrapper;
pub mod loaders;
pub mod login;
pub mod microsoft;

pub struct LaunchSpec {
    pub id: String,
    pub java: PathBuf,
    pub memory_mb: u32,
    pub width: u32,
    pub height: u32,
    pub username: String,
    pub uuid: String,
    /// Microsoft account; when absent the game runs offline.
    pub account: Option<microsoft::Account>,
    /// In-game language id (`ru_ru`, `en_us`, ...); empty keeps the player's.
    pub language: String,
    /// Fast Forge start via ForgeWrapper instead of the BootstrapLauncher module
    /// layer. Ignored for non-Forge versions.
    pub fast_launch: bool,
    /// Optional per-mode isolated game directory (`--gameDir` & working directory).
    pub game_dir: Option<PathBuf>,
}

pub fn maven_to_path(name: &str) -> Option<String> {
    crate::version::maven_path(name, None)
}

/// Natives jars are extracted to `natives_directory`, never put on the classpath.
fn is_natives_jar(name: &str, path: &str) -> bool {
    let lower = path.to_lowercase();
    if lower.contains("-natives-") {
        return true;
    }
    // Forge installs the patched client as `net/minecraft/client:<mc>:...:slim`
    // (and the extra jar of the same version); those are game code.
    if lower.contains("net/minecraft/client/") {
        return false;
    }
    name.split(':').skip(3).any(|c| c.starts_with("natives-"))
}

fn sep() -> &'static str {
    if cfg!(target_os = "windows") { ";" } else { ":" }
}

/// Classpath for the merged loader chain.
///
/// Loader profiles (Fabric, Forge) inherit from a vanilla version, but vanilla's
/// jars are not part of the loader's own `libraries`, so they are added from the
/// inherited chain — the client jar first, like the official launcher does.
pub fn classpath(root: &Path, ch: &[crate::version::VersionJson], resolved: &crate::version::Resolved) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut push = |p: PathBuf| {
        if !p.exists() {
            return;
        }
        let s = p.display().to_string();
        if !parts.contains(&s) {
            parts.push(s);
        }
    };
    // Forge ships its patched game as `net.minecraft:client:<ver>:srg` (and an
    // `-extra` companion). FML builds the game module layer from those jars in
    // `libraries/` itself; putting them or the vanilla jar on the classpath
    // would add a second copy of the game classes.
    // Only the profile that runs Forge's bootstrap owns `net/minecraft/client`
    // (the installer writes the patched game there); other loader profiles on
    // the same install must keep the vanilla jar.
    let has_forge_client = resolved.main_class == "cpw.mods.bootstraplauncher.BootstrapLauncher";

    for lib in &resolved.libraries {
        let Some(p) = &lib.path else { continue };
        if p.is_empty() || !p.ends_with(".jar") || is_natives_jar(&lib.name, p) {
            continue;
        }
        // Forge's patched client (referenced through `-DignoreList=forge-`) also
        // carries the whole game; it belongs to the bootstrapper, not the classpath.
        if p.starts_with("net/minecraftforge/forge/") && p.ends_with("-client.jar") {
            continue;
        }
        // FML builds the game module layer from `net/minecraft/client` itself
        // (via `-DlibraryDirectory`); its jars on the classpath would be a second
        // copy of those modules.
        if has_forge_client && p.rsplit('/').next().is_some_and(|f| f.starts_with("client-")) {
            continue;
        }
        push(root.join("libraries").join(p));
    }
    // The vanilla client jar is not listed here for Forge: its bootstrapper puts
    // every classpath jar into a module, and the game is already a module (built
    // from `libraries/net/minecraft/client` with `-DlibraryDirectory`).
    if !has_forge_client {
        for v in ch {
            if v.v.get("downloads").and_then(|d| d.get("client")).is_some_and(|c| c.get("url").is_some()) {
                push(crate::version::dir(root, &v.id).join(format!("{}.jar", v.id)));
            }
        }
    }
    parts
}

pub struct Built {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

pub fn build(root: &Path, spec: &LaunchSpec) -> Res<Built> {
    use std::collections::HashMap;

    let ch = crate::version::chain(root, &spec.id)?;
    let resolved = crate::version::resolve(&ch);
    if resolved.main_class.is_empty() {
        return Err("В версии не указан mainClass".into());
    }
    let mut main = resolved.main_class.clone();

    // Forge's bootstrapper rebuilds the module layer from the classpath itself, so
    // it gets the game jars too; every jar on it must be a file (its loader
    // resolves package roots as directories).
    let cp = classpath(root, &ch, &resolved).join(sep());
    let (asset_id, _) = crate::version::asset_index(&ch).unwrap_or(("legacy".into(), String::new()));
    let natives = crate::version::dir(root, &spec.id)
        .join(format!("natives-{}", crate::version::current_os().os));
    let game_dir = spec.game_dir.clone().unwrap_or_else(|| {
        if root.file_name().and_then(|n| n.to_str()) == Some("game") {
            root.to_path_buf()
        } else {
            crate::paths::game_dir(root)
        }
    });

    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("auth_player_name", spec.username.clone());
    vars.insert("version_name", spec.id.clone());
    vars.insert("game_directory", game_dir.display().to_string());
    vars.insert("assets_root", root.join("assets").display().to_string());
    // Pre-1.7.3 versions read textures from assets/virtual/<index>.
    vars.insert("game_assets", root.join("assets").join("virtual").join(&asset_id).display().to_string());
    vars.insert("assets_index_name", asset_id.clone());
    vars.insert("auth_uuid", spec.uuid.replace('-', ""));
    match &spec.account {
        Some(a) if a.is_logged_in() => {
            vars.insert("auth_access_token", a.access_token.clone());
            vars.insert("clientid", "0".into());
            vars.insert("auth_xuid", if a.xuid.is_empty() { "0".into() } else { a.xuid.clone() });
            vars.insert("user_type", "msa".into());
        }
        _ => {
            vars.insert("auth_access_token", "null".into());
            vars.insert("clientid", "0".into());
            vars.insert("auth_xuid", "0".into());
            vars.insert("user_type", "legacy".into());
        }
    }
    vars.insert("version_type", "release".into());
    vars.insert("user_properties", "{}".into());
    vars.insert("natives_directory", natives.display().to_string());
    vars.insert("resolution_width", spec.width.to_string());
    vars.insert("resolution_height", spec.height.to_string());
    vars.insert("launcher_name", "DvizhuhaCraft".into());
    vars.insert("launcher_version", env!("CARGO_PKG_VERSION").into());
    vars.insert("classpath", cp);
    vars.insert("library_directory", root.join("libraries").display().to_string());
    vars.insert("classpath_separator", sep().to_string());

    let (mut jvm, mut game) = args::build(&resolved, &vars)?;

    // Обычный Forge-профиль стартует через BootstrapLauncher (module layer).
    let bootstrap = main == "cpw.mods.bootstraplauncher.BootstrapLauncher";

    // Быстрый запуск Forge через ForgeWrapper: если включён и обёртка/установщик/
    // ванильный jar на месте — подменяем BootstrapLauncher на обёртку.
    let mut using_fw = false;
    if spec.fast_launch && bootstrap {
        if let Some(new_jvm) = forgewrapper::rewrite_jvm(root, &spec.id, &ch, &jvm) {
            jvm = new_jvm;
            main = forgewrapper::MAIN.to_string();
            using_fw = true;
        }
    }

    // Forge's FML locates the game and Forge modules under `libraries/` only.
    // (Только для обычного bootstrap — ForgeWrapper делает это сам.)
    if bootstrap && !using_fw {
        jvm.retain(|a| !a.starts_with("-DlibraryDirectory="));
        jvm.insert(0, format!("-DlibraryDirectory={}", root.join("libraries").display()));
        // Vanilla's launcher string joins with the OS separator, but MC-BOOTSTRAP
        // splits it on ':' only; a Windows-style path would come out broken there.
        if cfg!(target_os = "windows") {
            if let Some(i) = jvm.iter().position(|a| a == "-cp" || a == "-classpath") {
                jvm[i + 1] = jvm[i + 1].replace('\\', "/").replace(';', ":");
            }
        }
    }

    // In-game language. `options.txt` is only read on first start, so the
    // launcher pins the language with the JVM flag that overrides it every run.
    if !spec.language.is_empty() && spec.language.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        jvm.insert(0, format!("-Dminecraft.language.force={}", spec.language));
    }
    // Memory tuning: one Xmx/Xms pair regardless of what the version asked for.
    jvm.retain(|a| !a.starts_with("-Xmx") && !a.starts_with("-Xms"));
    jvm.insert(0, format!("-Xmx{}M", spec.memory_mb));
    jvm.insert(0, format!("-Xms{}M", (spec.memory_mb / 2).max(512)));
    // Legacy (<=1.12) versions do not pass `-Djava.library.path` themselves.
    if !jvm.iter().any(|a| a.starts_with("-Djava.library.path")) {
        jvm.insert(0, format!("-Djava.library.path={}", natives.display()));
    }
    // macOS + main thread: LWJGL/GLFW (Forge EarlyDisplay и ForgeWrapper)
    // ТРЕБУЮТ `-XstartOnFirstThread` — без него игра падает с GLFW-thread ошибкой.
    let modern = ch.iter().any(|v| {
        v.v.get("arguments").and_then(|a| a.get("jvm")).map(|j| j.to_string().contains("XstartOnFirstThread")).unwrap_or(false)
    });
    if cfg!(target_os = "macos") && modern && !jvm.iter().any(|a| a == "-XstartOnFirstThread") {
        jvm.insert(0, "-XstartOnFirstThread".into());
    }
    game.retain(|a| a != "--width" && a != "--height" && a != "--quickPlayPath");

    let main_name = main.clone();
    let mut all = jvm;
    all.push(main);
    all.extend(game);
    if !all.iter().any(|a| a == "--version") {
        all.push("--version".into());
        all.push(spec.id.clone());
    }
    if !all.iter().any(|a| a == "--gameDir") {
        all.push("--gameDir".into());
        all.push(game_dir.display().to_string());
    }
    all.push("--width".into());
    all.push(spec.width.to_string());
    all.push("--height".into());
    all.push(spec.height.to_string());

    let _ = std::fs::create_dir_all(root.join("logs"));
    if let Ok(mut f) = std::fs::File::create(root.join("logs").join("launch-args.txt")) {
        use std::io::Write;
        for a in &all {
            let _ = writeln!(f, "{a}");
        }
    }
    // Продвинутый отчёт о запуске — чтобы с первого взгляда видеть режим и причины.
    {
        use std::io::Write;
        let mode = if using_fw {
            "forgewrapper"
        } else if bootstrap {
            "forge-bootstrap (module layer)"
        } else {
            "vanilla"
        };
        let os = crate::version::current_os();
        if let Ok(mut f) = std::fs::File::create(root.join("logs").join("launch-report.txt")) {
            let _ = writeln!(f, "mode        : {mode}");
            let _ = writeln!(f, "version id  : {}", spec.id);
            let _ = writeln!(f, "main class  : {main_name}");
            let _ = writeln!(f, "fast_launch : {}", spec.fast_launch);
            let _ = writeln!(f, "os/arch     : {}/{}", os.os, os.arch);
            let _ = writeln!(f, "java        : {}", spec.java.display());
            let _ = writeln!(f, "game dir    : {}", game_dir.display());
            let _ = writeln!(f, "libraries   : {}", root.join("libraries").display());
            let _ = writeln!(f, "memory      : {} MB", spec.memory_mb);
            let _ = writeln!(f, "xstart      : {}", all.iter().any(|a| a == "-XstartOnFirstThread"));
            let _ = writeln!(f, "cp entries  : {}", vars.get("classpath").map(|c| c.split(sep()).count()).unwrap_or(0));
            let _ = writeln!(f, "total args  : {}", all.len());
            let _ = writeln!(f, "\n# JVM args until the main class:");
            for a in &all {
                if a == "net.minecraft.client.main.Main"
                    || a == crate::launch::forgewrapper::MAIN
                    || a == "cpw.mods.bootstraplauncher.BootstrapLauncher"
                {
                    let _ = writeln!(f, "# -> main: {a}");
                    break;
                }
                let _ = writeln!(f, "{a}");
            }
        }
    }
    std::fs::create_dir_all(&game_dir).ok();
    let java = crate::runtime::java_bin(&spec.java);
    Ok(Built { program: java, args: all, cwd: game_dir, env: Vec::new() })
}
