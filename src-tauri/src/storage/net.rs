//! What the server backends (WebDAV, FTP, SFTP, and the OpenDAL ones) share: the TLS setup and
//! HTTP client, paths under a base folder, listings served a page at a time, writes that report
//! progress and keep to the bandwidth cap, and errors in plain language.

use std::{
    collections::HashMap,
    io,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use tokio::io::AsyncReadExt;

use super::*;
use crate::{state::NetConfig, transfer::tuning::{Lane, UP}};

/// Files listed per page.
pub const PAGE: usize = 1000;
/// Read and write chunk size.
pub const CHUNK: usize = 256 * 1024;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------- TLS and HTTP

/// Mozilla's root certificates (bundled), and on a computer the system's too. The system's alone
/// fall short on a fresh Windows, whose store gets a root only once Windows' own programs need it
/// (GitHub's, a provider's: UnknownIssuer); the system's keep a company's own root working.
/// Phones keep theirs where rustls can't read them (see `state::bundled_tls`).
pub fn roots() -> Arc<rustls::RootCertStore> {
    static ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            #[cfg(desktop)]
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(cert);
            }
            for cert in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
                let _ = roots.add(cert.clone());
            }
            Arc::new(roots)
        })
        .clone()
}

/// rustls on ring, trusting [`roots`]. Server connections that can trust a server's own
/// certificate use [`super::certtrust::client_config`] instead.
pub fn tls_config() -> Arc<rustls::ClientConfig> {
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots())
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

/// One HTTP client for the OpenDAL backends: one connection pool, one TLS setup.
pub fn http() -> reqwest::Client {
    static HTTP: OnceLock<reqwest::Client> = OnceLock::new();
    HTTP.get_or_init(|| http_with(&tls_config())).clone()
}

/// An HTTP client with the usual settings and the given TLS setup (WebDAV: its own, which may
/// trust the server's certificate).
pub fn http_with(tls: &rustls::ClientConfig) -> reqwest::Client {
    http_waiting(tls, Duration::from_secs(120))
}

/// The same, waiting up to `read` for the server to say anything (WebDAV MOVE/COPY and chunk
/// assembly can be silent for minutes while the server works).
pub fn http_waiting(tls: &rustls::ClientConfig, read: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls.clone())
        .user_agent(concat!("Kybl/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(CONNECT_TIMEOUT)
        // no whole-request timeout: uploads of big files take as long as they take
        .read_timeout(read)
        // some servers drop idle connections without a word; don't reuse stale ones
        .pool_idle_timeout(Duration::from_secs(30))
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .expect("HTTP client")
}

// ---------------------------------------------------------------- settings and secrets

/// The network settings of a connection, with a message when they're missing.
pub fn net_config(cfg: Option<&NetConfig>) -> SResult<NetConfig> {
    let c = cfg.cloned().unwrap_or_default();
    if c.host.trim().is_empty() && c.url.as_deref().is_none_or(|u| u.trim().is_empty()) {
        return Err(StorageError::other("Enter the server's address."));
    }
    Ok(c)
}

/// "files.example.com" from what people type: "ftp://files.example.com:2121/x" included.
pub fn bare_host(host: &str) -> String {
    let h = host.trim();
    let h = h.split_once("://").map_or(h, |(_, rest)| rest);
    let h = h.split('/').next().unwrap_or(h);
    // user@host
    let h = h.rsplit_once('@').map_or(h, |(_, rest)| rest);
    // host:port, but not a bare IPv6 address
    let h = if h.starts_with('[') {
        h.split_once(']').map_or(h, |(a, _)| a.trim_start_matches('['))
    } else if h.matches(':').count() == 1 {
        h.split(':').next().unwrap_or(h)
    } else {
        h
    };
    h.to_string()
}

/// A port typed into the host field ("example.com:2222"), if any.
pub fn port_in_host(host: &str) -> Option<u16> {
    let h = host.trim();
    let h = h.split_once("://").map_or(h, |(_, rest)| rest);
    let h = h.split('/').next().unwrap_or(h);
    let tail = if h.starts_with('[') { h.split_once("]:")?.1 } else if h.matches(':').count() == 1 { h.split(':').nth(1)? } else { return None };
    tail.parse().ok()
}

/// "host:port" to connect to, with brackets around IPv6 addresses.
pub fn socket_addr(cfg: &NetConfig, default_port: u16) -> (String, u16) {
    let host = bare_host(&cfg.host);
    let port = if cfg.port != 0 { cfg.port } else { port_in_host(&cfg.host).unwrap_or(default_port) };
    (host, port)
}

pub fn addr_string(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// An SSH private key as kept in the vault (`{id}#ssh`): JSON `{"privateKey", "passphrase"}`, or
/// just the key text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SshKey {
    pub private_key: String,
    pub passphrase: Option<String>,
}

impl SshKey {
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        if t.is_empty() {
            return None;
        }
        if t.starts_with('{') {
            let v: serde_json::Value = serde_json::from_str(t).ok()?;
            let key = v.get("privateKey").or_else(|| v.get("key")).and_then(|k| k.as_str())?.to_string();
            let pass = v.get("passphrase").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).map(str::to_string);
            return Some(Self { private_key: key, passphrase: pass });
        }
        Some(Self { private_key: t.to_string(), passphrase: None })
    }

    /// The form's "new passphrase for the saved key" (JSON `{"passphrase"}` with no key): the
    /// passphrase, or None for anything else.
    pub fn passphrase_only(s: &str) -> Option<String> {
        let t = s.trim();
        if !t.starts_with('{') {
            return None;
        }
        let v: serde_json::Value = serde_json::from_str(t).ok()?;
        if v.get("privateKey").is_some() || v.get("key").is_some() {
            return None;
        }
        v.get("passphrase").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).map(str::to_string)
    }

    /// A stored key with this passphrase, as the vault keeps it; None when `stored` is no key
    /// (empty, or a password left from password sign-in).
    pub fn with_passphrase(stored: &str, passphrase: &str) -> Option<String> {
        let k = Self::parse(stored)?;
        if !(k.private_key.contains("PRIVATE KEY-----") || k.private_key.starts_with("PuTTY-User-Key-File-")) {
            return None;
        }
        Some(serde_json::json!({ "privateKey": k.private_key, "passphrase": passphrase }).to_string())
    }
}

