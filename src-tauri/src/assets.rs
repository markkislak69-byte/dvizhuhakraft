use crate::util::{Progress, Res, Task};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const ASSET_BASES: &[&str] = &[
    "https://resources.download.minecraft.net",
    "https://bmclapi2.bangbang93.com/assets",
];

pub struct Index {
    pub id: String,
    pub objects: Vec<(String, String, u64)>, // logical name, hash, size
}

pub fn index_path(root: &Path, id: &str) -> PathBuf {
    root.join("assets").join("indexes").join(format!("{id}.json"))
}

pub async fn ensure_index(root: &Path, id: &str, url: &str) -> Res<Value> {
    let p = index_path(root, id);
    if let Some(v) = crate::util::read_json(&p) {
        return Ok(v);
    }
    let client = crate::util::http();
    let v: Value = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    crate::util::write_json(&p, &v)?;
    Ok(v)
}

pub fn parse(id: &str, v: &Value) -> Index {
    let mut objects = Vec::new();
    if let Some(map) = v.get("objects").and_then(|x| x.as_object()) {
        for (k, o) in map {
            let hash = o.get("hash").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let size = o.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
            objects.push((k.clone(), hash, size));
        }
    }
    objects.sort_by(|a, b| a.1.cmp(&b.1));
    objects.dedup_by(|a, b| a.1 == b.1);
    Index { id: id.to_string(), objects }
}

pub fn tasks(root: &Path, idx: &Index) -> Vec<Task> {
    let objdir = root.join("assets").join("objects");
    idx.objects
        .iter()
        .map(|(_, hash, size)| {
            let rel = format!("{}/{}", &hash[0..2], hash);
            Task {
                url: format!("{}/{}", ASSET_BASES[0], rel),
                dest: objdir.join(&rel),
                size: Some(*size),
                sha1: Some(hash.clone()),
                force: false,
            }
        })
        .collect()
}

pub async fn ensure_all(root: &Path, idx: &Index, on: impl FnMut(Progress)) -> Res<()> {
    let client = crate::util::http();
    crate::util::download_all(&client, tasks(root, idx), 16, on).await
}

pub fn virtual_dir(root: &Path, idx: &Index) -> Res<PathBuf> {
    // build assets/virtual/<id> style tree (legacy asset dir) if missing
    let vdir = root.join("assets").join("virtual").join(&idx.id);
    let marker = vdir.join(".complete");
    if marker.exists() {
        return Ok(vdir);
    }
    let objdir = root.join("assets").join("objects");
    for (name, hash, _) in &idx.objects {
        let src = objdir.join(&hash[0..2]).join(hash);
        if let Some((prefix, rest)) = name.split_once('/') {
            // icons/ -> subdirs already match; "minecraft/..." when prefix is a namespace
            let _ = prefix;
            let dest = vdir.join(name);
            if let Some(p) = dest.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            if !dest.exists() {
                let _ = std::fs::copy(&src, &dest);
            }
            let _ = rest;
        }
        // names without '/' are skipped (not part of legacy layout)
    }
    std::fs::write(&marker, b"ok").map_err(|e| e.to_string())?;
    Ok(vdir)
}

pub fn natives_dir(root: &Path) -> PathBuf {
    root.join("versions").join(".natives")
}

pub fn extract_natives(root: &Path, id: &str, _ch: &[crate::version::VersionJson], resolved: &crate::version::Resolved) -> Res<PathBuf> {
    let out = root.join("versions").join(id).join(format!("natives-{}", crate::version::current_os().os));
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let libdir = root.join("libraries");
    let nat = crate::version::natives_classifier();
    for lib in &resolved.libraries {
        let Some(path) = &lib.path else { continue };
        let name_classifier = lib.name.split(':').nth(3).unwrap_or("");
        let file_is_native = path.to_lowercase().contains("-natives-");
        let is_natives = name_classifier.starts_with("natives-") || name_classifier == nat || file_is_native;
        let legacy = lib.natives.as_deref() == Some(nat)
            || lib.name.contains("jinput-platform")
            || lib.name.contains("java-objc-bridge");
        if !(is_natives || legacy) || !path.ends_with(".jar") {
            continue;
        }
        let jar = libdir.join(path);
        if !jar.exists() {
            continue;
        }
        if let Err(e) = unzip_natives(&jar, &out) {
            eprintln!("natives {}: {e}", jar.display());
        }
    }
    Ok(out)
}

fn unzip_natives(jar: &Path, out: &Path) -> Res<()> {
    use std::io::Read;
    let data = std::fs::read(jar).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| e.to_string())?;
        let n = f.name().map(|s| s.to_string()).unwrap_or_default();
        if n.ends_with('/') || n.starts_with("META-INF/") {
            continue;
        }
        let ok = n.ends_with(".dylib") || n.ends_with(".dll") || n.ends_with(".so") || n.ends_with(".jnilib");
        if !ok {
            continue;
        }
        let base = Path::new(&n).file_name().map(|s| s.to_os_string()).unwrap_or_default();
        let dest = out.join(base);
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        std::fs::write(&dest, buf).map_err(|e| e.to_string())?;
    }
    Ok(())
}
