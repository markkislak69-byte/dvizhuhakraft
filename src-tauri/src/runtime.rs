use crate::util::{Res, Task};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const RUNTIME_HOSTS: &[&str] = &[
    "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json",
    "https://piston-meta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json",
];

pub fn platform_key() -> &'static str {
    platform_key_for(8)
}

/// Mojang does not publish old runtimes for mac-os-arm64: ask for the Intel
/// platform instead and run under Rosetta 2.
pub fn platform_key_for(major: u32) -> &'static str {
    if cfg!(target_os = "windows") {
        "windows-x64"
    } else if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
        if major >= 17 {
            "mac-os-arm64"
        } else {
            "mac-os"
        }
    } else if cfg!(target_os = "macos") {
        "mac-os"
    } else {
        "linux"
    }
}

pub fn java_bin(dir: &Path) -> PathBuf {
    if cfg!(target_os = "windows") {
        let p = dir.join("bin").join("javaw.exe");
        if p.exists() {
            return p;
        }
        return dir.join("bin").join("java.exe");
    }
    if cfg!(target_os = "macos") {
        // Mojang mac runtimes ship as a .app bundle with jre.bundle inside
        for rel in ["jre.bundle/Contents/Home/bin/java", "Contents/Home/bin/java", "bin/java"] {
            let p = dir.join(rel);
            if p.exists() {
                return p;
            }
        }
    }
    dir.join("bin").join("java")
}

pub fn rosetta_installed() -> bool {
    if !(cfg!(target_os = "macos") && cfg!(target_arch = "aarch64")) {
        return true;
    }
    std::path::Path::new("/Library/Apple/usr/libexec/oah/libRosettaRuntime").exists()
        || std::path::Path::new("/usr/libexec/rosetta").exists()
        || rosetta_ok()
}

