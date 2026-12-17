//! What agents can ask for. Each request names its place (a connection, a root such as a bucket,
//! a path), is checked against the user's access levels (`policy`), may be asked about in Kybl
//! (`approval`), and then runs through the very commands the app's own buttons use, so agents
//! get the same checks, retries, verification and the transfer list.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Listener, Manager};
use tokio::sync::watch;

use super::{
    approval::{self, Answer},
    audit,
    policy::{self, Access, Decision, Need},
    proto::ErrorBody,
};
use crate::{
    state::{AppState, Profile},
    storage::{registry::LOCAL_ID, ConnKind},
};

/// One request being served.
pub struct Ctx {
    pub app: AppHandle,
    pub client: String,
    /// set when the agent hangs up
    pub closed: watch::Receiver<bool>,
}

#[derive(Debug)]
pub struct OpError {
    pub code: &'static str,
    pub message: String,
}

impl OpError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
    fn bad(message: impl Into<String>) -> Self {
        Self::new("bad_request", message)
    }
    fn failed(message: impl Into<String>) -> Self {
        // the storage errors carry "plain sentence\n\ntechnical details": both go to the agent
        Self::new("failed", message)
    }
    pub fn body(&self) -> ErrorBody {
        ErrorBody { code: self.code.into(), message: self.message.clone() }
    }
}

type OpResult = Result<Value, OpError>;

/// The most files one upload, download or delete request may cover.
const MAX_ITEMS: usize = 10_000;
/// Text read back to an agent at most (a bigger file comes back cut off, and says so).
const MAX_TEXT: usize = 4 * 1024 * 1024;
/// Share links last a week at most (S3's own limit for presigned links).
const MAX_SHARE_SECS: u64 = 7 * 24 * 3600;

// ------------------------------------------------------------------ places

/// A connection the agent may see, with its level.
struct Conn {
    profile: Profile,
    access: Access,
}

impl Conn {
    fn label(&self) -> &str {
        &self.profile.name
    }
}

/// A place: connection, root, path inside the root ("" is the root itself, folders end with /).
struct Place {
    conn: Conn,
    root: String,
    path: String,
    /// a connection with one root and no root names (servers, Dropbox): `conn:path`
    single: bool,
}

impl Place {
    fn show(&self) -> String {
        if self.single { format!("{}:{}", self.conn.profile.name, self.path) } else { show(&self.conn.profile.name, &self.root, &self.path) }
    }
    /// The root itself as people write it ("Prod:bucket/", "Server:").
    fn show_root(&self) -> String {
        if self.single { format!("{}:", self.conn.profile.name) } else { show(&self.conn.profile.name, &self.root, "") }
    }
}

fn show(conn: &str, root: &str, path: &str) -> String {
    if root.is_empty() { conn.to_string() } else { format!("{conn}:{root}/{path}") }
}

fn allowed_profiles(app: &AppHandle) -> Result<Vec<Conn>, OpError> {
    let s = policy::current();
    let profiles = crate::state::load_profiles(app).map_err(OpError::failed)?;
    Ok(profiles
        .into_iter()
        .filter(|p| p.id != LOCAL_ID && p.kind != ConnKind::Local && p.kind != ConnKind::Unknown)
        .map(|p| Conn { access: s.access(&p.id), profile: p })
        .filter(|c| c.access != Access::Off)
        .collect())
}

