//! Connecting AI agent apps to Kybl, from Settings → AI agents, only when the user asks:
//!
//! - the launcher `~/.kybl/bin/kybl`: a two-line script that runs this app's binary as the `kybl`
//!   command; kept pointing at the installed app on every start
//! - Claude Code and Codex: the Kybl skill (`skill.md`) in their skills folder
//! - Claude Desktop and Cursor: a `kybl` entry in their MCP server list, running `kybl mcp`
//!
//! Other apps' files are touched carefully: only Kybl's own entry changes, a file that isn't
//! valid JSON is never rewritten, the first change keeps a copy (`.kybl-backup`), and removing
//! takes out only what Kybl put there.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Value};

use super::proto;

pub const SKILL: &str = include_str!("skill.md");
const SKILL_MARK: &str = "kybl-skill";

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Integration {
    pub id: &'static str,
    pub name: &'static str,
    /// "skill" or "mcp"
    pub how: &'static str,
    /// the app looks installed on this computer
    pub detected: bool,
    pub installed: bool,
    /// the file Kybl writes or edits
    pub path: String,
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(PathBuf::from)
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn claude_code_dir() -> Option<PathBuf> {
    env_dir("CLAUDE_CONFIG_DIR").or_else(|| home().map(|h| h.join(".claude")))
}

fn codex_dir() -> Option<PathBuf> {
    env_dir("CODEX_HOME").or_else(|| home().map(|h| h.join(".codex")))
}

fn claude_desktop_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    return home().map(|h| h.join("Library/Application Support/Claude"));
    #[cfg(windows)]
    return env_dir("APPDATA").map(|a| a.join("Claude"));
    #[cfg(not(any(target_os = "macos", windows)))]
    return env_dir("XDG_CONFIG_HOME").or_else(|| home().map(|h| h.join(".config"))).map(|c| c.join("Claude"));
}

fn cursor_dir() -> Option<PathBuf> {
    home().map(|h| h.join(".cursor"))
}

struct Spec {
    id: &'static str,
    name: &'static str,
    how: &'static str,
    /// the app's own folder: present means installed
    dir: fn() -> Option<PathBuf>,
    /// the file Kybl writes (skill) or edits (MCP list), below `dir`
    file: &'static [&'static str],
}

const SPECS: [Spec; 4] = [
    Spec { id: "claude-code", name: "Claude Code", how: "skill", dir: claude_code_dir, file: &["skills", "kybl", "SKILL.md"] },
    Spec { id: "codex", name: "Codex", how: "skill", dir: codex_dir, file: &["skills", "kybl", "SKILL.md"] },
    Spec { id: "claude-desktop", name: "Claude Desktop", how: "mcp", dir: claude_desktop_dir, file: &["claude_desktop_config.json"] },
    Spec { id: "cursor", name: "Cursor", how: "mcp", dir: cursor_dir, file: &["mcp.json"] },
];

fn file_of(s: &Spec) -> Option<PathBuf> {
    let mut p = (s.dir)()?;
    for part in s.file {
        p.push(part);
    }
    Some(p)
}

fn is_installed(s: &Spec, path: &Path) -> bool {
    match s.how {
        "skill" => std::fs::read_to_string(path).is_ok_and(|t| t.contains(SKILL_MARK)),
        _ => read_json(path).ok().flatten().is_some_and(|v| v.pointer("/mcpServers/kybl").is_some()),
    }
}

pub fn list() -> Vec<Integration> {
    SPECS
        .iter()
        .filter_map(|s| {
            let path = file_of(s)?;
            Some(Integration {
                id: s.id,
                name: s.name,
                how: s.how,
                detected: (s.dir)().is_some_and(|d| d.is_dir()),
                installed: is_installed(s, &path),
                path: path.to_string_lossy().into_owned(),
            })
        })
        .collect()
}

