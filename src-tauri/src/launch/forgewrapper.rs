//! Быстрый запуск Forge через ForgeWrapper — как в Prism/MultiMC и лаунчере
//! KrutEvent. Вместо module-layer `BootstrapLauncher` игра стартует напрямую,
//! поэтому запуск заметно быстрее.
//!
//! Контракт (из документации ForgeWrapper): главный класс
//! `io.github.zekerzhayard.forgewrapper.installer.Main` и три свойства —
//! `-Dforgewrapper.librariesDir`, `-Dforgewrapper.installer`,
//! `-Dforgewrapper.minecraft`.
use crate::util::Res;
use std::path::{Path, PathBuf};

/// Главный класс обёртки.
pub const MAIN: &str = "io.github.zekerzhayard.forgewrapper.installer.Main";

/// Кандидаты на скачивание (первый успешный выигрывает).
const CANDIDATES: &[&str] = &[
    "https://repo1.maven.org/maven2/io/github/zekerzhayard/ForgeWrapper/1.5.6/ForgeWrapper-1.5.6.jar",
    "https://repo1.maven.org/maven2/io/github/zekerzhayard/ForgeWrapper/1.5.5/ForgeWrapper-1.5.5.jar",
    "https://repo1.maven.org/maven2/io/github/zekerzhayard/ForgeWrapper/1.4.2/ForgeWrapper-1.4.2.jar",
];

pub fn jar_path(root: &Path) -> PathBuf {
    root.join("libraries")
        .join("io")
        .join("github")
        .join("zekerzhayard")
        .join("ForgeWrapper")
        .join("ForgeWrapper.jar")
}

pub fn jar(root: &Path) -> Option<PathBuf> {
    let p = jar_path(root);
    p.exists().then_some(p)
}

/// Скачивает обёртку в `libraries/`, если её ещё нет.
pub async fn ensure(root: &Path) -> Res<PathBuf> {
    let dest = jar_path(root);
    if dest.exists() {
        return Ok(dest);
    }
    let client = crate::util::http();
    let mut last = String::from("нет кандидатов");
    for url in CANDIDATES {
        let t = crate::util::Task { url: (*url).to_string(), dest: dest.clone(), size: None, sha1: None, force: true };
        match crate::util::download_all(&client, vec![t], 1, |_| {}).await {
            Ok(_) if dest.exists() => return Ok(dest),
            Ok(_) => last = format!("{url}: пустой ответ"),
            Err(e) => last = e,
        }
    }
    Err(format!("Не удалось скачать ForgeWrapper: {last}"))
}

/// Путь к установщику Forge, который сохраняет `loaders::install_forge`.
pub fn installer_jar(root: &Path, game_version: &str, forge: &str) -> PathBuf {
    root.join("forge")
        .join(format!("forge-{game_version}-{forge}-installer.jar"))
}

/// Скачивает установщик Forge, если его нет.
pub async fn ensure_installer(root: &Path, game_version: &str, forge: &str) -> Res<PathBuf> {
    let dest = installer_jar(root, game_version, forge);
    if dest.exists() {
        return Ok(dest);
    }
    let url = format!(
        "https://maven.minecraftforge.net/net/minecraftforge/forge/{game_version}-{forge}/forge-{game_version}-{forge}-installer.jar"
    );
    let client = crate::util::http();
    crate::util::download_all(
        &client,
        vec![crate::util::Task { url, dest: dest.clone(), size: None, sha1: None, force: true }],
        1,
        |_| {},
    )
    .await
    .map_err(|e| format!("Не удалось скачать установщик Forge: {e}"))?;
    Ok(dest)
}

/// Ванильный client.jar нужной версии.
pub fn vanilla_jar(root: &Path, game_version: &str) -> PathBuf {
    crate::version::dir(root, game_version).join(format!("{game_version}.jar"))
}

/// Вытащить версию Forge из id профиля (`forge-<mc>-<forge>` или `<mc>-forge-<forge>`).
pub fn forge_version(id: &str, game_version: &str) -> Option<String> {
    id.strip_prefix(&format!("forge-{game_version}-"))
        .or_else(|| id.strip_prefix(&format!("{game_version}-forge-")))
        .map(|s| s.to_string())
}

/// Переписывает JVM-аргументы профиля Forge под ForgeWrapper.
///
/// Возвращает `None`, если обёртки/установщика/ванильного jar нет — тогда
/// вызывающий код оставляет обычный путь через `BootstrapLauncher`.
pub fn rewrite_jvm(
    root: &Path,
    id: &str,
    ch: &[crate::version::VersionJson],
    jvm: &[String],
) -> Option<Vec<String>> {
    let game_version = crate::version::root_version(ch).id.clone();
    let forge = forge_version(id, &game_version)?;
    let fw = jar(root)?;
    let installer = installer_jar(root, &game_version, &forge);
    let mc = vanilla_jar(root, &game_version);
    if !installer.exists() || !mc.exists() {
        return None;
    }
    let sep = if cfg!(target_os = "windows") { ";" } else { ":" };
    // Убираем аргументы, которые нужны только BootstrapLauncher (module layer).
    let strip_eq = ["-DlibraryDirectory", "-DlegacyClassPath", "-DignoreList", "-DmergeModules", "-DmodulePath"];
    let strip_pair = ["-p", "--module-path", "--add-modules"];
    let mut out: Vec<String> = Vec::with_capacity(jvm.len() + 4);
    let mut i = 0;
    while i < jvm.len() {
        let a = jvm[i].as_str();
        if strip_pair.contains(&a) {
            i += 2; // флаг + его значение
            continue;
        }
        if strip_eq.iter().any(|s| a == *s || a.starts_with(&format!("{s}="))) {
            i += 1;
            continue;
        }
        if a == "-cp" || a == "-classpath" {
            out.push(jvm[i].clone());
            if let Some(cp) = jvm.get(i + 1) {
                // обёртка кладётся в начало classpath
                out.push(format!("{}{sep}{cp}", fw.display()));
            }
            i += 2;
            continue;
        }
        out.push(jvm[i].clone());
        i += 1;
    }
    out.push(format!("-Dforgewrapper.librariesDir={}", root.join("libraries").display()));
    out.push(format!("-Dforgewrapper.installer={}", installer.display()));
    out.push(format!("-Dforgewrapper.minecraft={}", mc.display()));
    Some(out)
}