impl std::fmt::Debug for SshKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SshKey(..)")
    }
}

/// What a server connection signs in with.
#[derive(Clone, Default)]
pub struct Secrets {
    pub password: Option<String>,
    pub ssh: Option<SshKey>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(..)")
    }
}

// ---------------------------------------------------------------- paths

/// The folder a connection starts in, as an absolute server path: "/" or "/a/b" (no trailing
/// slash).
pub fn clean_base(base: &str) -> String {
    let parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() { "/".to_string() } else { format!("/{}", parts.join("/")) }
}

/// The parts of a key, refusing anything that would climb out of the base folder.
pub fn key_parts(key: &str) -> SResult<Vec<&str>> {
    let mut out = Vec::new();
    for p in key.split('/') {
        match p {
            "" | "." => {}
            ".." => return Err(StorageError::new(ErrKind::PermissionDenied, "That place is outside this connection's folder.")),
            p => out.push(p),
        }
    }
    Ok(out)
}

/// The server path of a key under `base` (no trailing slash, "/" for the top).
pub fn join(base: &str, key: &str) -> SResult<String> {
    let parts = key_parts(key)?;
    let base = base.trim_end_matches('/');
    Ok(match (base.is_empty(), parts.is_empty()) {
        (true, true) => "/".to_string(),
        (_, true) => base.to_string(),
        _ => format!("{base}/{}", parts.join("/")),
    })
}

/// "a/b/" for "a/b/c.txt" and "a/b/c/"; "" at the top.
pub fn parent_key(key: &str) -> String {
    let k = key.trim_end_matches('/');
    match k.rfind('/') {
        Some(i) => k[..=i].to_string(),
        None => String::new(),
    }
}

/// A write into `dir` found it gone (deleted elsewhere): forget it and its parents as "known to
/// exist", so the next write makes them again instead of failing the same way until reconnect.
pub fn forget_dir_chain(known: &Mutex<std::collections::HashSet<String>>, dir: &str) {
    let mut k = known.lock().unwrap();
    let mut d = dir_prefix(dir);
    while !d.is_empty() {
        k.remove(&d);
        d = parent_key(&d);
    }
}

/// The last part of a key.
pub fn file_name(key: &str) -> &str {
    let k = key.trim_end_matches('/');
    k.rsplit('/').next().unwrap_or(k)
}

/// The folder key of a listing ("" or ending with `/`).
pub fn dir_prefix(dir: &str) -> String {
    match dir.trim_matches('/') {
        "" => String::new(),
        d => format!("{d}/"),
    }
}

/// A sibling name to write to before renaming over the target, so a half-written file never
/// takes the real name.
pub fn temp_key(key: &str) -> String {
    let tag = &uuid::Uuid::new_v4().simple().to_string()[..12];
    // "." + ".kybl-" + the tag
    format!("{}.{}.kybl-{tag}", parent_key(key), fit_name(file_name(key), 7 + tag.len()))
}

/// The longest file name most file systems and servers take, in bytes.
const NAME_MAX: usize = 255;