/// Connects (`on`) or disconnects one app.
pub fn set(id: &str, on: bool) -> Result<Vec<Integration>, String> {
    let s = SPECS.iter().find(|s| s.id == id).ok_or("Unknown app")?;
    let path = file_of(s).ok_or("No home folder")?;
    if on {
        ensure_launcher(true)?;
    }
    match (s.how, on) {
        ("skill", true) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
            }
            // someone's own skill called "kybl" is left alone
            if path.exists() && !is_installed(s, &path) {
                return Err(format!("{} already exists and isn't Kybl's: it was left as it is.", path.display()));
            }
            crate::state::write_atomic(&path, SKILL.as_bytes()).map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
        }
        ("skill", false) => {
            if is_installed(s, &path) {
                std::fs::remove_file(&path).map_err(|e| format!("Couldn't remove {}: {e}", path.display()))?;
                if let Some(dir) = path.parent() {
                    // only if empty: anything the user added there stays
                    let _ = std::fs::remove_dir(dir);
                }
            }
        }
        (_, on) => edit_mcp(&path, on)?,
    }
    Ok(list())
}

fn read_json(path: &Path) -> Result<Option<Value>, String> {
    match std::fs::read(path) {
        Ok(raw) if raw.iter().all(u8::is_ascii_whitespace) => Ok(None),
        Ok(raw) => serde_json::from_slice(&raw).map(Some).map_err(|e| format!("{} isn't valid JSON ({e}), so Kybl left it alone. Fix or remove it, then try again.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Couldn't read {}: {e}", path.display())),
    }
}

/// The MCP entry: the launcher running `kybl mcp` (on Windows the app itself: a `.cmd` can't be
/// started without a shell by the apps that read these files).
fn mcp_entry() -> Result<Value, String> {
    let cmd = if cfg!(windows) { app_exe()? } else { proto::launcher_path().ok_or("No home folder")? };
    Ok(json!({ "command": cmd.to_string_lossy(), "args": ["mcp"] }))
}

/// This app's binary as it should be recorded: the AppImage itself rather than its per-run mount,
/// and on Windows without the `\\?\` prefix `canonicalize` adds.
fn app_exe() -> Result<PathBuf, String> {
    if let Some(img) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(img));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let s = exe.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => exe,
    })
}

/// Where to write `path`: the file a link points to (a config kept in a dotfiles folder stays a
/// link), else the path itself.
fn write_target(path: &Path) -> PathBuf {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => path.canonicalize().unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    }
}

fn edit_mcp(path: &Path, on: bool) -> Result<(), String> {
    let before = read_json(path)?;
    let mut v = before.clone().unwrap_or_else(|| json!({}));
    let Some(obj) = v.as_object_mut() else { return Err(format!("{} doesn't hold a JSON object, so Kybl left it alone.", path.display())) };
    if on {
        let servers = obj.entry("mcpServers").or_insert_with(|| json!({}));
        let Some(servers) = servers.as_object_mut() else { return Err(format!("\"mcpServers\" in {} isn't an object, so Kybl left it alone.", path.display())) };
        servers.insert("kybl".into(), mcp_entry()?);
    } else {
        let Some(servers) = obj.get_mut("mcpServers").and_then(Value::as_object_mut) else { return Ok(()) };
        if servers.remove("kybl").is_none() {
            return Ok(());
        }
    }
    if Some(&v) == before.as_ref() {
        return Ok(());
    }
    // the file as it was before Kybl first changed it
    if before.is_some() {
        let backup = path.with_extension("json.kybl-backup");
        if !backup.exists() {
            std::fs::copy(path, &backup).map_err(|e| format!("Couldn't keep a copy of {}: {e}", path.display()))?;
        }
    } else if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
    }
    let raw = serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?;
    crate::state::write_atomic(&write_target(path), &raw).map_err(|e| format!("Couldn't write {}: {e}", path.display()))
}

/// The launcher's text for `exe`.
fn launcher_text(exe: &Path) -> String {
    let e = exe.to_string_lossy();
    if cfg!(windows) {
        // % starts a variable in a batch file, even inside quotes
        format!("@echo off\r\n\"{}\" %*\r\n", e.replace('%', "%%"))
    } else {
        // single quotes: the path is taken as it is ('\'' for a quote inside it)
        format!("#!/bin/sh\n# Kybl's command line, kept up to date by Kybl\nexec '{}' \"$@\"\n", e.replace('\'', "'\\''"))
    }
}

