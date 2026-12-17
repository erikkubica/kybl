//! Where on this computer agents may read files to upload and write downloads.
//!
//! Agents reach the local disk only through uploads (reading) and downloads (writing), and only
//! inside the user's home folder or the temporary folder, never in:
//! - a hidden entry right in the home folder (`~/.ssh`, `~/.aws`, `~/.zshrc`, `~/.kybl`...)
//! - `~/Library` (macOS: app settings, login items, keychains) or `~/AppData` (Windows)
//! - Kybl's own folders (connections, settings, the agent settings)
//!
//! Paths are checked after links are resolved (of the part that exists), so a link inside an
//! allowed folder can't lead out of it. A download into an existing link is refused later anyway
//! (`files::local_links`).

use std::path::{Component, Path, PathBuf};

use tauri::{AppHandle, Manager};

#[derive(Clone, Debug)]
pub struct Rules {
    allowed: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    /// the home folder, whose hidden entries are denied
    home: Option<PathBuf>,
}

fn canon(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

impl Rules {
    pub fn for_app(app: &AppHandle) -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(|h| canon(Path::new(&h)));
        let mut allowed: Vec<PathBuf> = home.iter().cloned().collect();
        allowed.push(canon(&std::env::temp_dir()));
        #[cfg(unix)]
        allowed.push(canon(Path::new("/tmp")));
        let mut denied: Vec<PathBuf> = [app.path().app_config_dir(), app.path().app_data_dir(), app.path().app_local_data_dir(), app.path().app_cache_dir()].into_iter().flatten().map(|d| canon(&d)).collect();
        if let Some(h) = &home {
            denied.push(h.join("Library"));
            denied.push(h.join("AppData"));
        }
        Self { allowed, denied, home }
    }

    #[cfg(test)]
    fn new(home: &Path, temp: &Path, denied: &[&Path]) -> Self {
        Self { allowed: vec![home.to_path_buf(), temp.to_path_buf()], denied: denied.iter().map(|p| p.to_path_buf()).chain([home.join("Library"), home.join("AppData")]).collect(), home: Some(home.to_path_buf()) }
    }

    /// The path with links resolved as far as it exists (the rest appended as written).
    fn real(p: &Path) -> PathBuf {
        let mut cur = p.to_path_buf();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        loop {
            if let Ok(c) = cur.canonicalize() {
                let mut out = c;
                for t in tail.iter().rev() {
                    out.push(t);
                }
                return out;
            }
            match (cur.file_name().map(|n| n.to_os_string()), cur.parent()) {
                (Some(n), Some(parent)) => {
                    tail.push(n);
                    cur = parent.to_path_buf();
                }
                _ => return p.to_path_buf(),
            }
        }
    }

    /// Ok when agents may read or write `p` (an absolute path without `.` or `..` parts).
    pub fn check(&self, p: &Path) -> Result<(), String> {
        let no = || {
            format!(
                "Agents can't use {} on this computer. Only files in your home folder (not in hidden folders, Library or AppData, nor Kybl's own) and the temporary folder are open to them.",
                p.display()
            )
        };
        if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
            return Err(no());
        }
        let real = Self::real(p);
        if !self.allowed.iter().any(|a| real.starts_with(a)) {
            return Err(no());
        }
        if self.denied.iter().any(|d| real.starts_with(d)) {
            return Err(no());
        }
        if let Some(home) = &self.home
            && let Ok(rest) = real.strip_prefix(home)
            && let Some(Component::Normal(first)) = rest.components().next()
            && first.to_string_lossy().starts_with('.')
        {
            return Err(no());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_and_temp_only_minus_the_private_parts() {
        let base = std::env::temp_dir().join(format!("kybl-lfs-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        let home = base.join("home");
        let temp = base.join("tmp");
        let kybl = home.join("Library/Application Support/app.kybl.desktop");
        for d in [&home.join("Projects/site"), &home.join(".ssh"), &temp, &kybl] {
            std::fs::create_dir_all(d).unwrap();
        }
        let r = Rules::new(&home, &temp, &[&kybl]);
        assert!(r.check(&home.join("Projects/site/index.html")).is_ok());
        assert!(r.check(&home.join("Projects/new-folder/x.bin")).is_ok(), "not made yet is fine");
        assert!(r.check(&home.join("Projects/.git/config")).is_ok(), "hidden deeper down is a project's own");
        assert!(r.check(&temp.join("a.txt")).is_ok());
        assert!(r.check(&home.join(".ssh/id_ed25519")).is_err());
        assert!(r.check(&home.join(".zshrc")).is_err());
        assert!(r.check(&home.join(".kybl/bin/kybl")).is_err());
        assert!(r.check(&kybl.join("profiles.json")).is_err());
        assert!(r.check(&home.join("Library/LaunchAgents/x.plist")).is_err());
        assert!(r.check(Path::new("/etc/hosts")).is_err());
        assert!(r.check(&home.join("Projects/../.ssh/x")).is_err());
        assert!(r.check(Path::new("relative/x")).is_err());
        #[cfg(unix)]
        {
            // a link inside an allowed folder leading out of it
            std::os::unix::fs::symlink(home.join(".ssh"), home.join("Projects/keys")).unwrap();
            assert!(r.check(&home.join("Projects/keys/id_ed25519")).is_err());
            std::os::unix::fs::symlink("/etc", home.join("Projects/etc")).unwrap();
            assert!(r.check(&home.join("Projects/etc/hosts")).is_err());
        }
        let _ = std::fs::remove_dir_all(base);
    }
}
