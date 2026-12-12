//! Discord Rich Presence over the local Discord IPC socket.
//!
//! Discord only shows an activity for a known "application", so the RPC client
//! connects with the launcher's own Discord application id (see `APP_ID`).
//!
//! The client lives on a background thread: the frontend pushes the desired
//! activity and the thread reuses the connection across updates, dropping it as
//! soon as Discord closes so the next push reconnects.
use crate::util::Res;
use discord_rich_presence::activity::{Activity, Assets, Button, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::OnceLock;
use std::time::Duration;

/// Public launcher icon (Discord RPC fetches asset images over HTTPS).
const LARGE_IMAGE: &str = "https://raw.githubusercontent.com/markkislak69-byte/dvizhuhakraft/main/icon.png";
const LARGE_TEXT: &str = "Движуха Kraft";
/// The launcher's Discord application (Rich Presence client).
const APP_ID: &str = "1576040130274271272";
/// Discord renders application names in lower case ("Движухаkraft"); these
/// entries make the presence card read "ДвижухаKraft" exactly.
const BUTTON_LABEL: &str = "ДвижухаKraft";
const RECONNECT: Duration = Duration::from_secs(15);

/// A single activity update, as pushed from the UI.
#[derive(Clone)]
pub struct Update {
    /// Player nickname shown in the launcher (Discord shows the Discord name).
    pub nick: String,
    /// Selected game mode, e.g. "Захват точки".
    pub mode: String,
    /// `lobby`, `launching` or `playing`.
    pub stage: String,
    /// Unix seconds when the current stage started.
    pub started_at: i64,
}

fn sender() -> &'static Sender<Update> {
    static TX: OnceLock<Sender<Update>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Update>();
        std::thread::Builder::new()
            .name("discord-rpc".into())
            .spawn(move || run(rx))
            .ok();
        tx
    })
}

fn app_id() -> String {
    let configured = crate::paths::root()
        .ok()
        .and_then(|root| crate::util::read_json(&root.join("presence.json")))
        .and_then(|v| {
            v.get("app_id")
                .and_then(|s| s.as_str())
                .map(str::to_string)
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()));
    configured.unwrap_or_else(|| APP_ID.to_string())
}

fn build(update: &Update) -> Activity<'static> {
    // The card must read "Движуха" — the link label renders that verbatim,
    // because Discord rewrites the application name to lower case.
    let mut activity = Activity::new()
        .details(BUTTON_LABEL)
        .assets(
            Assets::new()
                .large_image(LARGE_IMAGE)
                .large_text(LARGE_TEXT),
        )
        .timestamps(Timestamps::new().start(update.started_at * 1000))
        .buttons(vec![Button::new("ДвижухаKraft", "https://github.com/markkislak69-byte/dvizhuhakraft")]);
    match update.stage.as_str() {
        "launching" => {
            activity = activity.state(match update.mode.trim() {
                "" => "Запускает Minecraft".to_string(),
                mode => format!("Запускает Minecraft · {mode}"),
            });
        }
        "playing" => {
            let nick = update.nick.trim();
            let who = if nick.is_empty() {
                "Играет на сервере".to_string()
            } else {
                format!("Играет: {nick}")
            };
            activity = activity.state(match update.mode.trim() {
                "" => who,
                mode => format!("{who} · {mode}"),
            });
        }
        _ => {
            // Lobby: just the launcher — no game mode until one is launched.
            activity = activity.state("В лобби лаунчера");
        }
    }
    activity
}

fn push(nick: &str, mode: &str, stage: &str) {
    let _ = sender().send(Update {
        nick: nick.to_string(),
        mode: mode.to_string(),
        stage: stage.to_string(),
        started_at: now(),
    });
}

/// Lobby: the card shows only the launcher, never a game mode.
pub fn set_base(nick: &str) {
    push(nick, "", "lobby");
}

/// A mode was launched: the card now shows that mode.
pub fn set_launching(nick: &str, mode: &str) {
    push(nick, mode, "launching");
}

pub fn set_playing(nick: &str, mode: &str) {
    push(nick, mode, "playing");
}

fn run(rx: mpsc::Receiver<Update>) {
    let mut client: Option<DiscordIpcClient> = None;
    let mut pending = true;
    // Last pushed activity: re-sent on the reconnect ticks so a late-started
    // Discord still gets the current state.
    let mut last: Option<Update> = None;
    loop {
        let update = match rx.recv_timeout(RECONNECT) {
            Ok(u) => {
                pending = true;
                Some(u)
            }
            Err(RecvTimeoutError::Timeout) => last.as_ref().cloned(),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if update.is_none() && !pending {
            continue;
        }
        let Some(update) = update else { continue };
        last = Some(update.clone());
        if update.stage == "off" {
            if let Some(mut c) = client.take() {
                let _ = c.close();
            }
            pending = false;
            continue;
        }
        let activity = build(&update);
        let mut result = Err(());
        if let Some(c) = client.as_mut() {
            result = c.set_activity(activity.clone()).map_err(|_| ());
        }
        if result.is_err() {
            // Not connected yet, or Discord was restarted: rebuild from scratch.
            if let Some(mut old) = client.take() {
                let _ = old.close();
            }
            let mut fresh = DiscordIpcClient::new(app_id());
            if fresh.connect().is_ok() && fresh.set_activity(activity).is_ok() {
                client = Some(fresh);
                result = Ok(());
            }
        }
        if result.is_err() {
            // Discord not running — retry on the next push or timeout tick.
            pending = true;
        } else {
            pending = false;
        }
    }
}

#[tauri::command]
pub fn rpc_set_activity(nick: Option<String>, mode: Option<String>, stage: Option<String>, started_at: Option<i64>) -> Res<()> {
    let _ = sender().send(Update {
        nick: nick.unwrap_or_default(),
        mode: mode.unwrap_or_default(),
        stage: stage.unwrap_or_else(|| "lobby".into()),
        started_at: started_at.unwrap_or_else(now),
    });
    Ok(())
}

#[tauri::command]
pub fn rpc_clear() -> Res<()> {
    let _ = sender().send(Update {
        nick: String::new(),
        mode: String::new(),
        stage: "off".into(),
        started_at: now(),
    });
    Ok(())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