/// `name` cut short (at a character boundary) so that, with `extra` bytes added, it still makes
/// a valid file name. A temporary name is only a handle: a long name (CJK takes 3 bytes a
/// character) mustn't make the temporary file impossible when the real name fits.
pub fn fit_name(name: &str, extra: usize) -> &str {
    let room = NAME_MAX.saturating_sub(extra);
    if name.len() <= room {
        return name;
    }
    let mut end = room;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

pub fn root_info(name: String) -> RootInfo {
    RootInfo { id: String::new(), name, kind: RootKind::Folder, created: None, read_only: false, start: None }
}

/// What a single-root server connection is called: the host, plus the base folder if any.
pub fn root_name(host: &str, base: &str) -> String {
    let host = bare_host(host);
    match base.trim_matches('/') {
        "" => host,
        b => format!("{host}/{b}"),
    }
}

/// A stand-in ETag for stores without one: changes whenever size or modification time does.
pub fn weak_etag(size: u64, modified: Option<i64>) -> String {
    format!("{:x}-{:x}", modified.unwrap_or(0), size)
}

pub fn mime_of(key: &str) -> String {
    mime_guess::from_path(key).first_or_octet_stream().to_string()
}

// ---------------------------------------------------------------- listing pages

/// Servers list a whole folder in one go. The listing is kept for a minute so the next pages
/// come from it instead of listing again; a fresh first page always asks the server. Pages are
/// cut with [`page_after`], so a listing taken again in between (it expired, or something was
/// written there) carries on after the last name sent instead of at a count that has shifted.
#[derive(Default)]
pub struct PageCache {
    inner: Mutex<HashMap<String, (Instant, Arc<Listing>)>>,
}

/// A whole folder: subfolder keys and files, sorted, and what is known about some folders.
type Listing = (Vec<String>, Vec<Entry>, HashMap<String, Entry>);

impl PageCache {
    const KEEP: Duration = Duration::from_secs(60);

    /// One page of `dir`, listing it with `fetch` (folders and files, in any order) on the first
    /// page or when the kept listing is gone.
    pub async fn page<F, Fut>(&self, dir: &str, token: Option<String>, fetch: F) -> SResult<Page>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = SResult<(Vec<String>, Vec<Entry>)>>,
    {
        self.page_with_info(dir, token, || async { fetch().await.map(|(d, f)| (d, f, vec![])) }).await
    }

    /// [`page`](Self::page) for stores that say more about folders than their names (permissions,
    /// link targets): `fetch` also answers those, as entries keyed like the folders.
    pub async fn page_with_info<F, Fut>(&self, dir: &str, token: Option<String>, fetch: F) -> SResult<Page>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = SResult<(Vec<String>, Vec<Entry>, Vec<Entry>)>>,
    {
        let kept = {
            // expired listings go on every call, not only on paged ones
            let mut m = self.inner.lock().unwrap();
            m.retain(|_, (at, _)| at.elapsed() < Self::KEEP);
            if token.is_some() { m.get(dir).map(|(_, l)| l.clone()) } else { None }
        };
        let listing = match kept {
            Some(l) => l,
            None => {
                let (mut folders, mut files, info) = fetch().await?;
                sort_listing(&mut folders, &mut files);
                let info = info.into_iter().map(|e| (e.key.clone(), e)).collect();
                let l = Arc::new((folders, files, info));
                if folders_and_files(&l) > PAGE {
                    self.inner.lock().unwrap().insert(dir.to_string(), (Instant::now(), l.clone()));
                }
                l
            }
        };
        let (folders, files, info) = &*listing;
        let mut page = page_after(folders, files, token.as_deref());
        page.folder_info = page.folders.iter().filter_map(|f| info.get(f).cloned()).collect();
        Ok(page)
    }

    /// Something changed below `dir` (or anywhere, for ""): forget kept listings there.
    pub fn forget(&self, key: &str) {
        let parent = parent_key(key);
        self.inner.lock().unwrap().retain(|d, _| *d != parent && !d.starts_with(key));
    }
}

fn folders_and_files(l: &Listing) -> usize {
    l.0.len() + l.1.len()
}

/// Name order, ignoring case; names that differ only in case keep a fixed order between them.
fn order(key: &str) -> (String, &str) {
    (key.to_lowercase(), key)
}

/// Sorts a whole folder the way [`page_after`] cuts it.
pub fn sort_listing(folders: &mut [String], files: &mut [Entry]) {
    folders.sort_by(|a, b| order(a).cmp(&order(b)));
    files.sort_by(|a, b| order(&a.key).cmp(&order(&b.key)));
}

/// One page of a folder sorted by [`sort_listing`]: folders first, then files, [`PAGE`] at a time.
/// The next-page token is the last entry sent (`d:<folder key>` or `f:<file key>`), and a page
/// starts right after it, wherever that now falls. Entries added or removed between pages can't
/// make a page skip or repeat the others. A token that doesn't read starts from the top.
pub fn page_after(folders: &[String], files: &[Entry], token: Option<&str>) -> Page {
    let (fstart, gstart) = match token.and_then(|t| t.split_once(':')) {
        Some(("d", k)) => (folders.partition_point(|f| order(f) <= order(k)), 0),
        Some(("f", k)) => (folders.len(), files.partition_point(|e| order(&e.key) <= order(k))),
        _ => (0, 0),
    };
    let page_folders: Vec<String> = folders[fstart..].iter().take(PAGE).cloned().collect();
    let page_files: Vec<Entry> = files[gstart..].iter().take(PAGE - page_folders.len()).cloned().collect();
    let left = (folders.len() - fstart) + (files.len() - gstart) - page_folders.len() - page_files.len();
    let next_token = (left > 0).then(|| match page_files.last() {
        Some(e) => format!("f:{}", e.key),
        None => format!("d:{}", page_folders.last().map(String::as_str).unwrap_or_default()),
    });
    Page { folders: page_folders, objects: page_files, next_token, folder_info: vec![] }
}

// ---------------------------------------------------------------- writes

/// The bytes of a write and how many there are, when known.
pub async fn source_stream(src: WriteSource) -> SResult<(ByteStream, Option<u64>)> {
    source_stream_from(src, 0).await
}

/// The bytes of a write from byte `offset` on (a resumed upload), and how many the whole source
/// has, when known. A local file is read from there; a stream that can be opened again at an
/// offset is; any other is read and the first bytes dropped.
pub async fn source_stream_from(src: WriteSource, offset: u64) -> SResult<(ByteStream, Option<u64>)> {
    Ok(match src {
        WriteSource::Path(p) => {
            let mut f = tokio::fs::File::open(&p).await?;
            let len = f.metadata().await?.len();
            if offset > 0 {
                use tokio::io::AsyncSeekExt;
                f.seek(io::SeekFrom::Start(offset.min(len))).await?;
            }
            let s = futures_util::stream::unfold(f, |mut f| async move {
                let mut buf = BytesMut::zeroed(CHUNK);
                match f.read(&mut buf).await {
                    Ok(0) => None,
                    Ok(n) => {
                        buf.truncate(n);
                        Some((Ok(buf.freeze()), f))
                    }
                    Err(e) => Some((Err(e), f)),
                }
            });
            (Box::pin(s), Some(len))
        }
        WriteSource::Bytes(b) => {
            let n = b.len() as u64;
            let rest = b.slice((offset.min(n)) as usize..);
            (Box::pin(futures_util::stream::iter([Ok::<Bytes, io::Error>(rest)])), Some(n))
        }
        WriteSource::Stream { len, body, .. } if offset == 0 => (body, len),
        WriteSource::Stream { len, reopen: Some(reopen), .. } => (reopen(offset).await?, len),
        WriteSource::Stream { len, body, reopen: None } => (skip_start(body, offset), len),
    })
}

/// `body` without its first `n` bytes.
fn skip_start(body: ByteStream, n: u64) -> ByteStream {
    Box::pin(futures_util::stream::unfold((body, n), |(mut body, mut left)| async move {
        loop {
            match body.next().await? {
                Ok(mut c) if left > 0 => {
                    let k = left.min(c.len() as u64) as usize;
                    left -= k as u64;
                    let _ = c.split_to(k);
                    if !c.is_empty() {
                        return Some((Ok(c), (body, 0)));
                    }
                }
                other => return Some((other, (body, left))),
            }
        }
    }))
}

/// How many bytes a write's source has, when that is known without reading it.
pub fn source_len(src: &WriteSource) -> impl std::future::Future<Output = Option<u64>> + Send + 'static {
    let known = match src {
        WriteSource::Path(p) => Err(p.clone()),
        WriteSource::Bytes(b) => Ok(Some(b.len() as u64)),
        WriteSource::Stream { len, .. } => Ok(*len),
    };
    async move {
        match known {
            Ok(n) => n,
            Err(p) => tokio::fs::metadata(p).await.ok().map(|m| m.len()),
        }
    }
}