/// Finds a connection by id, or by name (any case). A connection agents may not see is "not
/// found", the same as one that doesn't exist: agents learn nothing about it.
fn find_conn(app: &AppHandle, name: &str) -> Result<Conn, OpError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(OpError::bad("Name a connection (`kybl connections` lists them)."));
    }
    let mut all = allowed_profiles(app)?;
    if let Some(i) = all.iter().position(|c| c.profile.id == name) {
        return Ok(all.swap_remove(i));
    }
    let mut hits: Vec<Conn> = all.into_iter().filter(|c| c.profile.name.eq_ignore_ascii_case(name)).collect();
    match hits.len() {
        1 => Ok(hits.remove(0)),
        0 => Err(OpError::new("not_found", format!("No connection \"{name}\" that agents may use. `kybl connections` lists the ones they may; the others are turned off in Kybl → Settings → AI agents."))),
        _ => Err(OpError::bad(format!(
            "Several connections are called \"{name}\": use the id instead ({}).",
            hits.iter().map(|c| c.profile.id.as_str()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

/// Splits `conn:root/path` where the connection's name may itself hold a colon: the longest
/// connection name (or id) followed by ":" wins.
fn split_location(app: &AppHandle, loc: &str) -> Result<(Conn, String), OpError> {
    let loc = loc.trim();
    let all = allowed_profiles(app)?;
    let mut best: Option<(usize, String)> = None;
    for c in &all {
        for key in [c.profile.id.as_str(), c.profile.name.as_str()] {
            let n = key.len();
            if n > 0 && loc.len() > n && loc.is_char_boundary(n) && loc[..n].eq_ignore_ascii_case(key) && loc.as_bytes()[n] == b':' && best.as_ref().is_none_or(|(m, _)| n > *m) {
                best = Some((n, key.to_string()));
            }
        }
    }
    match best {
        Some((n, key)) => Ok((find_conn(app, &key)?, loc[n + 1..].to_string())),
        // no colon at all: the whole thing is a connection
        None if !loc.contains(':') => Ok((find_conn(app, loc)?, String::new())),
        None => Err(OpError::new("not_found", format!("No connection that agents may use matches \"{loc}\". Write places as connection:root/path (`kybl connections` lists the connections)."))),
    }
}

/// Checks a path for what no request should carry.
fn clean_path(p: &str) -> Result<String, OpError> {
    if p.contains('\0') || p.chars().any(|c| c.is_control()) {
        return Err(OpError::bad("Paths can't hold control characters."));
    }
    let p = p.trim_start_matches('/');
    if p.split('/').any(|s| s == ".." || s == ".") {
        return Err(OpError::bad("Paths can't hold \".\" or \"..\" parts: write the full path from the root."));
    }
    Ok(p.to_string())
}

/// A connection's roots as (id, name), kept a minute so a request naming several places (or an
/// agent listing folder after folder) doesn't ask the server each time.
async fn roots_of(app: &AppHandle, conn: &Conn) -> Result<Vec<(String, String)>, OpError> {
    type Roots = HashMap<String, (std::time::Instant, Vec<(String, String)>)>;
    static CACHE: std::sync::LazyLock<Mutex<Roots>> = std::sync::LazyLock::new(Default::default);
    if let Some((at, v)) = CACHE.lock().unwrap().get(&conn.profile.id)
        && at.elapsed() < Duration::from_secs(60)
    {
        return Ok(v.clone());
    }
    let roots = crate::storage::generic_cmds::list_roots(app.clone(), app.state::<AppState>(), conn.profile.id.clone()).await.map_err(OpError::failed)?;
    let v: Vec<(String, String)> = roots.into_iter().map(|r| (r.id, r.name)).collect();
    CACHE.lock().unwrap().insert(conn.profile.id.clone(), (std::time::Instant::now(), v.clone()));
    Ok(v)
}

/// Splits what follows `conn:` into the root (its id, as the app knows it) and the path.
/// Buckets are their own ids. Drives may be written by name ("My Drive"). A connection with a
/// single unnamed root (an SFTP/FTP/WebDAV server, Dropbox) has no root part at all: everything
/// is the path, and a leading copy of the root's display name is tolerated.
async fn resolve(app: &AppHandle, conn: &Conn, rest: &str) -> Result<(String, String, bool), OpError> {
    let rest = rest.trim_start_matches('/');
    let split = |r: &str| -> (String, String) {
        let (a, b) = r.split_once('/').unwrap_or((r, ""));
        (a.to_string(), b.to_string())
    };
    if matches!(conn.profile.kind, ConnKind::S3 | ConnKind::Azblob | ConnKind::Gcs) {
        let (root, path) = split(rest);
        return Ok((root, path, false));
    }
    let roots = roots_of(app, conn).await?;
    if let [(id, name)] = roots.as_slice()
        && id.is_empty()
    {
        let path = if !name.is_empty() && (rest == name.as_str() || rest.starts_with(&format!("{name}/"))) { rest[name.len()..].trim_start_matches('/') } else { rest };
        return Ok((String::new(), path.to_string(), true));
    }
    if rest.is_empty() {
        return Ok((String::new(), String::new(), false));
    }
    // the longest root id or name the text starts with (names may hold a slash)
    let mut best: Option<(usize, &String)> = None;
    for (id, name) in &roots {
        for key in [id, name] {
            let n = key.len();
            if n > 0 && (rest == key.as_str() || rest.starts_with(&format!("{key}/"))) && best.is_none_or(|(m, _)| n > m) {
                best = Some((n, id));
            }
        }
    }
    match best {
        Some((n, id)) => Ok((id.clone(), rest[n..].trim_start_matches('/').to_string(), false)),
        None => {
            let (root, _) = split(rest);
            Err(OpError::new("not_found", format!("\"{}\" has no root called \"{root}\". `kybl ls \"{}\"` lists them.", conn.label(), conn.label())))
        }
    }
}

/// Reads the place from `location` ("conn:root/path") or from `connection`, `root`, `path`.
async fn place(ctx: &Ctx, params: &Value, key: &str) -> Result<Place, OpError> {
    let s = |k: &str| params.get(k).and_then(Value::as_str).map(str::to_string);
    let (conn, rest) = if let Some(loc) = s(key) {
        split_location(&ctx.app, &loc)?
    } else if let Some(c) = s("connection") {
        let root = s("root").unwrap_or_default();
        let path = s("path").unwrap_or_default();
        (find_conn(&ctx.app, &c)?, if root.is_empty() { String::new() } else { format!("{root}/{path}") })
    } else {
        return Err(OpError::bad(format!("Say where: \"{key}\": \"connection:root/path\".")));
    };
    let (root, path, single) = resolve(&ctx.app, &conn, &rest).await?;
    let path = clean_path(&path)?;
    Ok(Place { conn, root, path, single })
}

fn need_root(p: &Place) -> Result<(), OpError> {
    if p.root.is_empty() && !p.single {
        return Err(OpError::bad(format!("Say which root (bucket, drive or folder) of \"{}\": {}:<root>/path. `kybl ls {}` lists them.", p.conn.label(), p.conn.label(), p.conn.label())));
    }
    Ok(())
}

fn folder(path: &str) -> String {
    if path.is_empty() || path.ends_with('/') { path.to_string() } else { format!("{path}/") }
}

fn base_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

// ------------------------------------------------------------------ access

/// Lets the request through, asks in Kybl first, or refuses, by the connection's level.
async fn gate(ctx: &Ctx, conn: &Conn, need: Need, prompt: impl FnOnce() -> approval::Prompt) -> Result<(), OpError> {
    // read again: the user may have changed it while the request waited
    let level = policy::current().access(&conn.profile.id);
    match policy::decide(level, need) {
        Decision::Allow => Ok(()),
        Decision::Refuse => Err(OpError::new(
            "refused",
            format!(
                "Agents have {} access to \"{}\", which doesn't allow this. The user can change it in Kybl → Settings → AI agents.",
                match level {
                    Access::Off => "no",
                    Access::Read => "read-only",
                    Access::Write => "write",
                    Access::Full => "full",
                },
                conn.label()
            ),
        )),
        Decision::Ask => {
            match approval::ask(&ctx.app, &ctx.client, prompt(), ctx.closed.clone()).await {
                Answer::Allowed => Ok(()),
                Answer::Declined => Err(OpError::new("declined", "The user declined this in Kybl.")),
                Answer::TimedOut => Err(OpError::new("declined", "Nobody answered in Kybl within 5 minutes, so it wasn't done.")),
                Answer::Gone => Err(OpError::new("cancelled", "The request ended before the user answered.")),
                Answer::Busy => Err(OpError::new("busy", "Several questions are already waiting for the user in Kybl. Wait for those to be answered.")),
            }
        }
    }
}

fn list_lines(paths: &[String], max: usize) -> Vec<String> {
    let mut v: Vec<String> = paths.iter().take(max).cloned().collect();
    if paths.len() > max {
        v.push(format!("…and {} more", paths.len() - max));
    }
    v
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

// ------------------------------------------------------------------ dispatch

pub async fn run(ctx: &Ctx, method: &str, params: &Value) -> (OpResult, String) {
    let mut target = String::new();
    let r = match method {
        "status" => status(ctx),
        "connections" => connections(ctx),
        "ls" => ls(ctx, params, &mut target).await,
        "stat" => stat(ctx, params, &mut target).await,
        "cat" => cat(ctx, params, &mut target).await,
        "find" => find(ctx, params, &mut target).await,
        "du" => du(ctx, params, &mut target).await,
        "share" => share(ctx, params, &mut target).await,
        "mkdir" => mkdir(ctx, params, &mut target).await,
        "upload" => upload(ctx, params, &mut target).await,
        "download" => download(ctx, params, &mut target).await,
        "cp" => copy_move(ctx, params, false, &mut target).await,
        "mv" => copy_move(ctx, params, true, &mut target).await,
        "rm" => rm(ctx, params, &mut target).await,
        "transfers" => transfers(ctx),
        _ => Err(OpError::bad(format!("Unknown request \"{method}\"."))),
    };
    (r, target)
}

fn status(ctx: &Ctx) -> OpResult {
    let s = policy::current();
    Ok(json!({
        "app": "Kybl",
        "version": ctx.app.package_info().version.to_string(),
        "enabled": s.enabled,
        "connections": allowed_profiles(&ctx.app)?.len(),
    }))
}

fn access_name(a: Access) -> &'static str {
    match a {
        Access::Off => "off",
        Access::Read => "read",
        Access::Write => "write",
        Access::Full => "full",
    }
}

fn connections(ctx: &Ctx) -> OpResult {
    let list: Vec<Value> = allowed_profiles(&ctx.app)?
        .into_iter()
        .map(|c| {
            json!({
                "id": c.profile.id,
                "name": c.profile.name,
                "kind": c.profile.kind.label(),
                "provider": c.profile.provider,
                "access": access_name(c.access),
                "bucket": c.profile.bucket,
            })
        })
        .collect();
    Ok(Value::Array(list))
}

async fn ls(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    gate(ctx, &p.conn, Need::Read, unreachable_title).await?;
    let (app, state) = (ctx.app.clone(), ctx.app.state::<AppState>());
    if p.root.is_empty() && !p.single {
        let roots = roots_of(&ctx.app, &p.conn).await?;
        return Ok(json!({ "roots": roots.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>() }));
    }
    let cursor = params.get("cursor").and_then(Value::as_str).map(str::to_string);
    let prefix = folder(&p.path);
    let file_like = cursor.is_none() && !p.path.is_empty() && !p.path.ends_with('/');
    let listed = crate::commands::list_objects(app.clone(), state.clone(), p.conn.profile.id.clone(), p.root.clone(), prefix.clone(), cursor.clone()).await;
    // `ls conn:bucket/file.txt`: a file, not a folder (servers refuse to list a file; S3 lists nothing)
    let as_file = || async { crate::commands::head_object(app.clone(), state.clone(), p.conn.profile.id.clone(), p.root.clone(), p.path.clone()).await.ok() };
    let v = match listed {
        Ok(out) => serde_json::to_value(&out).unwrap_or_default(),
        Err(e) => match file_like {
            true => match as_file().await {
                Some(d) => return Ok(json!({ "prefix": "", "folders": [], "objects": [d], "nextToken": null })),
                None => return Err(OpError::failed(e)),
            },
            false => return Err(OpError::failed(e)),
        },
    };
    let empty = v["folders"].as_array().is_none_or(|a| a.is_empty()) && v["objects"].as_array().is_none_or(|a| a.is_empty());
    if empty
        && file_like
        && let Some(d) = as_file().await
    {
        return Ok(json!({ "prefix": "", "folders": [], "objects": [d], "nextToken": null }));
    }
    let mut v = v;
    v["prefix"] = json!(prefix);
    Ok(v)
}

/// For gates that never ask (reads, adding files): there is nothing to ask about.
fn unreachable_title() -> approval::Prompt {
    approval::Prompt::default()
}

async fn stat(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    need_root(&p)?;
    gate(ctx, &p.conn, Need::Read, unreachable_title).await?;
    let d = crate::commands::head_object(ctx.app.clone(), ctx.app.state::<AppState>(), p.conn.profile.id.clone(), p.root.clone(), p.path.clone()).await.map_err(OpError::failed)?;
    Ok(serde_json::to_value(&d).unwrap_or_default())
}

async fn cat(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    need_root(&p)?;
    if p.path.is_empty() || p.path.ends_with('/') {
        return Err(OpError::bad("Name a file to read, not a folder."));
    }
    gate(ctx, &p.conn, Need::Read, unreachable_title).await?;
    let max = params.get("maxBytes").and_then(Value::as_u64).unwrap_or(256 * 1024).clamp(1, MAX_TEXT as u64) as usize;
    let t = crate::commands::get_text_preview(ctx.app.clone(), ctx.app.state::<AppState>(), p.conn.profile.id.clone(), p.root.clone(), p.path.clone(), max).await.map_err(OpError::failed)?;
    Ok(serde_json::to_value(&t).unwrap_or_default())
}

async fn find(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    need_root(&p)?;
    let query = params.get("query").and_then(Value::as_str).unwrap_or("").to_string();
    if query.trim().is_empty() {
        return Err(OpError::bad("Say what to look for."));
    }
    gate(ctx, &p.conn, Need::Read, unreachable_title).await?;
    let b = |k: &str| params.get(k).and_then(Value::as_bool);
    let r = crate::commands::search_objects(ctx.app.clone(), ctx.app.state::<AppState>(), p.conn.profile.id.clone(), p.root.clone(), folder(&p.path), query, None, b("caseSensitive"), b("regex"))
        .await
        .map_err(OpError::failed)?;
    Ok(serde_json::to_value(&r).unwrap_or_default())
}

async fn du(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    need_root(&p)?;
    gate(ctx, &p.conn, Need::Read, unreachable_title).await?;
    let op = format!("agent-{}", uuid::Uuid::new_v4().simple());
    let r = crate::commands::folder_size(ctx.app.clone(), ctx.app.state::<AppState>(), p.conn.profile.id.clone(), p.root.clone(), folder(&p.path), op).await.map_err(OpError::failed)?;
    Ok(serde_json::to_value(&r).unwrap_or_default())
}

/// Kinds whose share links are signed URLs that expire on their own and change nothing on the
/// server. The others (cloud drives) make or widen a public link in the account.
fn presigned_links(kind: ConnKind) -> bool {
    matches!(kind, ConnKind::S3 | ConnKind::Azblob | ConnKind::Gcs)
}

async fn share(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    need_root(&p)?;
    if p.path.is_empty() || p.path.ends_with('/') {
        return Err(OpError::bad("Share links are for files, not folders."));
    }
    let secs = params.get("expires").and_then(Value::as_u64).unwrap_or(3600).clamp(60, MAX_SHARE_SECS);
    if presigned_links(p.conn.profile.kind) {
        gate(ctx, &p.conn, Need::Read, unreachable_title).await?;
    } else {
        // a public link in the account: a change the user is asked about
        let what = p.show();
        let kind = p.conn.profile.kind.label();
        gate(ctx, &p.conn, Need::Destroy, || approval::Prompt {
            title: format!("Make a public {kind} link anyone can open"),
            lines: vec![what],
            warning: Some("The link may stay public in your account until you remove it there.".into()),
            ..Default::default()
        })
        .await?;
    }
    let url = crate::commands::presign_get(ctx.app.clone(), ctx.app.state::<AppState>(), p.conn.profile.id.clone(), p.root.clone(), p.path.clone(), secs).await.map_err(OpError::failed)?;
    Ok(json!({ "url": url, "expiresIn": secs }))
}

async fn mkdir(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    need_root(&p)?;
    if p.path.is_empty() {
        return Err(OpError::bad("Name the folder to make."));
    }
    gate(ctx, &p.conn, Need::Write, unreachable_title).await?;
    crate::commands::create_folder(ctx.app.clone(), ctx.app.state::<AppState>(), p.conn.profile.id.clone(), p.root.clone(), folder(&p.path)).await.map_err(OpError::failed)?;
    changed(ctx, &p.conn, &p.root);
    Ok(json!({ "created": folder(&p.path) }))
}

/// Which of `keys` exist on the connection, asked in batches.
async fn existing(ctx: &Ctx, conn: &Conn, root: &str, keys: Vec<String>, prefixes: Vec<String>) -> Result<(Vec<String>, Vec<String>), OpError> {
    let (mut k, mut p) = (Vec::new(), Vec::new());
    let mut keys = keys.into_iter().peekable();
    let mut prefixes = prefixes.into_iter().peekable();
    while keys.peek().is_some() || prefixes.peek().is_some() {
        let kb: Vec<String> = keys.by_ref().take(500).collect();
        let pb: Vec<String> = prefixes.by_ref().take(500).collect();
        let e = crate::files::objects::existing_keys(ctx.app.clone(), ctx.app.state::<AppState>(), conn.profile.id.clone(), root.to_string(), kb, pb).await.map_err(OpError::failed)?;
        k.extend(e.keys);
        p.extend(e.prefixes);
    }
    Ok((k, p))
}

/// Files below a local folder, with their path below it. Links are never followed: they are
/// counted as skipped.
fn walk_local(dir: &Path) -> Result<(Vec<(PathBuf, String)>, usize), OpError> {
    let mut out = Vec::new();
    let mut skipped = 0;
    for e in walkdir::WalkDir::new(dir).follow_links(false) {
        let e = e.map_err(|e| OpError::failed(format!("Couldn't read {}: {e}", dir.display())))?;
        if e.file_type().is_symlink() {
            skipped += 1;
            continue;
        }
        if !e.file_type().is_file() {
            continue;
        }
        let rel = e.path().strip_prefix(dir).unwrap_or(e.path());
        let rel: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        out.push((e.path().to_path_buf(), rel.join("/")));
        if out.len() > MAX_ITEMS {
            return Err(OpError::bad(format!("That folder holds more than {MAX_ITEMS} files: upload it in parts, or from Kybl itself.")));
        }
    }
    Ok((out, skipped))
}

fn abs_path(raw: &str) -> Result<PathBuf, OpError> {
    if raw.is_empty() {
        return Err(OpError::bad("Say which local file or folder (\"local\")."));
    }
    let p = PathBuf::from(raw);
    if !p.is_absolute() {
        return Err(OpError::bad("Local paths must be absolute (the `kybl` command makes relative paths absolute itself)."));
    }
    Ok(p)
}

/// One part of a local file name made from a remote name: nothing that climbs, names a drive or
/// a Windows stream, or is a separator of its own.
fn safe_part(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['\\', '/', ':', '\0']) && !s.chars().any(char::is_control)
}

/// A remote file onto a remote path that is a folder (S3 keeps both `x` and `x/`): said plainly
/// instead of making a file next to the folder.
async fn refuse_file_onto_folder(ctx: &Ctx, conn: &Conn, root: &str, key: &str, shown: &str) -> Result<(), OpError> {
    let (_, folders) = existing(ctx, conn, root, vec![], vec![format!("{key}/")]).await?;
    if !folders.is_empty() {
        return Err(OpError::bad(format!("{shown} is a folder: add a / at the end to put it inside.")));
    }
    Ok(())
}

async fn upload(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    need_root(&p)?;
    let locals: Vec<PathBuf> = match params.get("locals") {
        Some(Value::Array(a)) => a.iter().map(|v| abs_path(v.as_str().unwrap_or(""))).collect::<Result<_, _>>()?,
        _ => vec![abs_path(params.get("local").and_then(Value::as_str).unwrap_or(""))?],
    };
    if locals.is_empty() {
        return Err(OpError::bad("Say which local files or folders (\"locals\")."));
    }
    let overwrite = params.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
    // several go into a folder
    let into_folder = p.path.is_empty() || p.path.ends_with('/') || locals.len() > 1;
    let dest = if into_folder { folder(&p.path) } else { p.path.clone() };
    let rules = super::localfs::Rules::for_app(&ctx.app);
    // (local file, remote key)
    let mut items: Vec<(PathBuf, String)> = Vec::new();
    let mut skipped = 0usize;
    for local in &locals {
        rules.check(local).map_err(|m| OpError::new("refused", m))?;
        let meta = tokio::fs::metadata(local).await.map_err(|e| OpError::new("not_found", format!("Can't read {}: {e}", local.display())))?;
        let name = local.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| OpError::bad("Name a file or folder, not a disk."))?;
        if meta.is_dir() {
            let base = if into_folder { format!("{dest}{name}/") } else { folder(&dest) };
            let dir = local.clone();
            let (files, n) = tokio::task::spawn_blocking(move || walk_local(&dir)).await.map_err(|e| OpError::failed(e.to_string()))??;
            skipped += n;
            items.extend(files.into_iter().map(|(f, rel)| (f, format!("{base}{rel}"))));
        } else if meta.is_file() {
            items.push((local.clone(), if into_folder { format!("{dest}{name}") } else { dest.clone() }));
        } else {
            return Err(OpError::bad(format!("{} isn't a file or folder.", local.display())));
        }
        if items.len() > MAX_ITEMS {
            return Err(OpError::bad(format!("That is more than {MAX_ITEMS} files: upload them in parts, or from Kybl itself.")));
        }
    }
    if items.is_empty() {
        return Err(OpError::bad("There are no files to upload there."));
    }
    for (_, k) in &items {
        clean_path(k)?;
    }
    let keys: Vec<String> = items.iter().map(|(_, k)| k.clone()).collect();
    gate(ctx, &p.conn, Need::Write, unreachable_title).await?;
    if !into_folder && items.len() == 1 {
        refuse_file_onto_folder(ctx, &p.conn, &p.root, &items[0].1, &p.show()).await?;
    }
    // every name is checked before anything is sent: one already there stops the whole upload
    let (there, _) = existing(ctx, &p.conn, &p.root, keys.clone(), vec![]).await?;
    if !there.is_empty() {
        if !overwrite {
            return Err(OpError::new(
                "exists",
                format!("{} already there: {}. Nothing was uploaded. Pass overwrite (--overwrite) to replace them.", plural(there.len(), "file is", "files are"), list_lines(&there, 5).join(", ")),
            ));
        }
        let n = there.len();
        let where_ = p.show_root();
        gate(ctx, &p.conn, Need::Destroy, || approval::Prompt { title: format!("Replace {} on {where_} with an upload", plural(n, "file", "files")), lines: list_lines(&there, 8), ..Default::default() }).await?;
    }
    let wait = params.get("wait").and_then(Value::as_bool).unwrap_or(true);
    let jobs: Vec<(String, String, String)> = items.into_iter().map(|(f, k)| (format!("agent-{}", uuid::Uuid::new_v4().simple()), f.to_string_lossy().into_owned(), k)).collect();
    let mut r = run_transfers(ctx, &p, jobs, true, false, None, wait).await;
    if let Ok(v) = r.as_mut()
        && skipped > 0
    {
        v["skippedLinks"] = json!(skipped);
    }
    changed(ctx, &p.conn, &p.root);
    r
}

async fn download(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let p = place(ctx, params, "location").await?;
    *target = p.show();
    need_root(&p)?;
    if p.path.is_empty() {
        return Err(OpError::bad("Name a file or folder to download, not a whole root."));
    }
    let local = abs_path(params.get("local").and_then(Value::as_str).unwrap_or(""))?;
    let overwrite = params.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
    gate(ctx, &p.conn, Need::Read, unreachable_title).await?;
    let rules = super::localfs::Rules::for_app(&ctx.app);
    rules.check(&local).map_err(|m| OpError::new("refused", m))?;
    let local_is_dir = tokio::fs::metadata(&local).await.map(|m| m.is_dir()).unwrap_or(false);
    let bad_name = |key: &str| OpError::bad(format!("\"{key}\" has a name that can't be saved safely on this computer; nothing was downloaded."));
    // (id, local file, remote key) and the folder below which nothing may be a link
    let (jobs, base): (Vec<(String, String, String)>, String) = if p.path.ends_with('/') {
        let files = crate::commands::list_all_under(ctx.app.clone(), ctx.app.state::<AppState>(), p.conn.profile.id.clone(), p.root.clone(), p.path.clone(), None).await.map_err(OpError::failed)?;
        if files.len() > MAX_ITEMS {
            return Err(OpError::bad(format!("That folder holds more than {MAX_ITEMS} files: download it in parts, or from Kybl itself.")));
        }
        let top = base_name(&p.path);
        if !safe_part(top) {
            return Err(bad_name(&p.path));
        }
        let into = if local_is_dir { local.join(top) } else { local.clone() };
        let mut jobs = Vec::new();
        for f in files.into_iter().filter(|f| !f.key.ends_with('/')) {
            // a remote name may hold anything; a part that climbs out is refused, not followed
            let Some(rel) = f.key.strip_prefix(p.path.as_str()) else { return Err(bad_name(&f.key)) };
            if !rel.split('/').all(safe_part) {
                return Err(bad_name(&f.key));
            }
            let mut dest = into.clone();
            for part in rel.split('/') {
                dest.push(part);
            }
            jobs.push((format!("agent-{}", uuid::Uuid::new_v4().simple()), dest.to_string_lossy().into_owned(), f.key.clone()));
        }
        (jobs, (if local_is_dir { local.clone() } else { local.parent().map(Path::to_path_buf).unwrap_or_else(|| local.clone()) }).to_string_lossy().into_owned())
    } else {
        let name = base_name(&p.path);
        let dest = if local_is_dir {
            if !safe_part(name) {
                return Err(bad_name(&p.path));
            }
            local.join(name)
        } else {
            local.clone()
        };
        let base = dest.parent().map(Path::to_path_buf).unwrap_or_else(|| local.clone());
        (vec![(format!("agent-{}", uuid::Uuid::new_v4().simple()), dest.to_string_lossy().into_owned(), p.path.clone())], base.to_string_lossy().into_owned())
    };
    if jobs.is_empty() {
        return Err(OpError::new("not_found", "Nothing there to download (a folder ends with /)."));
    }
    if !local_is_dir && jobs.len() == 1 && local.parent().is_some_and(|d| !d.is_dir()) {
        return Err(OpError::bad(format!("The folder {} doesn't exist.", local.parent().map(|d| d.display().to_string()).unwrap_or_default())));
    }
    // every file written is one agents may write, and replacing one is asked about
    for (_, dest, _) in &jobs {
        rules.check(Path::new(dest)).map_err(|m| OpError::new("refused", m))?;
    }
    if overwrite {
        let present: Vec<String> = jobs.iter().filter(|(_, d, _)| Path::new(d).exists()).map(|(_, d, _)| d.clone()).collect();
        if !present.is_empty() {
            let n = present.len();
            gate(ctx, &p.conn, Need::Destroy, || approval::Prompt { title: format!("Replace {} on this computer with a download", plural(n, "file", "files")), lines: list_lines(&present, 8), ..Default::default() }).await?;
        }
    }
    let wait = params.get("wait").and_then(Value::as_bool).unwrap_or(true);
    run_transfers(ctx, &p, jobs, false, overwrite, Some(base), wait).await
}

/// Starts uploads or downloads through the transfer queue (they show in Kybl's transfer list)
/// and, when `wait`, waits for each to end.
async fn run_transfers(ctx: &Ctx, p: &Place, jobs: Vec<(String, String, String)>, upload: bool, overwrite: bool, base: Option<String>, wait: bool) -> OpResult {
    // listened to before anything starts, so no ending is missed
    let ends: Arc<Mutex<HashMap<String, Value>>> = Default::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let ids: std::collections::HashSet<String> = jobs.iter().map(|j| j.0.clone()).collect();
    let listener = {
        let ends = ends.clone();
        let ids = ids.clone();
        ctx.app.listen("transfer", move |e| {
            let Ok(v) = serde_json::from_str::<Value>(e.payload()) else { return };
            let (Some(id), Some(st)) = (v["id"].as_str(), v["state"].as_str()) else { return };
            if ids.contains(id) && matches!(st, "done" | "error" | "cancelled" | "paused") {
                ends.lock().unwrap().insert(id.to_string(), v.clone());
                let _ = tx.send(());
            }
        })
    };
    let mut started: Vec<(String, String, String)> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    for (id, local, key) in jobs {
        let state = ctx.app.state::<AppState>();
        let r = if upload {
            crate::transfer::queue::start_upload(ctx.app.clone(), state, id.clone(), p.conn.profile.id.clone(), p.root.clone(), key.clone(), local.clone()).await
        } else {
            crate::transfer::queue::start_download(ctx.app.clone(), state, id.clone(), p.conn.profile.id.clone(), p.root.clone(), key.clone(), local.clone(), Some(overwrite), None, None, base.clone())
                .await
                .map(|_| ())
        };
        match r {
            Ok(()) => started.push((id, local, key)),
            Err(e) => failed.push(json!({ "path": key, "local": local, "error": e })),
        }
    }
    // the page shows transfers it started; these it picks up from the app
    let _ = ctx.app.emit("agent-transfers", ());
    if !wait {
        ctx.app.unlisten(listener);
        return Ok(json!({ "started": started.iter().map(|(id, l, k)| json!({ "id": id, "path": k, "local": l })).collect::<Vec<_>>(), "failed": failed }));
    }
    let mut closed = ctx.closed.clone();
    // a transfer gone from the list without its ending heard: seen once, then given one more
    // round for the event to arrive before it counts as unconfirmed
    let mut missing_once: std::collections::HashSet<String> = Default::default();
    let mut hung_up = false;
    loop {
        if ends.lock().unwrap().len() >= started.len() {
            break;
        }
        tokio::select! {
            _ = rx.recv() => {}
            _ = tokio::time::sleep(Duration::from_secs(2)) => {
                let active: std::collections::HashSet<String> = crate::transfer::queue::active_transfers().into_iter().filter_map(|t| serde_json::to_value(t).ok()?.get("id")?.as_str().map(str::to_string)).collect();
                let mut e = ends.lock().unwrap();
                for (id, _, _) in &started {
                    if active.contains(id) || e.contains_key(id) {
                        continue;
                    }
                    if !missing_once.insert(id.clone()) {
                        e.insert(id.clone(), json!({ "id": id, "state": "unconfirmed" }));
                    }
                }
            }
            // the agent hung up: the transfers carry on in Kybl
            r = closed.changed() => if r.is_err() || *closed.borrow() { hung_up = true; },
        }
        if hung_up {
            break;
        }
    }
    ctx.app.unlisten(listener);
    let ends = ends.lock().unwrap().clone();
    let mut done = Vec::new();
    for (id, local, key) in started {
        let ev = ends.get(&id).cloned().unwrap_or_else(|| json!({ "state": "running" }));
        match ev["state"].as_str().unwrap_or("") {
            "done" => done.push(json!({ "path": key, "local": ev["local"].as_str().unwrap_or(&local), "bytes": ev["total"], "verified": ev["verified"] })),
            "unconfirmed" => failed.push(json!({ "path": key, "local": local, "state": "unconfirmed", "error": "It ended, but Kybl couldn't tell how: check its transfer list." })),
            "paused" => failed.push(json!({ "path": key, "local": local, "state": "paused", "error": "Paused in Kybl; it carries on when resumed there." })),
            st => failed.push(json!({ "path": key, "local": local, "state": st, "error": ev["error"] })),
        }
    }
    Ok(json!({ "done": done, "failed": failed }))
}

/// Server and drive kinds keep folders as real folders: copying or moving one onto an existing
/// folder fails or merges differently per backend, so it is refused before the user is asked.
fn folders_merge(kind: ConnKind) -> bool {
    matches!(kind, ConnKind::S3 | ConnKind::Azblob | ConnKind::Gcs)
}

async fn copy_move(ctx: &Ctx, params: &Value, delete_source: bool, target: &mut String) -> OpResult {
    let from = place(ctx, params, "from").await?;
    let to = place(ctx, params, "to").await?;
    *target = format!("{} → {}", from.show(), to.show());
    need_root(&from)?;
    need_root(&to)?;
    if from.conn.profile.id != to.conn.profile.id {
        return Err(OpError::bad("Copying between two connections isn't available to agents yet: download, then upload."));
    }
    if from.path.is_empty() {
        return Err(OpError::bad("Name a file or folder, not a whole root."));
    }
    let is_prefix = from.path.ends_with('/');
    let dest = if is_prefix {
        // into an existing-or-new folder of the same name when the target ends with /
        if to.path.is_empty() || to.path.ends_with('/') { format!("{}{}/", to.path, base_name(&from.path)) } else { folder(&to.path) }
    } else if to.path.is_empty() || to.path.ends_with('/') {
        format!("{}{}", to.path, base_name(&from.path))
    } else {
        to.path.clone()
    };
    if from.root == to.root && dest == from.path {
        return Err(OpError::bad("Source and destination are the same."));
    }
    let overwrite = params.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
    let verb = if delete_source { "Move" } else { "Copy" };
    gate(ctx, &from.conn, Need::Write, unreachable_title).await?;
    // the source is there (a folder without its / is said plainly)
    let (src_k, src_p) = if is_prefix { existing(ctx, &from.conn, &from.root, vec![], vec![from.path.clone()]).await? } else { existing(ctx, &from.conn, &from.root, vec![from.path.clone()], vec![]).await? };
    if src_k.is_empty() && src_p.is_empty() {
        if !is_prefix && !existing(ctx, &from.conn, &from.root, vec![], vec![format!("{}/", from.path)]).await?.1.is_empty() {
            return Err(OpError::bad(format!("{} is a folder: write it with a / at the end.", from.show())));
        }
        return Err(OpError::new("not_found", format!("{} isn't there. Nothing was done.", from.show())));
    }
    let dest_shown = show(to.conn.label(), &to.root, &dest);
    let dest_shown = if to.single { format!("{}:{dest}", to.conn.label()) } else { dest_shown };
    if !is_prefix {
        refuse_file_onto_folder(ctx, &to.conn, &to.root, &dest, &dest_shown).await?;
    }
    let (k, pfx) = if is_prefix { existing(ctx, &to.conn, &to.root, vec![], vec![dest.clone()]).await? } else { existing(ctx, &to.conn, &to.root, vec![dest.clone()], vec![]).await? };
    if !k.is_empty() || !pfx.is_empty() {
        if is_prefix && !folders_merge(to.conn.profile.kind) {
            return Err(OpError::new("exists", format!("{dest_shown} is already there, and on {} a folder can't be put over another one. Nothing was done.", to.conn.profile.kind.label())));
        }
        if !overwrite {
            return Err(OpError::new(
                "exists",
                format!("{dest_shown} is already there. Nothing was done. Pass overwrite (--overwrite) to replace {}.", if is_prefix { "the files in it that have the same names" } else { "it" }),
            ));
        }
        let src = from.show();
        let dst = dest_shown.clone();
        gate(ctx, &from.conn, Need::Destroy, || approval::Prompt { title: format!("{verb}, replacing what is at the destination"), lines: vec![format!("From: {src}"), format!("To: {dst}")], ..Default::default() }).await?;
    }
    let op = format!("agent-{}", uuid::Uuid::new_v4().simple());
    let items = vec![crate::commands::MoveItem { from: from.path.clone(), to: dest.clone(), is_prefix }];
    let dest_root = (to.root != from.root).then(|| to.root.clone());
    let r = crate::commands::move_many(ctx.app.clone(), ctx.app.state::<AppState>(), from.conn.profile.id.clone(), from.root.clone(), items, delete_source, op, dest_root).await.map_err(OpError::failed)?;
    changed(ctx, &from.conn, &from.root);
    if to.root != from.root {
        changed(ctx, &to.conn, &to.root);
    }
    let v = serde_json::to_value(&r).unwrap_or_default();
    if let Some(e) = v["error"].as_str() {
        return Err(OpError::failed(format!("{e} ({} of {} done before it stopped; the rest is untouched)", v["done"], v["total"])));
    }
    Ok(json!({ "to": dest_shown, "objects": v["done"] }))
}

async fn rm(ctx: &Ctx, params: &Value, target: &mut String) -> OpResult {
    let paths: Vec<String> = match params.get("locations") {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        _ => params.get("location").and_then(Value::as_str).map(|s| vec![s.to_string()]).unwrap_or_default(),
    };
    if paths.is_empty() {
        return Err(OpError::bad("Say what to delete (\"locations\")."));
    }
    if paths.len() > MAX_ITEMS {
        return Err(OpError::bad(format!("At most {MAX_ITEMS} places at a time.")));
    }
    let mut places = Vec::new();
    for loc in &paths {
        places.push(place(ctx, &json!({ "location": loc }), "location").await?);
    }
    let first = &places[0];
    *target = places.iter().map(Place::show).collect::<Vec<_>>().join(", ");
    if places.iter().any(|p| p.conn.profile.id != first.conn.profile.id || p.root != first.root) {
        return Err(OpError::bad("Delete from one connection and root at a time."));
    }
    need_root(first)?;
    if places.iter().any(|p| p.path.is_empty()) {
        return Err(OpError::refused_whole_root());
    }
    let (conn, root) = (&first.conn, first.root.clone());
    let keys: Vec<String> = places.iter().filter(|p| !p.path.ends_with('/')).map(|p| p.path.clone()).collect();
    let prefixes: Vec<String> = places.iter().filter(|p| p.path.ends_with('/')).map(|p| p.path.clone()).collect();
    // refused before anything is counted or asked: no request to Kybl the user can't allow
    if policy::decide(policy::current().access(&conn.profile.id), Need::Destroy) == Decision::Refuse {
        return gate(ctx, conn, Need::Destroy, unreachable_title).await.map(|_| Value::Null);
    }
    // what is really there, so nothing unexpected goes and the question says how much does
    let (k, pf) = existing(ctx, conn, &root, keys.clone(), prefixes.clone()).await?;
    let missing: Vec<String> = keys.iter().filter(|x| !k.contains(x)).chain(prefixes.iter().filter(|x| !pf.contains(x))).cloned().collect();
    if !missing.is_empty() {
        // a folder written without its /
        let as_folders: Vec<String> = missing.iter().filter(|m| !m.ends_with('/')).map(|m| format!("{m}/")).collect();
        let (_, folders) = existing(ctx, conn, &root, vec![], as_folders).await?;
        let hint = if folders.is_empty() { String::new() } else { format!(" ({} folder: end it with /)", list_lines(&folders, 3).join(", ")) };
        return Err(OpError::new("not_found", format!("Not there: {}{hint}. Nothing was deleted.", list_lines(&missing, 5).join(", "))));
    }
    let mut inside = 0usize;
    for pf in &prefixes {
        let files = crate::commands::list_all_under(ctx.app.clone(), ctx.app.state::<AppState>(), conn.profile.id.clone(), root.clone(), pf.clone(), None).await.map_err(OpError::failed)?;
        inside += files.len();
        if keys.len() + inside > MAX_ITEMS * 10 {
            return Err(OpError::bad("That is more than 100,000 files: delete it from Kybl itself."));
        }
    }
    let mut what = Vec::new();
    if !keys.is_empty() {
        what.push(plural(keys.len(), "file", "files"));
    }
    if !prefixes.is_empty() {
        what.push(format!("{} ({} inside)", plural(prefixes.len(), "folder", "folders"), plural(inside, "file", "files")));
    }
    let title = format!("Delete {} from {}", what.join(" and "), first.show_root());
    let lines = list_lines(&places.iter().map(|p| p.path.clone()).collect::<Vec<_>>(), 8);
    let warning = matches!(conn.profile.kind, ConnKind::S3 | ConnKind::Ftp | ConnKind::Sftp | ConnKind::Webdav | ConnKind::Azblob | ConnKind::Gcs).then(|| "This can’t be undone.".to_string());
    gate(ctx, conn, Need::Destroy, || approval::Prompt { title, lines, destructive: true, warning }).await?;
    let r = crate::commands::delete_objects(ctx.app.clone(), ctx.app.state::<AppState>(), conn.profile.id.clone(), root.clone(), keys, prefixes, None).await.map_err(OpError::failed)?;
    changed(ctx, conn, &root);
    let v = serde_json::to_value(&r).unwrap_or_default();
    if let Some(e) = v["error"].as_str() {
        return Err(OpError::failed(format!("{e} ({} of {} deleted before it stopped)", v["done"], v["total"])));
    }
    Ok(json!({ "deleted": v["done"] }))
}

/// The agent's own transfers on connections it may see.
fn transfers(ctx: &Ctx) -> OpResult {
    let ok: std::collections::HashSet<String> = allowed_profiles(&ctx.app)?.into_iter().map(|c| c.profile.id).collect();
    let list: Vec<Value> = crate::transfer::queue::active_transfers()
        .into_iter()
        .filter_map(|t| serde_json::to_value(t).ok())
        .filter(|t| t["id"].as_str().is_some_and(|i| i.starts_with("agent-")) && t["profileId"].as_str().is_some_and(|p| ok.contains(p)))
        .collect();
    Ok(Value::Array(list))
}

impl OpError {
    fn refused_whole_root() -> Self {
        Self::new("refused", "Agents can't delete a whole root (bucket, drive or server). Name the files and folders inside it.")
    }
}

/// Tells the page that files changed there, so a pane showing it reloads.
fn changed(ctx: &Ctx, conn: &Conn, root: &str) {
    let _ = ctx.app.emit("agent-changed", json!({ "profileId": conn.profile.id, "bucket": root }));
}

/// The audit line for one request.
pub fn log(client: &str, method: &str, target: &str, r: &OpResult) {
    let (outcome, detail) = match r {
        Ok(_) => ("ok", None),
        Err(e) => (
            match e.code {
                "refused" | "disabled" => "refused",
                "declined" => "declined",
                "cancelled" => "cancelled",
                _ => "error",
            },
            Some(e.message.split("\n\n").next().unwrap_or(&e.message).chars().take(300).collect()),
        ),
    };
    // reads are many and harmless: kept out of the log unless they failed
    if outcome == "ok" && matches!(method, "status" | "connections" | "ls" | "stat" | "transfers") {
        return;
    }
    // what a change touched is kept whole (up to a size); other targets are cut short
    let keep = if audit::is_change(method) { 4000 } else { 300 };
    audit::record(&audit::Entry { at: audit::now_ms(), client: client.chars().take(60).collect(), method: method.chars().take(20).collect(), target: target.chars().take(keep).collect(), outcome: outcome.into(), detail });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_climb_or_hide_are_refused() {
        assert_eq!(clean_path("/a/b.txt").unwrap(), "a/b.txt");
        assert_eq!(clean_path("a/b/").unwrap(), "a/b/");
        assert!(clean_path("a/../b").is_err());
        assert!(clean_path("./a").is_err());
        assert!(clean_path("a/\u{0}b").is_err());
        assert!(clean_path("a\nb").is_err());
    }

    #[test]
    fn names() {
        assert_eq!(base_name("a/b/c.txt"), "c.txt");
        assert_eq!(base_name("a/b/"), "b");
        assert_eq!(folder("a"), "a/");
        assert_eq!(folder(""), "");
        assert_eq!(show("Prod", "bkt", "x/y"), "Prod:bkt/x/y");
    }
}