/// The binary a launcher runs, read back from its text.
fn launcher_target(text: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        let line = text.lines().find(|l| l.starts_with('"'))?;
        Some(PathBuf::from(line[1..].split('"').next()?.replace("%%", "%")))
    } else {
        let line = text.lines().find(|l| l.starts_with("exec '"))?;
        let body = &line[6..line.rfind("' \"$@\"")?];
        Some(PathBuf::from(body.replace("'\\''", "'")))
    }
}

/// A build run from the source tree (`target/debug`): it doesn't take the launcher over from
/// an installed app.
fn is_dev_build(exe: &Path) -> bool {
    let s = exe.to_string_lossy();
    s.contains("/target/debug/") || s.contains("/target/release/") || s.contains("\\target\\debug\\") || s.contains("\\target\\release\\")
}

/// Points the launcher at this app. On start (`force` false) it is only written when it is
/// missing a target (an older install was moved or deleted) or already points here, so a dev
/// build never takes it over from the installed app. Connecting an app (`force`) writes it.
pub fn ensure_launcher(force: bool) -> Result<(), String> {
    let exe = app_exe()?;
    let path = proto::launcher_path().ok_or("No home folder")?;
    let old = std::fs::read_to_string(&path).ok();
    let want = launcher_text(&exe);
    if old.as_deref() == Some(want.as_str()) {
        return Ok(());
    }
    // on start, only a launcher whose app is gone (moved, deleted, an older install) is taken
    // over: one never made waits for the user to connect an app, one pointing at another live
    // install stays, and a dev build takes nothing over
    let stale = old.as_deref().and_then(launcher_target).is_none_or(|t| !t.exists());
    if !force && (old.is_none() || !stale || is_dev_build(&exe)) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
    }
    crate::state::write_atomic(&path, want.as_bytes()).map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Brings installed skills up to date with this build's text, so agents learn new commands, and
/// (Windows) MCP entries to where the app is now.
pub fn refresh_skills() {
    if cfg!(windows) {
        for s in SPECS.iter().filter(|s| s.how == "mcp") {
            if let Some(p) = file_of(s)
                && is_installed(s, &p)
                && let (Ok(Some(v)), Ok(want)) = (read_json(&p), mcp_entry())
                && v.pointer("/mcpServers/kybl") != Some(&want)
            {
                let _ = edit_mcp(&p, true);
            }
        }
    }
    for s in SPECS.iter().filter(|s| s.how == "skill") {
        if let Some(p) = file_of(s)
            && is_installed(s, &p)
            && std::fs::read_to_string(&p).ok().as_deref() != Some(SKILL)
        {
            let _ = crate::state::write_atomic(&p, SKILL.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_round_trips_odd_paths() {
        for p in ["/Applications/Kybl.app/Contents/MacOS/kybl", "/Users/o'neil/Apps/Kybl.app/Contents/MacOS/kybl", "/tmp/a b/kybl"] {
            if cfg!(windows) {
                continue;
            }
            let t = launcher_text(Path::new(p));
            assert_eq!(launcher_target(&t), Some(PathBuf::from(p)), "{t}");
        }
    }

    #[test]
    fn launcher_runs_with_arguments() {
        if cfg!(windows) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("kybl-launch-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let l = dir.join("kybl");
        std::fs::write(&l, launcher_text(Path::new("/bin/echo"))).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&l).args(["a b", "$HOME", "'q'"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "a b $HOME 'q'\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mcp_list_edits_only_kybl_and_keeps_a_copy() {
        let dir = std::env::temp_dir().join(format!("kybl-mcp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("mcp.json");
        std::fs::write(&f, r#"{"mcpServers":{"other":{"command":"x"}},"theme":"dark"}"#).unwrap();
        edit_mcp(&f, true).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["mcpServers"]["kybl"]["args"][0], "mcp");
        assert!(f.with_extension("json.kybl-backup").exists());
        edit_mcp(&f, false).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert!(v["mcpServers"].get("kybl").is_none());
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        // a broken file is never rewritten
        std::fs::write(&f, "{ not json").unwrap();
        assert!(edit_mcp(&f, true).is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{ not json");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_skill_carries_its_mark() {
        assert!(SKILL.starts_with("---\nname: kybl\n"));
        assert!(SKILL.contains(SKILL_MARK));
    }
}