/// Whether `tmp` names a temporary file Kybl writes `path` into (in the same folder, with
/// `.kybl-` in its name): only such a file is ever carried on with or removed for a resume.
pub fn is_temp_for(tmp: &str, path: &str) -> bool {
    let (dir, name) = (parent_key(tmp), file_name(tmp));
    // a long name's temporary file holds the start of it (see `fit_name`)
    let cut = name.strip_prefix('.').and_then(|n| n.rsplit_once(".kybl-")).is_some_and(|(n, _)| !n.is_empty() && file_name(path).starts_with(n));
    dir == parent_key(path) && !name.contains('/') && name.contains(".kybl-") && (cut || name.contains(file_name(path).split('.').next().unwrap_or_default()))
}

/// Where an interrupted upload to a server's temporary file (SFTP, FTP) carries on: the bytes
/// already there, when that many make sense for a source of `len` bytes; None to start over.
pub fn resume_offset(have: Option<u64>, len: Option<u64>) -> Option<u64> {
    match (have, len) {
        (Some(h), Some(l)) if h > 0 && h <= l => Some(h),
        (Some(h), None) if h > 0 => Some(h),
        _ => None,
    }
}

/// The resume state a server backend hands out for an upload into the temporary file `tmp_key`
/// (announced as part 0, as `WriteOpts::on_part` expects); `done` bytes are there already.
pub fn announce_temp(opts: &WriteOpts<'_>, tmp_key: &str, done: u64) {
    if let Some(f) = opts.on_part {
        f(PartRecord { number: 0, size: done, etag: tmp_key.to_string() });
    }
}