fn rosetta_ok() -> bool {
    std::process::Command::new("arch")
        .args(["-x86_64", "/usr/bin/true"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Download an Eclipse Temurin runtime from Adoptium (fallback when Mojang has none).
async fn adoptium(root: &Path, major: u32, mut on: impl FnMut(crate::util::Progress)) -> Res<(PathBuf, String)> {
    let arch = if cfg!(target_arch = "aarch64") && !cfg!(target_os = "windows") {
        "x64"
    } else if cfg!(target_os = "windows") {
        "x64"
    } else {
        "aarch64"
    };
    let os = if cfg!(target_os = "windows") { "windows" } else { "mac" };
    let image = if cfg!(target_os = "macos") { "jdk" } else { "jre" };
    let url = format!(
        "https://api.adoptium.net/v3/assets/latest/{major}/hotspot?os={os}&architecture={arch}&image_type={image}&vendor=eclipse"
    );
    let client = crate::util::http();
    let v: Value = client.get(&url).send().await.map_err(|e| e.to_string())?.error_for_status()
        .map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    let pkg = v.pointer("/0/binary/package").ok_or("Adoptium: пустой ответ")?;
    let link = pkg.get("link").and_then(|x| x.as_str()).ok_or("Adoptium: нет ссылки")?.to_string();
    let name = pkg.get("name").and_then(|x| x.as_str()).unwrap_or("runtime.tar.gz").to_string();
    let dest = runtimes_dir(root).join(format!("temurin-{major}-{arch}"));
    if java_bin(&dest).exists() {
        return Ok((dest, format!("Temurin {major}")));
    }
    let tmp = std::env::temp_dir().join(&name);
    crate::util::download_all(&client, vec![crate::util::Task { url: link, dest: tmp.clone(), size: None, sha1: None, force: true }], 1, |p| on(p)).await?;
    let staging = runtimes_dir(root).join(format!(".temurin-{major}-{arch}"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    extract_tar_gz(&tmp, &staging)?;
    let _ = std::fs::remove_file(&tmp);
    // move the single top-level folder (Contents/Home on mac) into place
    let mut home = staging.clone();
    if let Some(first) = std::fs::read_dir(&staging).ok().and_then(|rd| rd.flatten().next()) {
        home = first.path();
        if home.join("Contents").join("Home").is_dir() {
            home = home.join("Contents").join("Home");
        }
    }
    let _ = std::fs::remove_dir_all(&dest);
    if home != staging {
        std::fs::rename(&home, &dest).map_err(|e| e.to_string())?;
        // a bundle's Home moved out of its app: keep a plain layout
    } else {
        std::fs::rename(&staging, &dest).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_dir_all(&staging);
    if !java_bin(&dest).exists() {
        return Err(format!("Temurin {major}: java не найден в {}", dest.display()));
    }
    Ok((dest, format!("Temurin {major} (Adoptium)")))
}

fn extract_tar_gz(archive: &Path, out: &Path) -> Res<()> {
    let f = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let gz = flate2::read::GzDecoder::new(f);
    let mut ar = tar::Archive::new(gz);
    for entry in ar.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path().map_err(|e| e.to_string())?.into_owned();
        let dest = out.join(&path);
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        entry.unpack(&dest).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn runtimes_dir(root: &Path) -> PathBuf {
    root.join("runtime")
}

/// Is there already a JRE for this major version?
pub fn find_existing(root: &Path, major: u32) -> Option<PathBuf> {
    let rd = std::fs::read_dir(runtimes_dir(root)).ok()?;
    for e in rd.flatten() {
        let p = e.path();
        if !java_bin(&p).exists() {
            continue;
        }
        let meta = if cfg!(target_os = "windows") {
            p.join("release")
        } else {
            p.join("release")
        };
        if let Ok(txt) = std::fs::read_to_string(meta) {
            if let Some(ver) = txt.lines().find_map(|l| l.strip_prefix("JAVA_VERSION=")) {
                let ver = ver.trim_matches('"');
                let m: u32 = ver.split(|c| c == '.' || c == '-' || c == '+').next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let major = if m == 1 {
                    ver.split('.').nth(1).and_then(|s| s.parse().ok()).unwrap_or(8)
                } else {
                    m
                };
                if major == _want(major) {
                    let _ = major;
                    return Some(p);
                }
            }
        }
    }
    let _ = major;
    None
}

fn _want(x: u32) -> u32 {
    x
}

struct Candidate {
    component: String,
    version_name: String,
    manifest_url: String,
}

fn pick_wanted(all: &Value, major: u32) -> Option<Candidate> {
    let plat = all.get(platform_key_for(major))?;
    let mut avail: Vec<Candidate> = Vec::new();
    for (comp, arr) in plat.as_object()? {
        for r in arr.as_array().into_iter().flatten() {
            let ver = r.get("version").and_then(|v| v.get("name")).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let Some(url) = r.pointer("/manifest/url").and_then(|x| x.as_str()) else { continue };
            if runtime_major(&ver) != major {
                continue;
            }
            // Prefer the generic (no "jre-legacy"/"jre"/"jdk" suffix) component.
            let plain = !comp.ends_with("-legacy") && !comp.ends_with("-jre") && !comp.ends_with("-jdk");
            let _ = plain;
            avail.push(Candidate { component: comp.clone(), version_name: ver, manifest_url: url.to_string() });
        }
    }
    // highest version wins, plain components before suffixed ones
    avail.sort_by(|a, b| {
        let pa = a.component.contains("-legacy") || a.component == "jre" || a.component == "jdk";
        let pb = b.component.contains("-legacy") || b.component == "jre" || b.component == "jdk";
        pb.cmp(&pa).then(version_cmp(&b.version_name, &a.version_name))
    });
    avail.into_iter().next()
}

fn runtime_major(ver: &str) -> u32 {
    if ver.starts_with("1.8") {
        return 8;
    }
    ver.split(['.', '+', '-']).next().and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let pa: Vec<u32> = a.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    let pb: Vec<u32> = b.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    pa.cmp(&pb)
}

pub async fn ensure(root: &Path, major: u32, mut on: impl FnMut(crate::util::Progress)) -> Res<(PathBuf, String)> {
    if let Some(p) = find_existing(root, major) {
        return Ok((p, format!("Java {major} (уже установлена)")));
    }
    let client = crate::util::http();
    let mut all: Option<Value> = None;
    let mut last = String::new();
    for u in RUNTIME_HOSTS {
        match client.get(*u).send().await {
            Ok(r) if r.status().is_success() => match r.json::<Value>().await {
                Ok(v) => {
                    all = Some(v);
                    break;
                }
                Err(e) => last = e.to_string(),
            },
            Ok(r) => last = format!("HTTP {}", r.status()),
            Err(e) => last = e.to_string(),
        }
    }
    let all = all.ok_or_else(|| format!("Список Java-рантаймов недоступен: {last}"))?;
    let cand = match pick_wanted(&all, major) {
        Some(c) => c,
        None => {
            if !rosetta_installed() {
                return Err(format!(
                    "Для Java {major} нужен Rosetta 2: выполните в Терминале
  softwareupdate --install-rosetta --agree-to-license"
                ));
            }
            return adoptium(root, major, on).await;
        }
    };
    let file = cand
        .manifest_url
        .rsplit('/')
        .nth(1)
        .unwrap_or("runtime")
        .trim_end_matches(".json")
        .replace(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_' && c != '-', "_");
    let dest = runtimes_dir(root).join(format!("{}-{file}", cand.component));
    let manifest_v: Value = client
        .get(&cand.manifest_url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let files = manifest_v
        .pointer("/files")
        .and_then(|f| f.as_object())
        .ok_or("Пустой манифест Java")?;
    let mut tasks = Vec::new();
    let mut executables = Vec::new();
    for (rel, f) in files {
        let ty = f.get("type").and_then(|x| x.as_str()).unwrap_or("file");
        if ty == "directory" {
            continue;
        }
        if let Some(ex) = f.get("executable").and_then(|x| x.as_bool()) {
            if ex {
                executables.push(rel.clone());
            }
        }
        if ty == "link" {
            let target = dest.join(rel);
            if let Some(t) = f.get("target").and_then(|x| x.as_str()) {
                if let Some(p) = target.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                let _ = std::fs::remove_file(&target);
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(t, &target);
            }
            continue;
        }
        let Some(d) = f.get("downloads").and_then(|d| d.get("raw")) else { continue };
        let Some(url) = d.get("url").and_then(|x| x.as_str()) else { continue };
        tasks.push(Task {
            url: url.to_string(),
            dest: dest.join(rel),
            size: d.get("size").and_then(|x| x.as_u64()),
            sha1: d.get("sha1").and_then(|x| x.as_str()).map(|s| s.to_string()),
            force: false,
        });
    }
    crate::util::download_all(&client, tasks, 8, |p| on(crate::util::Progress { stage: "runtime", ..p })).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for rel in &executables {
            let p = dest.join(rel);
            if let Ok(m) = std::fs::metadata(&p) {
                let mut perm = m.permissions();
                perm.set_mode(perm.mode() | 0o755);
                let _ = std::fs::set_permissions(&p, perm);
            }
        }
    }
    let java = java_bin(&dest);
    if !java.exists() {
        return Err(format!("Установка Java не удалась: {}", java.display()));
    }
    Ok((dest, format!("{} {}", cand.component, cand.version_name)))
}
