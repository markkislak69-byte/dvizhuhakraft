//! Microsoft (Minecraft) sign-in.
//!
//! The game's own `authlib` does not log anyone in: it receives the access
//! token, uuid and xuid through the launch arguments and keeps it refreshed for
//! the session. The token has to come from the Microsoft OAuth chain:
//!
//!   device code (live.com) -> Xbox Live user token -> XSTS -> Minecraft token
//!   -> profile
//!
//! Only `MinecraftServices/clientid` (TLS token) is public; the same one the
//! official launcher and other third-party launchers use.
use crate::util::Res;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const CLIENT_ID: &str = "00000000402b5328";
const SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Account {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub xuid: String,
    #[serde(default)]
    pub refresh_token: String,
}

impl Account {
    pub fn is_logged_in(&self) -> bool {
        !self.access_token.is_empty() && !self.uuid.is_empty()
    }
}

static PENDING: Mutex<Option<Account>> = Mutex::new(None);

pub fn path(root: &Path) -> PathBuf {
    root.join("account.json")
}

pub fn load(root: &Path) -> Account {
    crate::util::read_json(&path(root))
        .and_then(|v| serde_json::from_value::<Account>(v).ok())
        .unwrap_or_default()
}

pub fn save(root: &Path, a: &Account) -> Res<()> {
    let v = serde_json::to_value(a).map_err(|e| e.to_string())?;
    crate::util::write_json(&path(root), &v)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path(root), std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn public(a: &Account) -> serde_json::Value {
    serde_json::json!({
        "logged_in": a.is_logged_in(),
        "name": a.name,
        "uuid": a.uuid,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceCodeResp {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
}

#[derive(Deserialize)]
struct TokenResp {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

#[derive(Deserialize)]
struct XblResp {
    #[serde(rename = "Token")]
    token: String,
    #[serde(rename = "DisplayClaims", default)]
    claims: Option<XblClaims>,
}

#[derive(Deserialize, Default)]
struct XblClaims {
    #[serde(default)]
    xui: Vec<serde_json::Value>,
}

impl XblResp {
    fn xuid(&self) -> String {
        self.claims
            .as_ref()
            .and_then(|c| c.xui.first())
            .and_then(|u| u.get("uhs"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    }
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct McLoginResp {
    access_token: String,
}

#[derive(Deserialize)]
struct McProfile {
    id: String,
    name: String,
}

fn json_err(v: &serde_json::Value, what: &str) -> String {
    let msg = v
        .get("error_description")
        .or_else(|| v.get("errorMessage"))
        .or_else(|| v.get("error"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    format!("{what}: {msg}")
}

async fn xbox_then_mc(client: &reqwest::Client, msa: &str) -> Res<Account> {
    // 1. Xbox Live user token.
    let r = client
        .post("https://user.auth.xboxlive.com/user/authenticate")
        .json(&serde_json::json!({
            "Properties": { "AuthMethod": "RPS", "SiteName": "user.auth.xboxlive.com", "RpsTicket": format!("d={msa}") },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }))
        .send()
        .await
        .map_err(|e| format!("Xbox Live: {e}"))?;
    let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
    if v.get("Token").is_none() {
        return Err(json_err(&v, "Xbox Live"));
    }
    let user_token = v["Token"].as_str().unwrap_or_default().to_string();

    // 2. XSTS: the title token Minecraft accepts, carries the xuid.
    let r = client
        .post("https://xsts.auth.xboxlive.com/xsts/authorize")
        .json(&serde_json::json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [user_token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT"
        }))
        .send()
        .await
        .map_err(|e| format!("XSTS: {e}"))?;
    let code = r.status();
    let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
    if v.get("Token").is_none() {
        let xerr = v.get("XErr").and_then(|x| x.as_u64()).unwrap_or(0);
        let hint = match xerr {
            2148916233 => " у аккаунта нет профиля Xbox — создайте его на xbox.com",
            2148916235 => " Xbox Live недоступен в вашем регионе",
            2148916238 => " аккаунт ребёнка — нужна семья в Microsoft",
            _ => "",
        };
        return Err(if code.as_u16() == 401 {
            format!("XSTS: отказ в доступе (XErr {xerr}){hint}")
        } else {
            json_err(&v, "XSTS")
        });
    }
    let xsts: XblResp = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let xuid = xsts.xuid();

    // 3. Minecraft services token.
    let r = client
        .post("https://api.minecraftservices.com/authentication/login_with_xbox")
        .json(&serde_json::json!({
            "identityToken": format!("XBL3.0 x={};{}", xuid, xsts.token)
        }))
        .send()
        .await
        .map_err(|e| format!("Minecraft: {e}"))?;
    let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
    let login: McLoginResp = serde_json::from_value(v.clone()).map_err(|_| json_err(&v, "Minecraft"))?;

    // 4. Profile: verifies the account owns the game and gives the real name.
    let r = client
        .get("https://api.minecraftservices.com/minecraft/profile")
        .bearer_auth(&login.access_token)
        .send()
        .await
        .map_err(|e| format!("Профиль: {e}"))?;
    let status = r.status();
    let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(if status.as_u16() == 404 {
            "У аккаунта Microsoft нет купленного Minecraft".into()
        } else {
            json_err(&v, "Профиль")
        });
    }
    let p: McProfile = serde_json::from_value(v).map_err(|e| e.to_string())?;
    Ok(Account {
        name: p.name,
        uuid: p.id,
        access_token: login.access_token,
        xuid,
        refresh_token: String::new(),
    })
}

/// Starts the device-code sign-in; the caller shows the code and then polls
/// `poll`.
pub async fn start(client: reqwest::Client) -> Res<String> {
    *PENDING.lock().unwrap() = None;
    let r = client
        .post("https://login.live.com/oauth20_connect.srf")
        .form(&[
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("response_type", "device_code"),
            ("grant_type", "device_code"),
        ])
        .send()
        .await
        .map_err(|e| format!("Microsoft: {e}"))?;
    let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
    if v.get("device_code").is_none() {
        return Err(json_err(&v, "Microsoft"));
    }
    let d: DeviceCodeResp = serde_json::from_value(v).map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let interval = d.interval.max(5);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(d.expires_in.min(1800));
        let mut first = true;
        loop {
            if !first {
                tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
            }
            first = false;
            if std::time::Instant::now() > deadline {
                return;
            }
            let r = client
                .post("https://login.live.com/oauth20_token.srf")
                .form(&[
                    ("client_id", CLIENT_ID),
                    ("scope", SCOPE),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                    ("device_code", d.device_code.as_str()),
                ])
                .send()
                .await;
            let Ok(r) = r else { continue };
            let Ok(v) = r.json::<serde_json::Value>().await else { continue };
            let t: TokenResp = match serde_json::from_value(v) {
                Ok(t) => t,
                Err(_) => continue,
            };
            if !t.error.is_empty() {
                match t.error.as_str() {
                    // Still waiting for the user in the browser.
                    "authorization_pending" => continue,
                    "slow_down" => {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        continue;
                    }
                    _ => {
                        let _ = t.error_description;
                        return;
                    }
                }
            }
            let Ok(mut acc) = xbox_then_mc(&client, &t.access_token).await else { return };
            acc.refresh_token = t.refresh_token;
            *PENDING.lock().unwrap() = Some(acc);
            return;
        }
    });
    let uri = d.verification_uri;
    Ok(format!("{uri}|{}|{}", d.user_code, d.expires_in))
}

/// Returns the finished account once the user completed sign-in.
pub fn poll(root: &Path) -> Res<Option<serde_json::Value>> {
    let Some(acc) = PENDING.lock().unwrap().take() else {
        return Ok(None);
    };
    save(root, &acc)?;
    Ok(Some(public(&acc)))
}

/// Keeps the stored token fresh between launches with the refresh token.
pub async fn ensure_fresh(client: reqwest::Client, root: PathBuf) -> Res<Option<Account>> {
    let acc = load(&root);
    if !acc.is_logged_in() {
        return Ok(None);
    }
    let msa = match &acc.refresh_token {
        t if t.is_empty() => String::new(),
        t => {
            let r = client
                .post("https://login.live.com/oauth20_token.srf")
                .form(&[
                    ("client_id", CLIENT_ID),
                    ("scope", SCOPE),
                    ("grant_type", "refresh_token"),
                    ("refresh_token", t.as_str()),
                ])
                .send()
                .await;
            match r {
                Ok(r) => match r.json::<TokenResp>().await {
                    Ok(t) if t.error.is_empty() => t.access_token,
                    _ => String::new(),
                },
                Err(_) => String::new(),
            }
        }
    };
    if msa.is_empty() {
        return Ok(Some(acc));
    }
    match xbox_then_mc(&client, &msa).await {
        Ok(mut fresh) => {
            fresh.refresh_token = acc.refresh_token.clone();
            save(&root, &fresh)?;
            Ok(Some(fresh))
        }
        Err(_) => Ok(Some(acc)),
    }
}
