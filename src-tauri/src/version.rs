use crate::util::{Res, Task};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const LIB_MIRRORS: &[(&str, &str)] = &[
    ("https://libraries.minecraft.net/", "https://libraries.minecraft.net/"),
    ("https://libraries.minecraft.net/", "https://bmclapi2.bangbang93.com/maven/"),
];

pub struct VersionJson {
    pub id: String,
    pub inherits: Option<String>,
    pub main_class: Option<String>,
    pub v: Value,
}

pub fn dir(root: &Path, id: &str) -> PathBuf {
    root.join("versions").join(id)
}

pub fn json_path(root: &Path, id: &str) -> PathBuf {
    dir(root, id).join(format!("{id}.json"))
}

pub fn load(root: &Path, id: &str) -> Res<VersionJson> {
    let p = json_path(root, id);
    let v = crate::util::read_json(&p).ok_or_else(|| format!("Файл версии не найден: {}", p.display()))?;
    Ok(VersionJson {
        id: id.to_string(),
        inherits: v.get("inheritsFrom").and_then(|x| x.as_str()).map(|s| s.to_string()),
        main_class: v.get("mainClass").and_then(|x| x.as_str()).map(|s| s.to_string()),
        v,
    })
}

pub async fn fetch_remote(root: &Path, url: &str, id: &str) -> Res<()> {
    let client = crate::util::http();
    let v: Value = client.get(url).send().await.map_err(|e| e.to_string())?
        .error_for_status().map_err(|e| e.to_string())?
        .json().await.map_err(|e| e.to_string())?;
    crate::util::write_json(&json_path(root, id), &v)?;
    Ok(())
}

/// Resolve a version chain (child + inherited parents), child first.
pub fn chain(root: &Path, id: &str) -> Res<Vec<VersionJson>> {
    let mut out = Vec::new();
    let mut cur = load(root, id)?;
    loop {
        let next = cur.inherits.clone();
        out.push(cur);
        match next {
            Some(p) => cur = load(root, &p)?,
            None => break,
        }
        if out.len() > 8 {
            break;
        }
    }
    Ok(out)
}

pub fn root_version<'a>(ch: &'a [VersionJson]) -> &'a VersionJson {
    ch.last().unwrap()
}

pub fn effective_main_class(ch: &[VersionJson]) -> Option<String> {
    ch.iter().find_map(|v| v.main_class.clone())
}

pub fn asset_index(ch: &[VersionJson]) -> Option<(String, String)> {
    for v in ch {
        if let Some(a) = v.v.get("assetIndex") {
            let id = a.get("id")?.as_str()?.to_string();
            let url = a.get("url")?.as_str()?.to_string();
            return Some((id, url));
        }
    }
    None
}

pub fn client_jar_task(root: &Path, id: &str, ch: &[VersionJson]) -> Option<Task> {
    // the jar belongs to the version that declares downloads.client
    for v in ch {
        if let Some(c) = v.v.pointer("/downloads/client") {
            let url = c.get("url")?.as_str()?.to_string();
            return Some(Task {
                url,
                dest: dir(root, &v.id).join(format!("{}.jar", v.id)),
                size: c.get("size").and_then(|x| x.as_u64()),
                sha1: c.get("sha1").and_then(|x| x.as_str()).map(|s| s.to_string()),
                force: false,
            });
        }
    }
    let _ = id;
    None
}

#[derive(Clone, Copy)]
pub struct OsCtx {
    pub os: &'static str,
    pub arch: &'static str,
}

pub fn current_os() -> OsCtx {
    let os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86" };
    OsCtx { os, arch }
}

