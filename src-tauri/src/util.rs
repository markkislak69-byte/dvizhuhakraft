use std::path::{Path, PathBuf};
use std::time::Duration;

pub type Res<T> = Result<T, String>;

pub fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
        .timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_default()
}

pub fn sha1_hex(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn sha1_file(path: &Path) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    Some(sha1_hex(&data))
}

#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub stage: &'static str,
}

#[derive(Clone, Debug)]
pub struct Task {
    pub url: String,
    pub dest: PathBuf,
    pub size: Option<u64>,
    pub sha1: Option<String>,
    /// always re-download (server packs etc.)
    pub force: bool,
}

pub async fn download_all(
    client: &reqwest::Client,
    tasks: Vec<Task>,
    concurrency: usize,
    mut on: impl FnMut(Progress),
) -> Res<()> {
    // filter those already valid
    let mut todo = Vec::new();
    let mut done = 0u64;
    let total: u64 = tasks.iter().map(|t| t.size.unwrap_or(0)).sum();
    for t in tasks {
        if !t.force && t.dest.exists() {
            let ok = match &t.sha1 {
                Some(s) if !s.is_empty() => sha1_file(&t.dest).as_deref() == Some(s.as_str()),
                _ => {
                    let len = std::fs::metadata(&t.dest).map(|m| m.len()).unwrap_or(0);
                    t.size.map(|s| s == 0 || len == s).unwrap_or(true)
                }
            };
            if ok {
                done += t.size.unwrap_or(0);
                continue;
            }
        }
        todo.push(t);
    }
    on(Progress { done, total, stage: "download" });
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency.max(1)));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Res<u64>>();
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(done));
    let n_jobs = todo.len();
    for t in todo {
        let client = client.clone();
        let sem = sem.clone();
        let tx = tx.clone();
        let counter = counter.clone();
        tokio::spawn(async move {
            let _p = sem.acquire().await;
            let r = one(&client, &t).await;
            match &r {
                Ok(n) => {
                    counter.fetch_add(*n, std::sync::atomic::Ordering::Relaxed);
                }
                Err(_) => {}
            }
            let _ = tx.send(r);
            let _ = &counter;
        });
    }
    drop(tx);
    let mut errors = Vec::new();
    while let Some(r) = rx.recv().await {
        match r {
            Ok(_) => on(Progress {
                done: counter.load(std::sync::atomic::Ordering::Relaxed),
                total,
                stage: "download",
            }),
            Err(e) => errors.push(e),
        }
    }
    // Missing a few obsolete files (twitch-platform, etc.) is fine as long as the
    // game can still start; only a big share of failures is fatal.
    if !errors.is_empty() && errors.len() * 2 > n_jobs {
        return Err(format!("Не удалось скачать {} из {} файлов. Например: {}", errors.len(), n_jobs, errors[0]));
    }
    for ep in &errors {
        eprintln!("warn: {ep}");
    }
    Ok(())
}

async fn one(client: &reqwest::Client, t: &Task) -> Res<u64> {
    let resp = client.get(&t.url).send().await.map_err(|e| format!("{}: {e}", t.url))?;
    if !resp.status().is_success() {
        return Err(format!("{}: HTTP {}", t.url, resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("{}: {e}", t.url))?;
    if let Some(s) = &t.sha1 {
        if !s.is_empty() && &sha1_hex(&bytes) != s {
            return Err(format!("{}: неверная контрольная сумма", t.url));
        }
    }
    if let Some(p) = t.dest.parent() {
        tokio::fs::create_dir_all(p).await.map_err(|e| e.to_string())?;
    }
    let tmp = t.dest.with_extension("part");
    tokio::fs::write(&tmp, &bytes).await.map_err(|e| e.to_string())?;
    tokio::fs::rename(&tmp, &t.dest).await.map_err(|e| e.to_string())?;
    Ok(bytes.len() as u64)
}

pub fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn write_json(path: &Path, v: &serde_json::Value) -> Res<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

pub fn extract_zip(data: &[u8], out: &Path, prefix: &str) -> Res<Vec<String>> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let mut names = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().map(|s| s.to_string()).unwrap_or_default();
        if name.ends_with('/') || f.is_dir() {
            continue;
        }
        if !name.starts_with(prefix) {
            continue;
        }
        let rel = &name[prefix.len()..];
        let dest = out.join(rel);
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        std::fs::write(&dest, buf).map_err(|e| e.to_string())?;
        names.push(rel.to_string());
    }
    Ok(names)
}
