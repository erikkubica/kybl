//! What agents did, for Settings → AI agents, in the app's data folder (one JSON object a line):
//! - `agent-activity.jsonl`: what agents did to files (uploads, downloads, deletes, moves, share
//!   links, reads) and what the user turned down
//! - `agent-other.jsonl`: refusals, errors and cancelled requests
//!
//! Each file is bounded: past its limit it moves aside to `.1` (one older file kept) and a new one
//! starts. The two are apart so a flood of junk requests can't push changes out of the record.

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};

const CHANGES_MAX: u64 = 2 * 1024 * 1024;
const OTHER_MAX: u64 = 256 * 1024;
const CHANGES: &str = "agent-activity.jsonl";
const OTHER: &str = "agent-other.jsonl";

/// Requests that touch files: kept in the changes file.
pub fn is_change(method: &str) -> bool {
    matches!(method, "upload" | "download" | "mkdir" | "cp" | "mv" | "rm" | "share" | "cat")
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// milliseconds since the epoch
    pub at: i64,
    /// what the agent says it is (not proven: any program can say anything)
    pub client: String,
    pub method: String,
    /// connection name, root and path(s), as shown to people
    pub target: String,
    /// ok | refused | declined | cancelled | error
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The data folder.
static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn init(data_dir: &Path) {
    *DIR.lock().unwrap() = Some(data_dir.to_path_buf());
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Appends one entry. Logging never fails a request: a full disk only loses the line.
pub fn record(e: &Entry) {
    let g = DIR.lock().unwrap();
    let Some(dir) = g.as_ref() else { return };
    // only what happened (or the user turned down) is a change: attempts that failed or were
    // refused go with the rest, so they can't push real changes out of the record
    let change = is_change(&e.method) && matches!(e.outcome.as_str(), "ok" | "declined");
    let (name, max) = if change { (CHANGES, CHANGES_MAX) } else { (OTHER, OTHER_MAX) };
    let _ = append(&dir.join(name), e, max);
}

fn append(path: &Path, e: &Entry, max: u64) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > max {
        let _ = std::fs::rename(path, path.with_extension("jsonl.1"));
    }
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    let mut line = serde_json::to_vec(e).map_err(std::io::Error::other)?;
    line.push(b'\n');
    f.write_all(&line)
}

/// The latest `limit` entries, newest first.
fn read_file(path: &Path, limit: usize) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for p in [path.to_path_buf(), path.with_extension("jsonl.1")] {
        let Ok(raw) = std::fs::read_to_string(&p) else { continue };
        let mut these: Vec<Entry> = raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        these.reverse();
        out.extend(these);
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// The latest `limit` entries of both files, newest first.
pub fn recent(limit: usize) -> Vec<Entry> {
    let g = DIR.lock().unwrap();
    let Some(dir) = g.as_ref() else { return vec![] };
    let mut out = read_file(&dir.join(CHANGES), limit);
    out.extend(read_file(&dir.join(OTHER), limit));
    out.sort_by_key(|e| std::cmp::Reverse(e.at));
    out.truncate(limit);
    out
}

pub fn clear() {
    let g = DIR.lock().unwrap();
    if let Some(dir) = g.as_ref() {
        for name in [CHANGES, OTHER] {
            let p = dir.join(name);
            let _ = std::fs::remove_file(&p);
            let _ = std::fs::remove_file(p.with_extension("jsonl.1"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_rotates_and_reads_newest_first() {
        let dir = std::env::temp_dir().join(format!("kybl-audit-{}", uuid::Uuid::new_v4().simple()));
        *DIR.lock().unwrap() = Some(dir.clone());
        let e = |n: usize, method: &str, outcome: &str| Entry { at: n as i64, client: "t".into(), method: method.into(), target: "x".repeat(2000), outcome: outcome.into(), detail: None };
        record(&e(1, "rm", "ok"));
        // a flood of refusals rotates its own file, never the changes
        for n in 2..800 {
            record(&e(n, "ls", "refused"));
        }
        assert!(dir.join(OTHER).with_extension("jsonl.1").exists(), "moved aside past the limit");
        assert!(std::fs::metadata(dir.join(OTHER)).unwrap().len() <= OTHER_MAX + 4096);
        assert_eq!(read_file(&dir.join(CHANGES), 10).len(), 1, "the delete is still on record");
        record(&e(900, "upload", "declined"));
        let r = recent(3);
        assert_eq!(r.iter().map(|e| e.at).collect::<Vec<_>>(), vec![900, 799, 798]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
