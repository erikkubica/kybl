//! What AI agents may do: the user's settings (`agents.json`) and the one rule that turns a
//! connection's access level and an operation into allow, ask or refuse.
//!
//! Agents never see keys or secrets: they ask the running app to act, and the app checks every
//! request here first. The settings change only from Kybl's own Settings page, never over the
//! control socket.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::RwLock,
};

use serde::{Deserialize, Serialize};

/// How far agents may go on one connection.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    /// not even listed to agents
    #[default]
    Off,
    /// list, read, search, download, share links
    Read,
    /// also upload new files, make folders, copy, rename; anything that deletes or replaces
    /// files is asked about in Kybl first
    Write,
    /// everything, deletes and replacing files included, without asking (still logged)
    Full,
}

/// What an operation can do to the files on a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// looks only
    Read,
    /// adds files or folders, never removes or replaces one
    Write,
    /// deletes, or replaces existing files
    Destroy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// shown in Kybl for the user to allow or decline
    Ask,
    Refuse,
}

pub fn decide(access: Access, need: Need) -> Decision {
    match (access, need) {
        (Access::Off, _) => Decision::Refuse,
        (Access::Read, Need::Read) => Decision::Allow,
        (Access::Read, _) => Decision::Refuse,
        (Access::Write, Need::Destroy) => Decision::Ask,
        (Access::Write, _) => Decision::Allow,
        (Access::Full, _) => Decision::Allow,
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentSettings {
    /// the master switch: off, the control socket answers every request with "turned off"
    #[serde(default)]
    pub enabled: bool,
    /// for connections without a level of their own (new ones too)
    #[serde(default = "read")]
    pub default_access: Access,
    /// connection id -> level
    #[serde(default)]
    pub connections: HashMap<String, Access>,
}

fn read() -> Access {
    Access::Read
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self { enabled: false, default_access: Access::Read, connections: HashMap::new() }
    }
}

impl AgentSettings {
    pub fn access(&self, profile_id: &str) -> Access {
        if !self.enabled || profile_id == crate::storage::registry::LOCAL_ID {
            return Access::Off;
        }
        self.connections.get(profile_id).copied().unwrap_or(self.default_access)
    }
}

static CURRENT: RwLock<Option<(PathBuf, AgentSettings)>> = RwLock::new(None);

/// Reads `agents.json` from the app's config folder. A file that can't be read leaves agents
/// turned off: access is never granted by a broken file.
pub fn load(config_dir: &Path) {
    let path = config_dir.join("agents.json");
    let s = std::fs::read(&path).ok().and_then(|raw| serde_json::from_slice::<AgentSettings>(&raw).ok()).unwrap_or_default();
    *CURRENT.write().unwrap() = Some((path, s));
}

pub fn current() -> AgentSettings {
    CURRENT.read().unwrap().as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
}

pub fn save(s: AgentSettings) -> Result<AgentSettings, String> {
    let mut g = CURRENT.write().unwrap();
    let Some((path, cur)) = g.as_mut() else { return Err("Kybl hasn't finished starting.".into()) };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    crate::state::write_atomic(path, &raw).map_err(|e| format!("Couldn't save the agent settings: {e}"))?;
    *cur = s.clone();
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        use Decision::*;
        for need in [Need::Read, Need::Write, Need::Destroy] {
            assert_eq!(decide(Access::Off, need), Refuse);
            assert_eq!(decide(Access::Full, need), Allow);
        }
        assert_eq!(decide(Access::Read, Need::Read), Allow);
        assert_eq!(decide(Access::Read, Need::Write), Refuse);
        assert_eq!(decide(Access::Read, Need::Destroy), Refuse);
        assert_eq!(decide(Access::Write, Need::Write), Allow);
        assert_eq!(decide(Access::Write, Need::Destroy), Ask);
    }

    #[test]
    fn off_unless_enabled_and_never_this_device() {
        let mut s = AgentSettings { default_access: Access::Full, ..Default::default() };
        assert_eq!(s.access("abc"), Access::Off);
        s.enabled = true;
        assert_eq!(s.access("abc"), Access::Full);
        assert_eq!(s.access(crate::storage::registry::LOCAL_ID), Access::Off);
        s.connections.insert("abc".into(), Access::Read);
        assert_eq!(s.access("abc"), Access::Read);
    }

    #[test]
    fn a_broken_or_partial_file_grants_nothing_new() {
        let s: AgentSettings = serde_json::from_str("{}").unwrap();
        assert!(!s.enabled);
        assert_eq!(s.default_access, Access::Read);
        assert!(serde_json::from_str::<AgentSettings>(r#"{"enabled":true,"defaultAccess":"root"}"#).is_err());
    }
}