/// Counts what goes out: reports progress every 150 ms, keeps to the shared bandwidth cap and
/// notices a cancel. Each backend's write loop calls [`Meter::sent`] per chunk.
pub struct Meter<'a> {
    pub done: u64,
    total: Option<u64>,
    last: Instant,
    progress: Progress<'a>,
    cancel: &'a AtomicBool,
    lane: Lane,
}

impl<'a> Meter<'a> {
    pub fn new(total: Option<u64>, progress: Progress<'a>, cancel: &'a AtomicBool) -> Self {
        Self::starting_at(0, total, progress, cancel)
    }

    /// A write that carries on at byte `done` (a resumed upload): progress counts from there.
    pub fn starting_at(done: u64, total: Option<u64>, progress: Progress<'a>, cancel: &'a AtomicBool) -> Self {
        progress(done, total.unwrap_or(0));
        Self { done, total, last: Instant::now(), progress, cancel, lane: UP.lane() }
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// After `n` more bytes went out: progress, then wait as long as the cap asks.
    pub async fn sent(&mut self, n: usize) {
        self.done += n as u64;
        if self.last.elapsed() > Duration::from_millis(150) {
            (self.progress)(self.done, self.total.unwrap_or(self.done).max(self.done));
            self.last = Instant::now();
        }
        self.lane.throttle_unless(n, Some(self.cancel)).await;
    }

    pub fn finish(&self) {
        (self.progress)(self.done, self.total.unwrap_or(self.done).max(self.done));
    }
}

/// Whether a write may go ahead, for stores that check by reading first (`CondWrite::Compare`).
pub fn precondition_holds(pre: &Precondition, now: Option<&Entry>) -> bool {
    match (pre, now) {
        (Precondition::None, _) => true,
        (Precondition::IfNoneMatch, cur) => cur.is_none(),
        (Precondition::IfMatch(tag), Some(cur)) => cur.etag.as_deref() == Some(tag.as_str()),
        (Precondition::IfUnchanged { etag: Some(tag), .. }, Some(cur)) => cur.etag.as_deref() == Some(tag.as_str()),
        (Precondition::IfUnchanged { etag: None, size, modified }, Some(cur)) => cur.size == *size && cur.modified == *modified,
        _ => false,
    }
}

/// Reads a range of a stream that came whole (a server that ignored the range): skips to
/// `start`, stops at `end`.
pub fn slice_stream(body: ByteStream, start: u64, end: Option<u64>) -> ByteStream {
    Box::pin(
        futures_util::stream::unfold((body, 0u64), move |(mut body, mut pos)| async move {
            loop {
                if end.is_some_and(|e| pos >= e) {
                    return None;
                }
                let chunk = match body.next().await? {
                    Ok(c) => c,
                    Err(e) => return Some((Err(e), (body, u64::MAX))),
                };
                let (from, to) = (pos, pos + chunk.len() as u64);
                pos = to;
                if to <= start {
                    continue;
                }
                let lo = start.saturating_sub(from) as usize;
                let hi = end.map_or(chunk.len(), |e| (e.min(to) - from) as usize);
                return Some((Ok(chunk.slice(lo..hi)), (body, pos)));
            }
        })
        .fuse(),
    )
}

// ---------------------------------------------------------------- errors

/// Errors connecting to a server, said plainly.
pub fn connect_error(e: &io::Error, host: &str) -> StorageError {
    use io::ErrorKind as K;
    let say = match e.kind() {
        K::TimedOut => format!("{host} didn't answer in time. Check the address and your internet connection."),
        K::ConnectionRefused => format!("{host} refused the connection. Check the port, and that the server is running."),
        K::NotFound => format!("Couldn't find {host}. Check the address."),
        _ if is_dns_error(e) => format!("Couldn't find {host}. Check the address."),
        _ => format!("Couldn't reach {host}. Check the address and your internet connection."),
    };
    StorageError::new(ErrKind::Network, say).with_detail(e.to_string())
}

fn is_dns_error(e: &io::Error) -> bool {
    let s = e.to_string().to_lowercase();
    s.contains("failed to lookup") || s.contains("nodename nor servname") || s.contains("name or service not known") || s.contains("no such host")
}

pub fn wrong_login() -> StorageError {
    StorageError::new(ErrKind::NeedsAuth, "Wrong user name or password.")
}

pub fn timed_out(host: &str) -> StorageError {
    StorageError::new(ErrKind::Network, format!("{host} didn't answer in time. Check the address and your internet connection."))
        .with_detail(format!("Timed out waiting for a reply from {host}."))
}

pub fn dropped() -> StorageError {
    StorageError::new(ErrKind::Network, "The connection to the server dropped. Try again.")
}

/// An error out of a write loop: a cancel shows as Cancelled, not as the broken pipe it caused.
pub fn or_cancelled(e: StorageError, cancel: &AtomicBool) -> StorageError {
    if cancel.load(Ordering::Relaxed) { StorageError::cancelled() } else { e }
}

/// TLS failures, said plainly.
pub fn tls_error(detail: impl Into<String>) -> StorageError {
    let d = detail.into();
    let low = d.to_lowercase();
    let say = if low.contains("certificate") || low.contains("unknownissuer") || low.contains("unknown issuer") {
        "The server's security certificate isn't trusted. If the server uses its own certificate, Kybl can't connect to it securely."
    } else if low.contains("handshake") || low.contains("protocol") || low.contains("corrupt message") {
        "Couldn't start a secure connection. The server may not support encryption on this port: check the encryption setting."
    } else {
        "Couldn't start a secure connection with the server."
    };
    StorageError::new(ErrKind::Network, say).with_detail(d)
}

pub async fn with_timeout<T>(host: &str, d: Duration, f: impl Future<Output = SResult<T>>) -> SResult<T> {
    match tokio::time::timeout(d, f).await {
        Ok(r) => r,
        Err(_) => Err(timed_out(host).with_detail(format!("Timed out: no reply from {host} within {} s.", d.as_secs()))),
    }
}

/// Runs `cancel`-aware deletes of top-level items, reporting (done, total) as each finishes.
pub fn delete_items<'a>(files: &'a [String], dirs: &'a [String]) -> impl Iterator<Item = (&'a String, bool)> {
    files.iter().map(|f| (f, false)).chain(dirs.iter().map(|d| (d, true)))
}