fn rules_allow(rules: &Value, os: OsCtx, features: &[&str]) -> bool {
    let Some(arr) = rules.as_array() else { return true };
    let mut allowed = false;
    for r in arr {
        let action = r.get("action").and_then(|x| x.as_str()).unwrap_or("allow");
        let mut ok = true;
        if let Some(o) = r.get("os") {
            if let Some(n) = o.get("name").and_then(|x| x.as_str()) {
                if n != os.os {
                    ok = false;
                }
            }
            if let Some(a) = o.get("arch").and_then(|x| x.as_str()) {
                let cur = os.arch;
                let m = a == cur || (a == "x86" && cur == "x86");
                if !m {
                    ok = false;
                }
            }
        }
        if let Some(f) = r.get("features").and_then(|x| x.as_object()) {
            for (k, want) in f {
                let have = features.contains(&k.as_str());
                if want.as_bool().unwrap_or(false) != have {
                    ok = false;
                }
            }
        }
        if ok {
            allowed = action == "allow";
        } else if action == "disallow" {
            // disallow rule not matching -> nothing
        }
    }
    allowed
}

pub struct Library {
    pub name: String,
    pub path: Option<String>,
    pub url: String,
    pub natives: Option<String>,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

pub struct Resolved {
    pub libraries: Vec<Library>,
    pub maven_files: Vec<(String, String)>, // (relpath, url)
    pub main_class: String,
    pub args: Value,          // merged `arguments`
    pub legacy_args: Option<String>,
}

pub fn natives_classifier() -> &'static str {
    let os = current_os();
    match (os.os, os.arch) {
        ("windows", "arm64") => "natives-windows-arm64",
        ("windows", _) => "natives-windows",
        ("osx", "arm64") => "natives-macos-arm64",
        ("osx", _) => "natives-macos",
        _ => "natives-linux",
    }
}

/// Does a coordinate like "org.lwjgl:lwjgl:3.3.1:natives-macos" belong to this platform?
fn classifier_matches(classifier: &str) -> bool {
    let want = natives_classifier();
    // old scheme: natives-<os> inside `natives` block -> handled elsewhere
    classifier == want
        || (classifier.starts_with("natives-") && {
            // plain classpath jars carrying OS natives (e.g. jinput-platform, ca.weblite)
            true
        })
}

fn coord_classifier(name: &str) -> Option<String> {
    let coords = name.split('@').next().unwrap_or(name);
    coords.split(':').nth(3).map(|s| s.to_string())
}

