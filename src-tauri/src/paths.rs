use crate::util::Res;
use std::path::PathBuf;

pub fn root() -> Res<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME").map(PathBuf::from).map(|h| h.join("Library").join("Application Support"));
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = std::env::var_os("HOME").map(PathBuf::from).map(|h| h.join(".local").join("share"));

    let base = base.ok_or("Не удалось определить домашний каталог")?;
    let dir = base.join("DvizhuhaCraft");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    migrate_legacy(&dir);
    Ok(dir)
}

/// Older builds installed versions/, libraries/ and assets/ inside `game/`.
/// Move them up to the root the launcher now uses, so existing installs keep working.
fn migrate_legacy(root: &std::path::Path) {
    let game = root.join("game");
    for name in ["versions", "libraries", "assets"] {
        let src = game.join(name);
        let dst = root.join(name);
        if dst.exists() || !src.exists() {
            continue;
        }
        if std::fs::rename(&src, &dst).is_err() {
            // Different volume or permission issue: leave it, the install will re-download.
            let _ = std::fs::create_dir_all(&dst);
        }
    }
}

pub fn game_dir(root: &std::path::Path) -> PathBuf {
    root.join("game")
}

pub fn logs_dir(root: &std::path::Path) -> PathBuf {
    root.join("logs")
}