pub fn check_cancel(cancel: &AtomicBool) -> SResult<()> {
    if cancel.load(Ordering::Relaxed) { Err(StorageError::cancelled()) } else { Ok(()) }
}

/// A delete's (done, total) in objects, for a server that empties a folder item by item: each
/// folder's contents join the total as it is read, so the count moves (and grows) while a big
/// folder goes, instead of sitting at "0 of 1" until all of it is gone.
pub struct Tally<'a> {
    done: AtomicU64,
    total: AtomicU64,
    report: &'a (dyn Fn(u64, u64) + Send + Sync),
}

impl<'a> Tally<'a> {
    pub fn new(total: u64, report: &'a (dyn Fn(u64, u64) + Send + Sync)) -> Self {
        report(0, total);
        Self { done: AtomicU64::new(0), total: AtomicU64::new(total), report }
    }
    /// `n` more objects found inside a folder being deleted
    pub fn found(&self, n: u64) {
        if n > 0 {
            let t = self.total.fetch_add(n, Ordering::Relaxed) + n;
            (self.report)(self.done.load(Ordering::Relaxed), t);
        }
    }
    /// `n` more objects gone
    pub fn removed(&self, n: u64) {
        if n > 0 {
            let d = self.done.fetch_add(n, Ordering::Relaxed) + n;
            (self.report)(d, self.total.load(Ordering::Relaxed));
        }
    }
    pub fn get(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }
}

