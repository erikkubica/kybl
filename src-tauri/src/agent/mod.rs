//! AI agents (Claude Code, Codex, Claude Desktop, Cursor...) working with the user's files
//! through Kybl, without ever holding their keys.
//!
//! - `server`: the control socket the running app listens on
//! - `ops`: the requests agents can make, each checked by `policy` and logged by `audit`
//! - `approval`: deletes and replacing files asked about in Kybl first
//! - `cli` / `mcp`: the `kybl` command (this same binary) and its MCP server mode
//! - `integrate`: Settings → AI agents connecting the agent apps

mod approval;
mod audit;
pub mod cli;
mod integrate;
mod localfs;
mod mcp;
mod ops;
mod policy;
mod proto;
mod server;

use tauri::{AppHandle, Manager};

pub use policy::AgentSettings;

/// Reads the settings and starts listening. The socket is up even while agents are turned off,
/// so the `kybl` command can say so instead of failing to connect.
pub fn setup(app: &AppHandle) {
    if let Ok(dir) = app.path().app_config_dir() {
        policy::load(&dir);
    }
    if let Ok(dir) = app.path().app_data_dir() {
        audit::init(&dir);
    }
    // written before the socket is up: the `kybl` command waits for this Kybl rather than
    // starting a second one while it starts
    proto::write_pid();
    let _ = integrate::ensure_launcher(false);
    integrate::refresh_skills();
    #[cfg(debug_assertions)]
    e2e_seed(app);
    server::start(app.clone());
}

/// Debug builds only (compiled out of releases): `KYBL_E2E_S3=<profile id>|<secret>` gives the
/// saved S3 connection a client up front and an empty secret store, so the end-to-end script
/// (scripts/agent-e2e.sh, run with a throwaway HOME) never reads or writes the keychain.
#[cfg(debug_assertions)]
fn e2e_seed(app: &AppHandle) {
    let Ok(spec) = std::env::var("KYBL_E2E_S3") else { return };
    let Some((id, secret)) = spec.split_once('|') else { return };
    let state = app.state::<crate::state::AppState>();
    let Some(p) = crate::state::load_profiles(app).ok().and_then(|ps| ps.into_iter().find(|p| p.id == id)) else { return };
    let client = crate::state::build_client(&p, secret);
    // other connections' passwords (`KYBL_E2E_SECRETS='{"dav":"pw"}'`), in the secret store
    // from the start so nothing falls back to the keychain
    let extra: std::collections::HashMap<String, String> = std::env::var("KYBL_E2E_SECRETS").ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    tauri::async_runtime::block_on(async {
        *state.secrets.lock().await = Some(extra.into_iter().collect());
        state.clients.lock().await.insert(id.to_string(), client);
    });
}

/// As the app quits.
pub fn shutdown() {
    server::stop();
    proto::remove_pid();
}

#[tauri::command]
pub fn agent_settings() -> AgentSettings {
    policy::current()
}

#[tauri::command]
pub fn agent_settings_save(settings: AgentSettings) -> Result<AgentSettings, String> {
    policy::save(settings)
}

#[tauri::command]
pub fn agent_activity(limit: Option<usize>) -> Vec<audit::Entry> {
    audit::recent(limit.unwrap_or(100).min(1000))
}

#[tauri::command]
pub fn agent_activity_clear() {
    audit::clear();
}

#[tauri::command]
pub fn agent_pending() -> Vec<approval::Question> {
    approval::pending()
}

#[tauri::command]
pub fn agent_approval_answer(id: String, allow: bool) -> bool {
    approval::answer(&id, allow)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Integrations {
    apps: Vec<integrate::Integration>,
    /// the command agents run
    launcher: Option<String>,
    launcher_ready: bool,
}

fn integrations_now() -> Integrations {
    let l = proto::launcher_path();
    Integrations { apps: integrate::list(), launcher_ready: l.as_ref().is_some_and(|p| p.exists()), launcher: l.map(|p| p.to_string_lossy().into_owned()) }
}

#[tauri::command]
pub async fn agent_integrations() -> Integrations {
    tokio::task::spawn_blocking(integrations_now).await.unwrap_or_else(|_| Integrations { apps: vec![], launcher: None, launcher_ready: false })
}

#[tauri::command]
pub async fn agent_integration_set(id: String, on: bool) -> Result<Integrations, String> {
    tokio::task::spawn_blocking(move || integrate::set(&id, on).map(|_| integrations_now())).await.map_err(|e| e.to_string())?
}

/// Writes the launcher without connecting any app (for "Copy command").
#[tauri::command]
pub async fn agent_launcher_install() -> Result<Integrations, String> {
    tokio::task::spawn_blocking(|| integrate::ensure_launcher(true).map(|_| integrations_now())).await.map_err(|e| e.to_string())?
}

/// For terminal panes: what `KYBL_CLI` is set to.
pub fn launcher_for_terminals() -> Option<String> {
    proto::launcher_path().filter(|p| p.exists()).map(|p| p.to_string_lossy().into_owned())
}
