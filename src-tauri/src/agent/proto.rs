//! The control socket's wire format, shared by the app (server) and the `kybl` command (client).
//!
//! One JSON object a line each way. Request: `{"id": 1, "method": "ls", "params": {...},
//! "client": "Claude Code"}`. Answer: `{"id": 1, "ok": true, "result": ...}` or
//! `{"id": 1, "ok": false, "error": {"code": "refused", "message": "..."}}`.
//!
//! Where: `~/.kybl/kybl.sock` on macOS and Linux (the folder this account's only), a named pipe
//! `\\.\pipe\kybl-agent-<random>` on Windows (its name in `~/.kybl/pipe`). `KYBL_SOCKET` overrides both (tests, a second copy).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A request line longer than this closes the connection: nothing an agent sends needs more.
pub const MAX_LINE: usize = 1024 * 1024;

#[derive(Serialize, Deserialize, Debug)]
pub struct Request {
    #[serde(default)]
    pub id: serde_json::Value,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ErrorBody {
    /// bad_request | not_found | refused | declined | exists | disabled | failed
    pub code: String,
    pub message: String,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Response {
    #[serde(default)]
    pub id: serde_json::Value,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

/// `~/.kybl` (`%USERPROFILE%\.kybl`): the socket and the `kybl` launcher live here.
pub fn home_dir() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".kybl"))
}

/// The socket path (Unix) or pipe name (Windows).
pub fn socket_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("KYBL_SOCKET").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    // a name nobody can guess, written by the app to a file only this account can read: another
    // user can neither squat it before Kybl starts nor point this account's agents elsewhere
    #[cfg(windows)]
    {
        let name = std::fs::read_to_string(pipe_name_file()?).unwrap_or_default();
        let name = name.trim();
        Some(PathBuf::from(if name.starts_with(r"\\.\pipe\kybl-agent-") { name.to_string() } else { r"\\.\pipe\kybl-agent-none".to_string() }))
    }
    #[cfg(not(windows))]
    {
        home_dir().map(|d| d.join("kybl.sock"))
    }
}

/// Windows: the file holding the running app's pipe name.
#[cfg(windows)]
pub fn pipe_name_file() -> Option<PathBuf> {
    home_dir().map(|d| d.join("pipe"))
}

/// The launcher agents run (`~/.kybl/bin/kybl`, `kybl.cmd` on Windows), kept pointing at the
/// installed app by the app itself.
pub fn launcher_path() -> Option<PathBuf> {
    home_dir().map(|d| d.join("bin").join(if cfg!(windows) { "kybl.cmd" } else { "kybl" }))
}

fn pid_file() -> Option<PathBuf> {
    home_dir().map(|d| d.join("app.pid"))
}

/// Records this app's process id (see [`app_running`]).
pub fn write_pid() {
    if let Some(p) = pid_file() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = crate::state::write_atomic(&p, std::process::id().to_string().as_bytes());
    }
}

/// Removes the record as the app quits, if it is still this app's.
pub fn remove_pid() {
    if let Some(p) = pid_file()
        && std::fs::read_to_string(&p).ok().and_then(|t| t.trim().parse::<u32>().ok()) == Some(std::process::id())
    {
        let _ = std::fs::remove_file(p);
    }
}

/// A Kybl is running (maybe still starting): the recorded process is alive.
pub fn app_running() -> bool {
    let Some(pid) = pid_file().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| t.trim().parse::<u32>().ok()) else { return false };
    if pid == std::process::id() {
        return false;
    }
    alive(pid)
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // signal 0 checks only; EPERM means it exists but belongs to someone else (not ours)
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == STILL_ACTIVE
    }
}

#[cfg(not(any(unix, windows)))]
fn alive(_pid: u32) -> bool {
    false
}