pub fn top_refused() -> StorageError {
    StorageError::other("The top of this connection can't be deleted or moved.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tally_grows_with_what_a_folder_holds() {
        let seen = Mutex::new(Vec::new());
        let report = |d: u64, t: u64| seen.lock().unwrap().push((d, t));
        let t = Tally::new(1, &report);
        t.found(3);
        t.removed(2);
        t.found(0);
        t.removed(2);
        assert_eq!(t.get(), (4, 4));
        assert_eq!(*seen.lock().unwrap(), vec![(0, 1), (0, 4), (2, 4), (4, 4)]);
    }

    #[test]
    fn uploads_carry_on_only_into_their_own_temp_file_at_a_sensible_offset() {
        assert!(is_temp_for("a/b/.report.kybl-1f2e.tmp", "a/b/report.pdf"));
        assert!(is_temp_for(".report.kybl-1f2e.tmp", "report.pdf"));
        assert!(!is_temp_for("a/c/.report.kybl-1f2e.tmp", "a/b/report.pdf"), "another folder");
        assert!(!is_temp_for("a/b/report.pdf", "a/b/report.pdf"), "the file itself");
        assert!(!is_temp_for("a/b/.other.kybl-1f2e.tmp", "a/b/report.pdf"), "another file's");
        // a name too long for its temporary file's extra bytes is cut short, and still found
        let long = format!("a/b/{}.pdf", "\u{6587}".repeat(84));
        let tmp = temp_key(&long);
        assert!(file_name(&tmp).len() <= 255, "{}", file_name(&tmp).len());
        assert!(is_temp_for(&tmp, &long));
        assert!(!is_temp_for(&tmp, "a/b/other.pdf"));
        assert_eq!(temp_key("a/report.pdf").len(), "a/.report.pdf.kybl-".len() + 12, "a short name stays whole");
        assert_eq!(fit_name("\u{e9}\u{e9}", 254), "", "never splits a character");
        assert_eq!(fit_name("abc", 252), "abc");
        assert_eq!(fit_name("abcd", 252), "abc");
        assert_eq!(resume_offset(Some(100), Some(1000)), Some(100));
        assert_eq!(resume_offset(Some(1000), Some(1000)), Some(1000), "all there: just the rename left");
        assert_eq!(resume_offset(Some(1001), Some(1000)), None, "more than the source: start over");
        assert_eq!(resume_offset(Some(0), Some(1000)), None);
        assert_eq!(resume_offset(None, Some(1000)), None);
        assert_eq!(resume_offset(Some(5), None), Some(5));
    }

    #[test]
    fn hosts_and_ports_from_what_people_type() {
        assert_eq!(bare_host("ftp://files.example.com:2121/x"), "files.example.com");
        assert_eq!(bare_host(" example.com "), "example.com");
        assert_eq!(bare_host("me@example.com:22"), "example.com");
        assert_eq!(bare_host("[::1]:22"), "::1");
        assert_eq!(bare_host("::1"), "::1");
        assert_eq!(port_in_host("example.com:2222"), Some(2222));
        assert_eq!(port_in_host("[::1]:2222"), Some(2222));
        assert_eq!(port_in_host("::1"), None);
        assert_eq!(port_in_host("example.com"), None);
        let cfg = NetConfig { host: "example.com:2222".into(), ..Default::default() };
        assert_eq!(socket_addr(&cfg, 22), ("example.com".into(), 2222));
        let cfg = NetConfig { host: "example.com:2222".into(), port: 23, ..Default::default() };
        assert_eq!(socket_addr(&cfg, 22).1, 23);
        assert_eq!(addr_string("::1", 22), "[::1]:22");
    }

    #[test]
    fn paths_stay_under_the_base() {
        assert_eq!(clean_base(""), "/");
        assert_eq!(clean_base("srv//www/"), "/srv/www");
        assert_eq!(join("/srv", "a/b.txt").unwrap(), "/srv/a/b.txt");
        assert_eq!(join("/srv", "a/").unwrap(), "/srv/a");
        assert_eq!(join("/srv", "").unwrap(), "/srv");
        assert_eq!(join("/", "a").unwrap(), "/a");
        assert_eq!(join("/", "").unwrap(), "/");
        assert!(join("/srv", "a/../../etc").is_err());
        assert_eq!(parent_key("a/b/c.txt"), "a/b/");
        assert_eq!(parent_key("a/b/"), "a/");
        assert_eq!(parent_key("a"), "");
        assert_eq!(file_name("a/b/"), "b");
        assert_eq!(dir_prefix("/a/b"), "a/b/");
        assert_eq!(dir_prefix(""), "");
        assert!(temp_key("a/b.txt").starts_with("a/.b.txt.kybl-"));
        assert_eq!(root_name("sftp://example.com:22", "/home/me/"), "example.com/home/me");
    }

    #[test]
    fn ssh_keys_read_as_json_or_text() {
        let k = SshKey::parse(r#"{"privateKey":"-----BEGIN","passphrase":"pw"}"#).unwrap();
        assert_eq!(k.private_key, "-----BEGIN");
        assert_eq!(k.passphrase.as_deref(), Some("pw"));
        let k = SshKey::parse("-----BEGIN OPENSSH PRIVATE KEY-----\n...").unwrap();
        assert!(k.passphrase.is_none());
        assert!(SshKey::parse("  ").is_none());
        assert_eq!(format!("{k:?}"), "SshKey(..)");
    }

    #[test]
    fn a_passphrase_joins_the_saved_key() {
        assert_eq!(SshKey::passphrase_only(r#"{"passphrase":"pw"}"#).as_deref(), Some("pw"));
        assert!(SshKey::passphrase_only(r#"{"privateKey":"-----BEGIN","passphrase":"pw"}"#).is_none());
        assert!(SshKey::passphrase_only(r#"{"passphrase":""}"#).is_none());
        assert!(SshKey::passphrase_only("hunter2").is_none());
        let pem = "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----";
        let merged = SshKey::with_passphrase(pem, "pw").unwrap();
        let k = SshKey::parse(&merged).unwrap();
        assert_eq!((k.private_key.as_str(), k.passphrase.as_deref()), (pem, Some("pw")));
        // a key saved with an old passphrase gets the new one
        let again = SshKey::parse(&SshKey::with_passphrase(&merged, "new").unwrap()).unwrap();
        assert_eq!(again.passphrase.as_deref(), Some("new"));
        assert!(SshKey::with_passphrase("PuTTY-User-Key-File-3: ssh-ed25519\n", "pw").is_some());
        // a password left from password sign-in is not a key
        assert!(SshKey::with_passphrase("hunter2", "pw").is_none());
        assert!(SshKey::with_passphrase("", "pw").is_none());
    }

    #[test]
    fn whole_streams_slice_to_a_range() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let chunks: Vec<io::Result<Bytes>> = vec![Ok(Bytes::from_static(b"0123")), Ok(Bytes::from_static(b"4567")), Ok(Bytes::from_static(b"89"))];
        let s = slice_stream(Box::pin(futures_util::stream::iter(chunks)), 3, Some(9));
        let got: Vec<u8> = rt.block_on(s.map(|c| c.unwrap().to_vec()).concat());
        assert_eq!(got, b"345678");
    }

    #[test]
    fn pages_come_from_one_listing() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let cache = PageCache::default();
        let files: Vec<Entry> = (0..1500).map(|i| Entry { key: format!("f{i:04}"), ..Default::default() }).collect();
        let p1 = rt.block_on(cache.page("", None, || async { Ok((vec!["d/".to_string()], files.clone())) })).unwrap();
        assert_eq!(p1.folders, vec!["d/"]);
        assert_eq!(p1.objects.len(), PAGE - 1);
        let p2 = rt.block_on(cache.page("", p1.next_token.clone(), || async { panic!("listed again") })).unwrap();
        assert_eq!(p2.objects.len(), 501);
        assert!(p2.next_token.is_none());
    }

    #[test]
    fn pages_carry_on_after_the_last_name_when_listed_again() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let cache = PageCache::default();
        let names = |r: std::ops::Range<usize>| -> Vec<Entry> { r.map(|i| Entry { key: format!("f{i:04}"), ..Default::default() }).collect() };
        let p1 = rt.block_on(cache.page("", None, || async { Ok((vec![], names(0..2500))) })).unwrap();
        assert_eq!(p1.objects.len(), PAGE);
        // the kept listing goes (a write there, or a minute passed) and 300 already-sent files go too
        cache.forget("f0000");
        let p2 = rt.block_on(cache.page("", p1.next_token.clone(), || async { Ok((vec![], names(300..2500))) })).unwrap();
        assert_eq!(p2.objects.first().unwrap().key, "f1000", "nothing skipped");
        let p3 = rt.block_on(cache.page("", p2.next_token.clone(), || async { panic!("kept") })).unwrap();
        assert!(p3.next_token.is_none());
        let mut seen: Vec<String> = [p1, p2, p3].into_iter().flat_map(|p| p.objects).map(|e| e.key).collect();
        let n = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), n, "nothing twice");
        assert_eq!(seen.last().unwrap(), "f2499");
        assert_eq!(n, 2500);
    }

    #[test]
    fn cursors_cross_from_folders_to_files() {
        let folders: Vec<String> = (0..1200).map(|i| format!("d{i:04}/")).collect();
        let files: Vec<Entry> = (0..5).map(|i| Entry { key: format!("A{i}"), ..Default::default() }).collect();
        let p1 = page_after(&folders, &files, None);
        assert_eq!((p1.folders.len(), p1.objects.len()), (PAGE, 0));
        assert_eq!(p1.next_token.as_deref(), Some("d:d0999/"));
        let p2 = page_after(&folders, &files, p1.next_token.as_deref());
        assert_eq!((p2.folders.len(), p2.objects.len()), (200, 5));
        assert!(p2.next_token.is_none());
        // a folder created before the cursor doesn't shift the next page
        let mut more = folders.clone();
        more.insert(0, "a-new/".into());
        assert_eq!(page_after(&more, &files, p1.next_token.as_deref()).folders[0], "d1000/");
    }

    #[test]
    fn preconditions_compare() {
        let e = Entry { key: "a".into(), size: 3, modified: Some(5), etag: Some("t".into()), ..Default::default() };
        assert!(precondition_holds(&Precondition::None, None));
        assert!(precondition_holds(&Precondition::IfNoneMatch, None));
        assert!(!precondition_holds(&Precondition::IfNoneMatch, Some(&e)));
        assert!(precondition_holds(&Precondition::IfMatch("t".into()), Some(&e)));
        assert!(!precondition_holds(&Precondition::IfMatch("t".into()), None));
        assert!(precondition_holds(&Precondition::IfUnchanged { etag: None, size: 3, modified: Some(5) }, Some(&e)));
        assert!(!precondition_holds(&Precondition::IfUnchanged { etag: None, size: 4, modified: Some(5) }, Some(&e)));
    }
}

#[cfg(test)]
#[path = "net_it.rs"]
mod it;
