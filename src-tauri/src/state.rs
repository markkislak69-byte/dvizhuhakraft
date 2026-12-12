use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

fn yes() -> bool {
    true
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub username: String,
    #[serde(default)]
    pub nickname_locked: bool,
    pub ram_mb: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub ui_scale: u32,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default)]
    pub skin_path: String,
    #[serde(default)]
    pub skin_model: String,
    pub version: String,
    #[serde(default)]
    pub loader: String,
    /// Language forced into the game: `ru_ru` (default), `en_us` or empty for
    /// whatever the player chose in-game.
    #[serde(default)]
    pub language: String,
    /// Быстрый запуск Forge через ForgeWrapper (без module-layer BootstrapLauncher).
    #[serde(default = "yes")]
    pub fast_launch: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            username: String::new(),
            nickname_locked: false,
            ram_mb: 0,
            width: 0,
            height: 0,
            ui_scale: 0,
            fullscreen: false,
            skin_path: String::new(),
            skin_model: String::new(),
            version: String::new(),
            loader: String::new(),
            language: String::new(),
            fast_launch: true,
        }
    }
}

impl Settings {
    pub fn fixed(mut self) -> Self {
        if self.ram_mb < 1024 {
            self.ram_mb = 4096;
        }
        if self.width < 854 {
            self.width = 1280;
        }
        if self.height < 480 {
            self.height = 720;
        }
        if self.ui_scale < 1 || self.ui_scale > 4 {
            self.ui_scale = 2;
        }
        if self.version.trim().is_empty() {
            self.version = "1.20.1".into();
        }
        if self.loader.trim().is_empty() {
            self.loader = "forge".into();
        }
        if self.username.trim().is_empty() {
            self.username = "Steve".into();
        }
        if self.language.is_empty() {
            self.language = "ru_ru".into();
        }
        if self.skin_model.trim().is_empty() {
            self.skin_model = "classic".into();
        }
        self
    }
}

#[derive(Default)]
pub struct AppState {
    pub current: Mutex<Option<tokio::process::Child>>,
    pub busy: Mutex<bool>,
}

impl AppState {
    pub fn settings_path(root: &std::path::Path) -> PathBuf {
        root.join("settings.json")
    }
    pub fn load_settings(root: &std::path::Path) -> Settings {
        crate::util::read_json(&Self::settings_path(root))
            .and_then(|v| serde_json::from_value::<Settings>(v).ok())
            .unwrap_or_default()
            .fixed()
    }
    pub fn save_settings(root: &std::path::Path, s: &Settings) -> crate::util::Res<()> {
        let v: serde_json::Value = serde_json::to_value(s).map_err(|e| e.to_string())?;
        crate::util::write_json(&Self::settings_path(root), &v)
    }
}

/// Poll the game process for a short while after start: Java was spawned but may
/// die on its first seconds (bad Java, missing library). Report either outcome
/// to the page instead of leaving the cheerful "Игра запущена" in place.
pub fn watch_game(app: AppHandle, pid: u32) {
    tauri::async_runtime::spawn(async move {
        use tauri::Emitter;
        // Minecraft may take longer to load internally, but the launcher reports
        // a successful process start within 3 seconds.
        let mut waited = 0u32;
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            waited += 1;
            let status = {
                let st = app.state::<AppState>();
                let mut cur = st.current.lock().unwrap();
                match cur.as_mut() {
                    None => return,
                    Some(c) => match c.try_wait() {
                        Ok(None) => None,
                        Ok(Some(s)) => Some(Some(s.code())),
                        Err(_) => Some(None),
                    },
                }
            };
            match status {
                Some(code) => {
                    let st = app.state::<AppState>();
                    *st.current.lock().unwrap() = None;
                    let _ = app.emit(
                        "game-exited",
                        serde_json::json!({ "pid": pid, "code": code, "early": waited * 500 < 3_000 }),
                    );
                    return;
                }
                None if waited * 500 >= 3_000 => {
                    let _ = app.emit("game-ready", serde_json::json!({ "pid": pid }));
                    return;
                }
                None => {}
            }
        }
    });
}