pub fn resolve(ch: &[VersionJson]) -> Resolved {
    let os = current_os();
    let features: &[&str] = &[];
    let mut seen: Vec<String> = Vec::new();
    let mut libraries = Vec::new();
    for v in ch {
        if let Some(arr) = v.v.get("libraries").and_then(|x| x.as_array()) {
            for l in arr {
                let name = match l.get("name").and_then(|x| x.as_str()) {
                    Some(n) => n.to_string(),
                    None => continue,
                };
                if seen.contains(&name) {
                    continue;
                }
                if let Some(r) = l.get("rules") {
                    if !rules_allow(r, os, features) {
                        continue;
                    }
                }
                // natives-only variants (new scheme) are platform jars
                let is_natives_artifact = coord_classifier(&name).as_deref().map(|c| c.starts_with("natives-")).unwrap_or(false);
                seen.push(name.clone());
                let art = l.get("downloads").and_then(|d| d.get("artifact"));
                let legacy_natives = l
                    .get("natives")
                    .and_then(|n| n.get(os.os))
                    .and_then(|x| x.as_str())
                    .map(|s| s.replace("${arch}", if os.arch == "arm64" { "64" } else { "32" }));
                // legacy scheme: the natives jar is a classifier of this artifact
                let legacy_nat = if !is_natives_artifact {
                    legacy_natives.as_ref().and_then(|cl| {
                        let path = l
                            .pointer("/downloads/classifiers")
                            .and_then(|c| c.get(cl))
                            .and_then(|c| c.get("path"))
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string())
                            .or_else(|| maven_path(&name, Some(cl)));
                        let url = l
                            .pointer("/downloads/classifiers")
                            .and_then(|c| c.get(cl))
                            .and_then(|c| c.get("url"))
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_default();
                        path.map(|p| {
                            if url.is_empty() {
                                let repo = l.get("url").and_then(|x| x.as_str()).unwrap_or("https://libraries.minecraft.net/");
                                let full = format!("{}/{p}", repo.trim_end_matches('/'));
                                (p, url, full)
                            } else {
                                (p, url, String::new())
                            }
                        })
                    })
                } else {
                    None
                };
                let path = if let Some((p, _, _)) = &legacy_nat {
                    Some(p.clone())
                } else if is_natives_artifact || art.is_some() || l.get("url").is_some() {
                    art.and_then(|a| a.get("path")).and_then(|x| x.as_str()).map(|s| s.to_string())
                        .or_else(|| maven_path(&name, None))
                } else {
                    None
                };
                let mut url = art
                    .and_then(|a| a.get("url"))
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                if let Some((_, _, full)) = &legacy_nat {
                    url = full.clone();
                }
                if url.is_empty() && legacy_nat.as_ref().map(|v| v.2.trim()).unwrap_or("").is_empty() {
                    let repo = l.get("url").and_then(|x| x.as_str()).unwrap_or("https://libraries.minecraft.net/");
                    let base = repo.trim_end_matches('/');
                    if let Some(p) = &path {
                        url = format!("{base}/{p}");
                    }
                }
                let sha1 = art.and_then(|a| a.get("sha1")).and_then(|x| x.as_str()).map(|s| s.to_string());
                let size = art.and_then(|a| a.get("size")).and_then(|x| x.as_u64());
                if path.is_none() || path.as_deref() == Some("") {
                    continue;
                }
                libraries.push(Library { name, path, url, natives: legacy_natives, sha1, size });
            }
        }
    }
    // drop natives artifacts of other platforms (rules already handle most, but keep it safe)
    libraries.retain(|l| match coord_classifier(&l.name) {
        Some(c) if c.starts_with("natives-") => classifier_matches(&c),
        _ => true,
    });
    let mut maven_files = Vec::new();
    for lib in &libraries {
        if let Some(p) = &lib.path {
            if !lib.url.is_empty() {
                maven_files.push((p.clone(), lib.url.clone()));
            }
        }
    }
    let mut main_class = String::new();
    for v in ch {
        if let Some(m) = v.main_class.clone() {
            main_class = m;
            break;
        }
    }
    let mut args = json!({});
    for v in ch.iter().rev() {
        if let Some(a) = v.v.get("arguments") {
            merge_args(&mut args, a);
        }
    }
    let legacy_args = ch
        .iter()
        .find_map(|v| v.v.get("minecraftArguments").and_then(|x| x.as_str()).map(|s| s.to_string()));
    Resolved { libraries, maven_files, main_class, args, legacy_args }
}

fn merge_args(into: &mut Value, a: &Value) {
    for key in ["jvm", "game"] {
        if let Some(j) = a.get(key).and_then(|x| x.as_array()) {
            let obj = into.as_object_mut().unwrap();
            let dst = obj.entry(key.to_string()).or_insert_with(|| json!([]));
            if let Some(arr) = dst.as_array_mut() {
                arr.extend(j.iter().cloned());
            }
        }
    }
}

/// com.example:artifact:1.0[:classifier][@ext] -> com/example/artifact/1.0/artifact-1.0[-classifier].ext
pub fn maven_path(name: &str, classifier: Option<&str>) -> Option<String> {
    let (coords, ext) = match name.split_once('@') {
        Some((c, e)) => (c, e.to_string()),
        None => (name, "jar".to_string()),
    };
    let parts: Vec<&str> = coords.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let (group, artifact, version) = (parts[0], parts[1], parts[2]);
    let classifier = parts.get(3).map(|s| s.to_string()).or_else(|| classifier.map(|s| s.to_string()));
    let gpath = group.replace('.', "/");
    let file = match classifier {
        Some(c) if !c.is_empty() => format!("{artifact}-{version}-{c}.{ext}"),
        _ => format!("{artifact}-{version}.{ext}"),
    };
    Some(format!("{gpath}/{artifact}/{version}/{file}"))
}

pub fn rules_json_allow(rules: &Value, feature_natives_loader: &[&str]) -> bool {
    rules_allow(rules, current_os(), feature_natives_loader)
}
