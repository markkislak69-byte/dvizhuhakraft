use crate::util::{write_json, Res};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const MANIFEST_URLS: &[&str] = &[
    "https://launchermeta.mojang.com/mc/game/version_manifest_v2.json",
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
];

#[derive(Clone, Copy, PartialEq)]
pub enum Channel {
    Release,
    Snapshot,
    Both,
}

#[derive(Clone, serde::Serialize)]
pub struct VersionRow {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub release_time: String,
    pub url: String,
}

#[derive(Clone, serde::Serialize)]
pub struct VersionsList {
    pub latest_release: String,
    pub latest_snapshot: String,
    pub versions: Vec<VersionRow>,
}

fn parse(v: &Value, ch: Channel) -> Option<VersionsList> {
    let latest = v.get("latest")?;
    let items = v.get("versions")?.as_array()?;
    let mut out = Vec::new();
    for it in items {
        let kind = it.get("type")?.as_str()?.to_string();
        let keep = match ch {
            Channel::Both => true,
            Channel::Release => kind == "release",
            Channel::Snapshot => kind == "release" || kind == "snapshot",
        };
        if !keep {
            continue;
        }
        out.push(VersionRow {
            id: it.get("id")?.as_str()?.to_string(),
            kind,
            release_time: it.get("releaseTime").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            url: it.get("url")?.as_str()?.to_string(),
        });
    }
    Some(VersionsList {
        latest_release: latest.get("release").and_then(|x| x.as_str()).unwrap_or("").into(),
        latest_snapshot: latest.get("snapshot").and_then(|x| x.as_str()).unwrap_or("").into(),
        versions: out,
    })
}

pub async fn load(root: &Path, ch: Channel, refresh: bool) -> Res<VersionsList> {
    let cache = root.join("versions").join("version_manifest_v2.json");
    if !refresh {
        if let Some(v) = crate::util::read_json(&cache) {
            if let Some(l) = parse(&v, ch) {
                if !l.versions.is_empty() {
                    return Ok(l);
                }
            }
        }
    }
    let client = crate::util::http();
    let mut last = String::new();
    for u in MANIFEST_URLS {
        match client.get(*u).send().await {
            Ok(r) if r.status().is_success() => match r.json::<Value>().await {
                Ok(v) => {
                    let _ = write_json(&cache, &v);
                    if let Some(l) = parse(&v, ch) {
                        return Ok(l);
                    }
                }
                Err(e) => last = e.to_string(),
            },
            Ok(r) => last = format!("HTTP {}", r.status()),
            Err(e) => last = e.to_string(),
        }
    }
    if let Some(v) = crate::util::read_json(&cache) {
        if let Some(l) = parse(&v, ch) {
            return Ok(l);
        }
    }
    Err(format!("Не удалось получить список версий: {last}"))
}

/// local version ids present in root/versions with a json
pub fn installed(root: &Path) -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root.join("versions")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(n) = e.file_name().to_str().map(|s| s.to_string()) {
                    if p.join(format!("{n}.json")).exists() {
                        v.push(n);
                    }
                }
            }
        }
    }
    v.sort();
    v
}

pub fn version_dir(root: &Path, id: &str) -> PathBuf {
    root.join("versions").join(id)
}
