use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, OnceLock},
};

use aws_sdk_s3::{
    config::{
        BehaviorVersion, Credentials, Region, RequestChecksumCalculation,
        ResponseChecksumValidation, StalledStreamProtectionConfig,
    },
    error::DisplayErrorContext,
    Client,
};
use aws_smithy_http_client::{
    tls::{rustls_provider::CryptoMode, Provider},
    Builder as HttpBuilder,
};
use aws_sdk_s3::config::SharedHttpClient;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::{Mutex, Notify, Semaphore};

#[cfg_attr(target_os = "android", allow(dead_code))]
pub const KEYRING_SERVICE: &str = "app.kybl.desktop";

pub use crate::storage::ConnKind;

/// A saved connection. The secret key never lives in this struct on disk:
/// it is kept in the vault (see [`get_secret`]).
///
/// Profiles saved before other kinds existed have only the S3 fields; they load as `kind: s3`
/// with nothing to migrate. The S3 fields stay flat at the top level for that reason.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: ConnKind,
    /// the visual id (logo, presets): "aws", "hetzner", "kybl", later "sftp", "gdrive"...
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub access_key_id: String,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub path_style: bool,
    /// FTP, SFTP, WebDAV
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<NetConfig>,
    /// the sign-in kinds (Google Drive, OneDrive, Dropbox, Box)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudConfig>,
    /// Azure Blob Storage, Google Cloud Storage
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<BlobConfig>,
    /// the sidebar folder it is filed under, outermost first and slash-separated ("Clients/Acme");
    /// none for a connection at the top level
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// pinned: listed first wherever connections are listed. Like the group, it is kept on the
    /// connection itself, and only changes through `set_profile_pins`
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// A group path as it is saved: each folder trimmed, empty ones dropped, joined by "/"; `None`
/// when nothing is left (the top level).
pub fn normalize_group(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.split('/').map(str::trim).filter(|s| !s.is_empty()).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    #[default]
    None,
    /// STARTTLS / AUTH TLS on the plain port
    Explicit,
    /// TLS from the first byte (FTPS on 990, HTTPS)
    Implicit,
    /// FTP only: AUTH TLS when the server offers it, plain FTP when it refuses (FileZilla's default,
    /// "FTP over TLS if available")
    Auto,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NetAuth {
    /// the password is the connection's secret (`{id}` in the vault)
    #[default]
    Password,
    /// a private key, kept in the vault as `{id}#ssh`
    Key,
    /// the SSH agent
    Agent,
}

/// Where and how a server connection (FTP, SFTP, WebDAV) signs in.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct NetConfig {
    pub host: String,
    /// 0: the kind's usual port
    pub port: u16,
    pub user: String,
    /// the folder the connection starts in ("" for the server's own start)
    pub base_path: String,
    pub tls: TlsMode,
    pub auth: NetAuth,
    /// SFTP: the server key's SHA-256 fingerprint, trusted on first use
    pub host_key: Option<String>,
    /// FTPS and WebDAV over https: the SHA-256 fingerprint ("AB:CD:…") of the server's own
    /// certificate, trusted although it doesn't check out (see `storage::certtrust`)
    pub cert_fingerprint: Option<String>,
    /// WebDAV: the full address, when given instead of host and port
    pub url: Option<String>,
    /// SFTP: SSH tunnels (local port forwards) through the server, see `tunnels`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tunnels: Vec<crate::tunnels::TunnelDef>,
}

/// The account behind a sign-in connection. Tokens live in the vault (`{id}#oauth`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct CloudConfig {
    pub account_email: String,
    pub account_id: String,
    /// "use your own OAuth app": its client id (its secret, if any, is in `{id}#oauth`)
    pub client_id: Option<String>,
    /// Microsoft: the tenant ("common" when None)
    pub tenant: Option<String>,
    pub scopes: Vec<String>,
}

/// Azure Blob Storage / Google Cloud Storage. The account key or service account JSON is the
/// connection's secret.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct BlobConfig {
    /// Azure: the storage account name; GCS: the project id
    pub account: String,
    /// a custom endpoint (Azurite, a sovereign cloud); "" for the usual one
    pub endpoint: String,
    /// a single container / bucket to open, for keys limited to one
    pub container: Option<String>,
}

/// The vault name of a connection's extra secret: `{id}#oauth` (refresh token and the user's
/// own client secret, as JSON) or `{id}#ssh` (private key and passphrase). The main secret
/// (S3 secret key, password, account key) is stored under the bare id.
#[allow(dead_code)]
pub fn secret_key(profile_id: &str, namespace: &str) -> String {
    format!("{profile_id}#{namespace}")
}

pub struct AppState {
    pub clients: Mutex<HashMap<String, Client>>,
    /// Secrets read from the keychain vault item; `None` until first use.
    pub secrets: Mutex<Option<HashMap<String, String>>>,
    pub cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// A few transfers at a time per connection (the transfer settings say how many), so a long
    /// upload queue in one connection never holds up a download in another.
    transfer_slots: Mutex<HashMap<String, Arc<Slots>>>,
    pub thumb_slots: Arc<Semaphore>,
    /// Where the Android vault file lives (the app's private data folder); set at startup.
    pub vault_dir: OnceLock<PathBuf>,
}

impl AppState {
    pub async fn transfer_slots(&self, profile_id: &str) -> Arc<Slots> {
        self.transfer_slots
            .lock()
            .await
            .entry(profile_id.to_string())
            .or_insert_with(|| Arc::new(Slots::new(crate::transfer::tuning::concurrency)))
            .clone()
    }

    /// After the limit changed: queued transfers check whether they may start now.
    pub async fn wake_transfer_slots(&self) {
        for s in self.transfer_slots.lock().await.values() {
            s.notify.notify_waiters();
        }
    }
}

/// Transfer slots for one connection: at most `limit()` run at once, and waiting transfers start
/// in the order they were queued (one can be moved to the front: [`Slots::to_front`]). Unlike a
/// semaphore the limit can change while transfers wait or run: a lower limit lets running ones
/// finish and starts no new ones until they fit under it.
pub struct Slots {
    st: std::sync::Mutex<SlotState>,
    notify: Notify,
    limit: fn() -> usize,
}

/// Places in line count up from the middle of the range, and moves to the front count down from
/// there, so either way there is room.
const MIDDLE: u64 = 1 << 62;

#[derive(Default)]
struct SlotState {
    running: usize,
    /// the next place at the back, and the last one given at the front
    back: u64,
    front: u64,
    next_serial: u64,
    /// (place in line, ticket serial)
    waiting: BTreeSet<(u64, u64)>,
    /// ticket serial → its place in line
    place: HashMap<u64, u64>,
    /// transfer id → its ticket serial
    named: HashMap<String, u64>,
}

impl SlotState {
    fn leave(&mut self, serial: u64) {
        if let Some(p) = self.place.remove(&serial) {
            self.waiting.remove(&(p, serial));
        }
        self.named.retain(|_, s| *s != serial);
    }
}

/// A running transfer's slot; dropping it lets the next one start.
pub struct SlotGuard(Arc<Slots>);

impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.0.st.lock().unwrap().running -= 1;
        self.0.notify.notify_waiters();
    }
}

/// A place in the queue, given up if the wait is abandoned (a cancelled transfer).
struct Ticket<'a> {
    slots: &'a Slots,
    serial: u64,
    queued: bool,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if self.queued {
            self.slots.st.lock().unwrap().leave(self.serial);
            self.slots.notify.notify_waiters();
        }
    }
}

impl Slots {
    pub fn new(limit: fn() -> usize) -> Self {
        Self { st: Default::default(), notify: Notify::new(), limit }
    }

    #[allow(dead_code)]
    pub async fn acquire(self: &Arc<Self>) -> SlotGuard {
        self.wait_in_line(None).await
    }

    /// [`Slots::acquire`] for the transfer `id`, which [`Slots::to_front`] can move up.
    pub async fn acquire_as(self: &Arc<Self>, id: &str) -> SlotGuard {
        self.wait_in_line(Some(id)).await
    }

    /// Moves the waiting transfer `id` to the front of the line; false when it isn't waiting.
    pub fn to_front(&self, id: &str) -> bool {
        let mut st = self.st.lock().unwrap();
        let Some(&serial) = st.named.get(id) else { return false };
        let Some(old) = st.place.get(&serial).copied() else { return false };
        st.waiting.remove(&(old, serial));
        if st.front == 0 {
            st.front = MIDDLE;
        }
        st.front -= 1;
        let p = st.front;
        st.waiting.insert((p, serial));
        st.place.insert(serial, p);
        drop(st);
        self.notify.notify_waiters();
        true
    }

    async fn wait_in_line(self: &Arc<Self>, id: Option<&str>) -> SlotGuard {
        let mut ticket = {
            let mut st = self.st.lock().unwrap();
            if st.back == 0 {
                st.back = MIDDLE;
            }
            let (p, serial) = (st.back, st.next_serial);
            st.back += 1;
            st.next_serial += 1;
            st.waiting.insert((p, serial));
            st.place.insert(serial, p);
            if let Some(id) = id {
                st.named.insert(id.to_string(), serial);
            }
            Ticket { slots: self, serial, queued: true }
        };
        loop {
            // registered before looking, so a slot freed in between still wakes us
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut st = self.st.lock().unwrap();
                if st.running < (self.limit)().max(1) && st.waiting.first().map(|w| w.1) == Some(ticket.serial) {
                    st.leave(ticket.serial);
                    st.running += 1;
                    ticket.queued = false;
                    drop(st);
                    // the next in line may fit too
                    self.notify.notify_waiters();
                    return SlotGuard(self.clone());
                }
            }
            notified.await;
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            clients: Mutex::new(HashMap::new()),
            secrets: Mutex::new(None),
            cancels: Mutex::new(HashMap::new()),
            transfer_slots: Mutex::new(HashMap::new()),
            thumb_slots: Arc::new(Semaphore::new(4)),
            vault_dir: OnceLock::new(),
        }
    }
}

pub fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// A storage error as shown to people: a plain sentence saying what went wrong and what to do,
/// then a blank line and the full technical error (the UI keeps that part behind "Details").
/// Errors with no known reading come through as the technical text alone.
pub fn sdk_err<E: std::error::Error + 'static>(e: E) -> String {
    let raw = DisplayErrorContext(&e).to_string();
    match friendly(&e, &raw) {
        Some(say) => format!("{say}\n\n{raw}"),
        None => raw,
    }
}

/// Just the plain sentence when there is one, for short lists such as sync problems.
/// (Sync reports the backends' own plain errors since it works over any connection.)
#[allow(dead_code)]
pub fn sdk_err_brief<E: std::error::Error + 'static>(e: E) -> String {
    let raw = DisplayErrorContext(&e).to_string();
    friendly(&e, &raw).map(str::to_string).unwrap_or(raw)
}

const REFUSED: &str = "Can't reach the storage server. Nothing is answering at that address: check the connection's endpoint, or that the server is running.";
const TIMED_OUT: &str = "The storage server didn't answer in time. Check your internet connection and the connection's endpoint.";
const DROPPED: &str = "The connection to the storage server dropped. Try again.";

/// Reads what went wrong from the error chain (network failures) and the S3 error code.
fn friendly(e: &(dyn std::error::Error + 'static), raw: &str) -> Option<&'static str> {
    use std::io::ErrorKind;
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(c) = cur {
        if let Some(io) = c.downcast_ref::<std::io::Error>() {
            match io.kind() {
                ErrorKind::ConnectionRefused => return Some(REFUSED),
                ErrorKind::TimedOut => return Some(TIMED_OUT),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => return Some(DROPPED),
                _ => {}
            }
        }
        cur = c.source();
    }
    let has = |needles: &[&str]| needles.iter().any(|n| raw.contains(n));
    let lower = raw.to_ascii_lowercase();
    let says = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    Some(if has(&["InvalidAccessKeyId"]) {
        "This server doesn't recognise the access key. Edit the connection and check the access key."
    } else if has(&["SignatureDoesNotMatch"]) {
        "The secret key doesn't match the access key. Edit the connection and enter the secret key again."
    } else if has(&["ExpiredToken", "TokenRefreshRequired"]) {
        "The connection's credentials have expired. Edit the connection and enter fresh keys."
    } else if has(&["RequestTimeTooSkewed"]) {
        "Your computer's clock is off, so the server refuses requests. Set the clock automatically and try again."
    } else if has(&["NoSuchBucket"]) {
        "This bucket doesn't exist on the server, or it was deleted."
    } else if has(&["NoSuchKey"]) {
        "This file isn't there any more. It may have been moved or deleted."
    } else if has(&["PermanentRedirect", "AuthorizationHeaderMalformed", "IncorrectEndpoint"]) {
        "This bucket lives in another region. Edit the connection and set its region."
    } else if has(&["AccessDenied", "AllAccessDisabled"]) || says(&["status: 403", "forbidden"]) {
        "Access denied. This key isn't allowed to do that. If the key is brand new, give it a few minutes: some providers take a while to activate new keys."
    } else if has(&["SlowDown", "TooManyRequests"]) || says(&["status: 429", "status: 503"]) {
        "The server is busy and asked to slow down. Try again in a moment."
    } else if has(&["NotImplemented"]) {
        "This storage server doesn't support that operation."
    } else if has(&["EntityTooLarge"]) {
        "The file is too large for this server."
    } else if has(&["QuotaExceeded", "XMinioStorageFull"]) {
        "The storage is full, or over its quota."
    } else if has(&["InternalError"]) || says(&["status: 500", "status: 502"]) {
        "The storage server ran into a problem of its own. Try again later."
    } else if says(&["connection refused"]) {
        REFUSED
    } else if says(&["dns error", "failed to lookup address", "nodename nor servname", "name or service not known"]) {
        "Can't find the storage server. Check the connection's endpoint address and your internet connection."
    } else if says(&["certificate", "handshake"]) {
        "Couldn't open a secure connection to the server: its certificate isn't trusted. Check the endpoint address."
    } else if says(&["timeouterror", "timed out", "operation timeout"]) {
        TIMED_OUT
    } else if says(&["connection reset", "broken pipe", "connection closed"]) {
        DROPPED
    } else if says(&["dispatchfailure"]) {
        "Can't reach the storage server. Check your internet connection and the connection's endpoint."
    } else {
        return None;
    })
}

fn profiles_path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(err)?;
    std::fs::create_dir_all(&dir).map_err(err)?;
    Ok(dir.join("profiles.json"))
}

pub fn load_profiles<R: Runtime>(app: &AppHandle<R>) -> Result<Vec<Profile>, String> {
    load_profiles_from(&profiles_path(app)?)
}

/// The saved connections in `profiles.json` at `path`, without an `AppHandle` (for code that
/// runs without the app's window, such as background backup).
pub fn load_profiles_from(path: &std::path::Path) -> Result<Vec<Profile>, String> {
    if !path.exists() {
        return Ok(vec![]);
    }
    let raw = std::fs::read_to_string(path).map_err(err)?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&raw).map_err(err)?;
    // one a newer Kybl wrote that this one can't read (a new setting's value) is left out here,
    // not the whole list, and kept as it is by the next save
    Ok(list.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

/// What `profiles.json` becomes: `profiles`, plus what this version can't read of the list it
/// replaces (`old`), kept as it was. A connection of a kind a newer Kybl made (`Unknown`) keeps
/// its saved form, with only the name and group changed here; entries this version can't read
/// at all stay as they are.
fn profiles_to_save(old: Option<Vec<serde_json::Value>>, profiles: &[Profile]) -> Result<Vec<serde_json::Value>, String> {
    let old = old.unwrap_or_default();
    let id_of = |v: &serde_json::Value| v.get("id").and_then(|i| i.as_str()).map(str::to_string);
    let mut out = Vec::with_capacity(profiles.len());
    for p in profiles {
        let mine = serde_json::to_value(p).map_err(err)?;
        let saved = (p.kind == ConnKind::Unknown).then(|| old.iter().find(|v| id_of(v).as_deref() == Some(p.id.as_str()))).flatten();
        match saved {
            Some(serde_json::Value::Object(saved)) => {
                let mut keep = saved.clone();
                for k in ["name", "group", "pinned"] {
                    match mine.get(k) {
                        Some(v) => keep.insert(k.to_string(), v.clone()),
                        None => keep.remove(k),
                    };
                }
                out.push(serde_json::Value::Object(keep));
            }
            _ => out.push(mine),
        }
    }
    let ids: std::collections::HashSet<&str> = profiles.iter().map(|p| p.id.as_str()).collect();
    for v in old {
        if serde_json::from_value::<Profile>(v.clone()).is_err() && id_of(&v).is_none_or(|i| !ids.contains(i.as_str())) {
            out.push(v);
        }
    }
    Ok(out)
}

/// The entries of a JSON list this version can read; one it can't (a value a newer Kybl wrote)
/// is left out, not the whole list (B5-4). Anything but a list: none.
pub fn parse_list<T: serde::de::DeserializeOwned>(v: Option<&serde_json::Value>) -> Vec<T> {
    v.and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|e| serde_json::from_value(e.clone()).ok()).collect()).unwrap_or_default()
}

/// A list about to replace `old`: `new`, plus the entries of `old` this version can't read as
/// `T` (whose ids `new` doesn't have), kept as they were, so a save never drops them (B5-4).
pub fn keep_unreadable<T: serde::de::DeserializeOwned>(old: Option<&serde_json::Value>, mut new: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    let id_of = |v: &serde_json::Value| v.get("id").and_then(|i| i.as_str()).map(str::to_string);
    let ids: std::collections::HashSet<String> = new.iter().filter_map(id_of).collect();
    for v in old.and_then(|o| o.as_array()).into_iter().flatten() {
        if serde_json::from_value::<T>(v.clone()).is_err() && id_of(v).is_none_or(|i| !ids.contains(&i)) {
            new.push(v.clone());
        }
    }
    new
}

/// What the state file at `path` holds before a save replaces it (`None`: no file). One that
/// can't be read is an error, so nothing is written over it; one that isn't JSON is copied aside
/// first (`<name>.unreadable-<time>`), so a save never silently drops what it held (B5-4).
pub fn json_before_save(path: &std::path::Path) -> Result<Option<serde_json::Value>, String> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Couldn't read {} to update it: {e}", path.display())),
    };
    match serde_json::from_slice(&raw) {
        Ok(v) => Ok(Some(v)),
        Err(_) => {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            std::fs::copy(path, path.with_file_name(format!("{name}.unreadable-{secs}"))).map_err(|e| format!("Couldn't set the damaged {name} aside: {e}"))?;
            Ok(None)
        }
    }
}

/// Held from loading the connections to saving them, so two changes can't each save the list
/// they loaded and lose the other's ([`lock_profiles`]).
pub struct ProfilesLock(#[allow(dead_code)] tokio::sync::MutexGuard<'static, ()>);

/// Every change to `profiles.json` holds this from its load to its save.
pub async fn lock_profiles() -> ProfilesLock {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    ProfilesLock(LOCK.get_or_init(Default::default).lock().await)
}

/// Saves the connections (under [`lock_profiles`]): a new file next to the old one, flushed to
/// disk, then renamed over it, so a crash or a full disk never leaves the list empty or cut off.
pub fn save_profiles<R: Runtime>(app: &AppHandle<R>, profiles: &[Profile], _held: &ProfilesLock) -> Result<(), String> {
    let path = profiles_path(app)?;
    let old = std::fs::read(&path).ok().and_then(|raw| serde_json::from_slice::<Vec<serde_json::Value>>(&raw).ok());
    let raw = serde_json::to_string_pretty(&profiles_to_save(old, profiles)?).map_err(err)?;
    write_atomic(&path, raw.as_bytes()).map_err(|e| format!("Couldn't save the connections: {e}"))
}

/// Writes `bytes` to `path` through a temporary file of its own in the same folder (a unique
/// name, so two writers, a second running Kybl among them, never write into one file) and a
/// rename. Every file written this way is app state (connections, secrets, drives, settings):
/// on Linux and macOS it is this account's only (0600), also one an older build left readable.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let res = (|| {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        // a new file: 0600 from its creation (the umask can only take bits away), so the old
        // file's mode never carries over. No chmod after it: a filesystem that refuses chmod
        // (exFAT, some network and FUSE mounts) must not make every save fail (B5-1).
        let mut f = o.open(&tmp)?;
        #[cfg(not(unix))]
        if let Ok(meta) = std::fs::metadata(path) {
            let _ = f.set_permissions(meta.permissions());
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        // the rename itself, on disk
        #[cfg(unix)]
        if let Some(dir) = path.parent() {
            let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Computers and iOS: vault v2 (see `keyvault`), an encrypted file whose key is the one keychain
/// item. The secrets of earlier versions (one keychain item holding them all) move into it on
/// the first read.
#[cfg(not(target_os = "android"))]
mod vault {
    use std::collections::HashMap;
    use std::path::Path;

    use super::KEYRING_SERVICE;
    use crate::keyvault::{self, Keychain};

    /// Legacy storage: one keychain item per connection. Only read to migrate into the vault.
    pub struct Legacy(keyring::Entry);

    impl Legacy {
        pub fn get(&self) -> Option<String> {
            self.0.get_password().ok()
        }
        /// Removes the item; "there is none" counts as done.
        pub fn delete(&self) -> Result<(), String> {
            match self.0.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }

    pub fn legacy(profile_id: &str) -> Option<Legacy> {
        keyring::Entry::new(KEYRING_SERVICE, profile_id).ok().map(Legacy)
    }

    /// The OS keychain (macOS / iOS Keychain, Windows Credential Manager, Secret Service).
    struct Os;

    impl Keychain for Os {
        fn get(&self, account: &str) -> Result<Option<String>, String> {
            match keyring::Entry::new(KEYRING_SERVICE, account).map_err(|e| e.to_string())?.get_password() {
                Ok(v) => Ok(Some(v)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        }
        fn set(&self, account: &str, value: &str) -> Result<(), String> {
            keyring::Entry::new(KEYRING_SERVICE, account).map_err(|e| e.to_string())?.set_password(value).map_err(|e| e.to_string())
        }
        fn delete(&self, account: &str) -> Result<(), String> {
            match keyring::Entry::new(KEYRING_SERVICE, account).map_err(|e| e.to_string())?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }

    pub fn read(dir: Option<&Path>) -> Result<HashMap<String, String>, String> {
        keyvault::read(dir.ok_or("No private storage folder")?, &Os)
    }

    pub fn write(dir: Option<&Path>, map: &HashMap<String, String>) -> Result<(), String> {
        keyvault::write(dir.ok_or("No private storage folder")?, &Os, map)
    }
}

/// Android has no keychain the `keyring` crate can reach, so the vault is a file in the app's
/// private storage: other apps cannot read it, and the manifest keeps it out of cloud backups.
#[cfg(target_os = "android")]
mod vault {
    use std::collections::HashMap;
    use std::path::Path;

    pub struct Legacy;

    impl Legacy {
        pub fn get(&self) -> Option<String> {
            None
        }
        pub fn delete(&self) -> Result<(), String> {
            Ok(())
        }
    }

    pub fn legacy(_profile_id: &str) -> Option<Legacy> {
        None
    }

    // Sealed with an Android Keystore key; the plain `secrets.json` of earlier versions is
    // moved into the sealed file without ever losing a key (see `platform::vault`).
    pub fn read(dir: Option<&Path>) -> Result<HashMap<String, String>, String> {
        crate::platform::vault::read(dir.ok_or("No private storage folder")?, &crate::platform::android::Keystore)
    }

    pub fn write(dir: Option<&Path>, map: &HashMap<String, String>) -> Result<(), String> {
        crate::platform::vault::write(dir.ok_or("No private storage folder")?, map, &crate::platform::android::Keystore)
    }
}

/// The secret key for a connection, if one is stored. The vault is read from the keychain once
/// per launch and cached. A secret still stored the old way (one item per connection) is moved
/// into the vault the first time it is needed.
pub async fn get_secret(state: &AppState, profile_id: &str) -> Result<Option<String>, String> {
    let dir = state.vault_dir.get().map(PathBuf::as_path);
    let mut guard = state.secrets.lock().await;
    if guard.is_none() {
        *guard = Some(vault::read(dir)?);
    }
    let map = guard.as_mut().expect("vault loaded above");
    if let Some(s) = map.get(profile_id) {
        return Ok(Some(s.clone()));
    }
    // the oldest versions only ever kept main secrets, one keychain item per connection
    if profile_id.contains('#') {
        return Ok(None);
    }
    let Some(legacy) = vault::legacy(profile_id) else { return Ok(None) };
    match legacy.get() {
        Some(secret) => {
            let mut next = map.clone();
            next.insert(profile_id.to_string(), secret.clone());
            // only drop the old item once the vault really holds the secret (and only then is
            // it in the map: otherwise the next read tries the move again)
            if vault::write(dir, &next).is_ok() {
                *map = next;
                let _ = legacy.delete();
            }
            Ok(Some(secret))
        }
        None => Ok(None),
    }
}

/// Changes the vault: `f` changes a copy of it (true: something changed), which is written and
/// only then takes the place of the one in memory. A write that fails leaves memory as it was,
/// so the app never runs on a secret the disk doesn't hold, or without one it does (B3-4).
///
/// Another running copy of Kybl (`open -n`, a second start on Windows or Linux) shares the vault
/// file: each change starts from the file as it is now, read under a lock both copies take, so
/// one copy's stale map never writes away a secret the other just saved (a new password, a
/// renewed sign-in token).
async fn change_vault(state: &AppState, f: impl FnOnce(&mut HashMap<String, String>) -> bool) -> Result<(), String> {
    let dir = state.vault_dir.get().map(PathBuf::as_path);
    let mut guard = state.secrets.lock().await;
    let _across = dir.and_then(lock_vault_file);
    let fresh = match (dir, guard.as_ref()) {
        (Some(_), _) | (None, None) => vault::read(dir)?,
        (None, Some(m)) => m.clone(),
    };
    let mut next = fresh.clone();
    if f(&mut next) {
        vault::write(dir, &next)?;
        *guard = Some(next);
    } else {
        *guard = Some(fresh);
    }
    Ok(())
}

/// Holds the vault's lock file (`vault.lock`) until dropped. Best effort: without it (a file
/// system that can't lock) a change still starts from the file as it is.
fn lock_vault_file(dir: &std::path::Path) -> Option<std::fs::File> {
    std::fs::create_dir_all(dir).ok()?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("vault.lock")).ok()?;
    f.lock().ok()?;
    Some(f)
}

pub async fn set_secret(state: &AppState, profile_id: &str, secret: &str) -> Result<(), String> {
    change_vault(state, |m| m.insert(profile_id.to_string(), secret.to_string()).is_none_or(|old| old != secret)).await?;
    // the vault now holds this key, and the vault is read first: a stale old item is harmless
    if !profile_id.contains('#')
        && let Some(legacy) = vault::legacy(profile_id)
    {
        let _ = legacy.delete();
    }
    Ok(())
}

/// Sets (`Some`) or removes (`None`) the secret `key`, only if `expect` accepts what it holds now
/// (`None`: nothing), in one step under the vault lock. `Ok(false)`: it held something else and
/// was left alone.
pub async fn change_secret_if(
    state: &AppState,
    key: &str,
    expect: impl FnOnce(Option<&String>) -> bool,
    new: Option<String>,
) -> Result<bool, String> {
    let mut matched = false;
    change_vault(state, |m| {
        let (yes, changed) = swap_if(m, key, expect, new);
        matched = yes;
        changed
    })
    .await?;
    Ok(matched)
}

/// [`change_secret_if`] on the map: (whether `expect` accepted it, whether `m` changed).
fn swap_if(m: &mut HashMap<String, String>, key: &str, expect: impl FnOnce(Option<&String>) -> bool, new: Option<String>) -> (bool, bool) {
    if !expect(m.get(key)) {
        return (false, false);
    }
    (true, put_secret(m, key, new))
}

/// `new` into `m` under `key` (`None`: removed); true when that changed something.
fn put_secret(m: &mut HashMap<String, String>, key: &str, new: Option<String>) -> bool {
    match new {
        Some(v) => m.insert(key.to_string(), v.clone()).is_none_or(|old| old != v),
        None => m.remove(key).is_some(),
    }
}

/// Undoes a change of the secret `key` (to `wrote`, `None`: removed) whose profile list then
/// couldn't be saved: `prev` goes back (`None`: none). Only while the vault still holds what this
/// change left there, so a newer secret (another save, a renewed sign-in) is never rewound
/// (S3-4). Best effort: the save's error is what the user sees.
pub async fn undo_secret(state: &AppState, key: &str, wrote: Option<&str>, prev: Option<String>) {
    let _ = change_secret_if(state, key, |now| now.map(String::as_str) == wrote, prev).await;
}

/// Removes the oldest kind of item (one per connection) for a secret removed on purpose. One that
/// is there and can't be removed (a refused keychain prompt) is an error: `get_secret` would
/// take it back into the vault on the next read, and send the removed password again (S3-3).
fn drop_legacy(profile_id: &str) -> Result<(), String> {
    let Some(legacy) = vault::legacy(profile_id) else { return Ok(()) };
    if legacy.get().is_none() {
        return Ok(());
    }
    legacy.delete().map_err(|e| format!("Couldn't remove the saved password from the keychain, so it would still be used. Allow Kybl to change it in the keychain, then try again. ({e})"))
}

/// Forgets only a connection's main secret (a password the server no longer wants); its
/// `{id}#…` ones stay.
pub async fn remove_main_secret(state: &AppState, profile_id: &str) -> Result<(), String> {
    change_vault(state, |m| m.remove(profile_id).is_some()).await?;
    drop_legacy(profile_id)
}

/// Forgets a connection's secrets: the main one and every `{id}#…` one (sign-in tokens, SSH key).
pub async fn delete_secret(state: &AppState, profile_id: &str) -> Result<(), String> {
    let extra = format!("{profile_id}#");
    change_vault(state, |m| {
        let before = m.len();
        m.retain(|k, _| k != profile_id && !k.starts_with(&extra));
        m.len() != before
    })
    .await?;
    drop_legacy(profile_id)
}

// ---------------------------------------------------------------- secrets left by a deletion

/// Connections deleted while their secrets couldn't be removed (a failed vault write, a refused
/// keychain prompt for an old item): kept in `secrets-to-remove.json` next to the vault and
/// tried again at the next start, so the deletion is finished without the connection (B3-1).
const LEFT_SECRETS: &str = "secrets-to-remove.json";
static LEFT_SECRETS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn left_secrets_path(state: &AppState) -> Option<PathBuf> {
    state.vault_dir.get().map(|d| d.join(LEFT_SECRETS))
}

/// The ids in the list. Missing: none. Unreadable (a locked file, an I/O error): an error, so
/// the list is never rewritten from nothing and the ids in it lost (B3-6). Damaged (cut off,
/// not JSON): the ids still found in it, and a copy is set aside; `true` then, so the caller
/// writes the list again even when it doesn't change it.
fn read_left(path: &std::path::Path) -> Result<(Vec<String>, bool), String> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((vec![], false)),
        Err(e) => return Err(format!("Couldn't read the list of secrets to remove: {e}")),
    };
    if let Ok(list) = serde_json::from_slice(&raw) {
        return Ok((list, false));
    }
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let aside = path.with_file_name(format!("{LEFT_SECRETS}.unreadable-{secs}"));
    std::fs::copy(path, &aside).map_err(|e| format!("Couldn't set the damaged list of secrets to remove aside: {e}"))?;
    Ok((salvage_ids(&raw), true))
}

/// Connection ids (UUIDs) still readable in a damaged list.
fn salvage_ids(raw: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in String::from_utf8_lossy(raw).split('"') {
        if uuid::Uuid::parse_str(t).is_ok() && !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// Changes the list of connections whose secrets are still to be removed.
fn change_left(path: &std::path::Path, f: impl FnOnce(&mut Vec<String>)) -> Result<(), String> {
    let _one = LEFT_SECRETS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut list, damaged) = read_left(path)?;
    let before = list.clone();
    f(&mut list);
    if list == before && !damaged {
        return Ok(());
    }
    if list.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    write_atomic(path, &serde_json::to_vec(&list).map_err(err)?).map_err(err)
}

/// Remembers that the secrets of connection `id` are to be removed. Written ahead of the change
/// that leaves them without a connection (S3-1), so a crash in between still removes them at the
/// next start; [`retry_left_secrets`] drops the entry when the connection is still saved.
pub fn remember_left_secrets(state: &AppState, id: &str) -> Result<(), String> {
    let path = left_secrets_path(state).ok_or("No private storage folder")?;
    change_left(&path, |l| {
        if !l.iter().any(|x| x == id) {
            l.push(id.to_string());
        }
    })
}

/// Drops `id` from the list (its secrets are gone, or its connection stays after all).
pub fn unremember_left_secrets(state: &AppState, id: &str) {
    if let Some(path) = left_secrets_path(state) {
        let _ = change_left(&path, |l| l.retain(|x| x != id));
    }
}

/// Secrets of a connection that is gone but couldn't be removed now.
#[derive(Debug)]
pub struct LeftSecrets {
    /// why they couldn't be removed
    pub error: String,
    /// whether they are noted for removal at the next start
    pub queued: bool,
}

/// Removes every secret of a connection that is not saved (any more): a deleted one, or a new
/// one whose save failed after its secret was stored. Noted first, so what can't be removed now
/// is removed at the next start.
pub async fn forget_secrets_of_gone(state: &AppState, id: &str) -> Result<(), LeftSecrets> {
    let queued = remember_left_secrets(state, id);
    if let Err(e) = &queued {
        eprintln!("kybl: couldn't note a connection's secrets for removal: {e}");
    }
    finish_forgetting(state, id, queued.is_ok()).await
}

/// The removal of [`forget_secrets_of_gone`], once `id` was noted (`queued`) or couldn't be.
pub async fn finish_forgetting(state: &AppState, id: &str, queued: bool) -> Result<(), LeftSecrets> {
    match delete_secret(state, id).await {
        Ok(()) => {
            if queued {
                unremember_left_secrets(state, id);
            }
            Ok(())
        }
        Err(error) => Err(LeftSecrets { error, queued }),
    }
}

/// Removes the secrets of deleted connections that a deletion couldn't remove. `exists`: whether
/// a connection of that id is saved (again), whose secrets are then left alone. Run at start-up.
pub async fn retry_left_secrets(state: &AppState, exists: impl Fn(&str) -> bool) {
    let Some(path) = left_secrets_path(state) else { return };
    let ids = {
        let _one = LEFT_SECRETS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match read_left(&path) {
            Ok((ids, _)) => ids,
            Err(e) => {
                eprintln!("kybl: {e}");
                return;
            }
        }
    };
    for id in ids {
        if exists(&id) || delete_secret(state, &id).await.is_ok() {
            let _ = change_left(&path, |l| l.retain(|x| x != &id));
        }
    }
}

/// One HTTPS client (and so one connection pool and TLS setup) shared by every connection.
fn http_client() -> SharedHttpClient {
    static HTTP: OnceLock<SharedHttpClient> = OnceLock::new();
    HTTP.get_or_init(|| {
        let b = HttpBuilder::new().tls_provider(Provider::Rustls(CryptoMode::Ring));
        let b = b.tls_context(bundled_tls());
        crate::storage::s3_http::limited(b.build_https(), crate::storage::s3_http::QUICK)
    })
    .clone()
}

/// Mozilla's root set, bundled in, and on a computer the system's too: a fresh Windows' store gets
/// a root only once Windows' own programs need it, so a provider's can be missing (UnknownIssuer).
/// iOS and Android keep their roots where rustls can't read them (the native-roots lookup finds
/// nothing, and debug builds panic on it): Mozilla's alone there.
fn bundled_tls() -> aws_smithy_http_client::tls::TlsContext {
    use aws_smithy_http_client::tls::{TlsContext, TrustStore};
    use base64::Engine;
    let mut store = TrustStore::empty().with_native_roots(cfg!(desktop));
    for der in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        let b64 = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
        for line in b64.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(line).unwrap_or_default());
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
        store.add_pem_certificate(pem.into_bytes());
    }
    TlsContext::builder().with_trust_store(store).build().expect("bundled root certificates")
}

pub fn build_client(p: &Profile, secret: &str) -> Client {
    let creds = Credentials::new(p.access_key_id.clone(), secret.to_string(), None, None, "kybl");
    let region = if p.region.trim().is_empty() { "us-east-1" } else { p.region.trim() };
    let mut b = aws_sdk_s3::config::Builder::new()
        .behavior_version(BehaviorVersion::latest())
        .http_client(http_client())
        .credentials_provider(creds)
        .region(Region::new(region.to_string()))
        .force_path_style(p.path_style)
        // Many S3-compatible services (Ceph, MinIO, R2 ...) reject the newer
        // default integrity checksums, so only send them when an operation requires it.
        .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
        .response_checksum_validation(ResponseChecksumValidation::WhenRequired)
        .stalled_stream_protection(StalledStreamProtectionConfig::disabled());
    if !p.endpoint.trim().is_empty() {
        b = b.endpoint_url(p.endpoint.trim().to_string());
    }
    Client::from_conf(b.build())
}

pub async fn client_for<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    profile_id: &str,
) -> Result<Client, String> {
    if let Some(c) = state.clients.lock().await.get(profile_id) {
        return Ok(c.clone());
    }
    let profile = load_profiles(app)?
        .into_iter()
        .find(|p| p.id == profile_id)
        .ok_or_else(|| "Connection not found".to_string())?;
    let secret = get_secret(state, profile_id)
        .await?
        .ok_or_else(|| "No secret key is stored for this connection. Edit it and enter the key again.".to_string())?;
    let client = build_client(&profile, &secret);
    state.clients.lock().await.insert(profile_id.to_string(), client.clone());
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_is_optional_and_round_trips() {
        // profiles saved before groups existed load at the top level
        let old: Profile = serde_json::from_str(r#"{"id":"a","name":"A","provider":"aws","endpoint":"","region":"","accessKeyId":"K","pathStyle":false}"#).unwrap();
        assert_eq!(old.group, None);
        // and one without a group doesn't write the field
        assert!(!serde_json::to_string(&old).unwrap().contains("group"));
        let filed = Profile { group: Some("Clients/Acme".into()), ..old };
        let json = serde_json::to_string(&filed).unwrap();
        assert!(json.contains(r#""group":"Clients/Acme""#), "{json}");
        let back: Profile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.group.as_deref(), Some("Clients/Acme"));
    }

    #[test]
    fn atomic_writes_racing_each_other_never_mix_and_files_are_private() {
        let dir = std::env::temp_dir().join(format!("kybl-atomic-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        // two writers (two running copies of the app) saving the same file at once
        let writers: Vec<_> = (0..4u8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        write_atomic(&path, &vec![b'a' + i; 16 * 1024]).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let got = std::fs::read(&path).unwrap();
        assert_eq!(got.len(), 16 * 1024);
        assert!(got.iter().all(|b| *b == got[0]), "bytes of two writers mixed");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a temporary file was left behind");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            // a file an older build left readable by others is made private on its next save
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            write_atomic(&path, b"x").unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600, "an existing 0644 file is tightened");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The connections whose secrets a deletion couldn't remove are kept until removed, once
    /// each, and the file goes when the list is empty (B3-1).
    #[test]
    fn secrets_left_by_a_deletion_are_kept_for_the_next_start() {
        let dir = std::env::temp_dir().join(format!("kybl-left-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LEFT_SECRETS);
        let add = |id: &str| change_left(&path, |l| if !l.iter().any(|x| x == id) { l.push(id.into()) });
        add("a").unwrap();
        add("b").unwrap();
        add("a").unwrap();
        assert_eq!(read_left(&path).unwrap().0, ["a", "b"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        change_left(&path, |l| l.retain(|x| x != "a")).unwrap();
        assert_eq!(read_left(&path).unwrap().0, ["b"]);
        change_left(&path, |l| l.retain(|x| x != "b")).unwrap();
        assert!(!path.exists(), "nothing left to remove: no file");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A list that can't be read is never rewritten from nothing: an I/O error stops the change,
    /// a damaged file keeps the ids still in it and a copy (B3-6).
    #[test]
    fn an_unreadable_list_of_secrets_to_remove_keeps_its_ids() {
        let dir = std::env::temp_dir().join(format!("kybl-left-bad-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        // can't be read at all (a folder in its place stands in for a locked file or EIO)
        let path = dir.join(LEFT_SECRETS);
        std::fs::create_dir(&path).unwrap();
        assert!(change_left(&path, |l| l.push("x".into())).is_err());
        assert!(path.is_dir(), "left alone");
        std::fs::remove_dir(&path).unwrap();
        // cut off mid-write
        let a = "0b8f6c3e-6a52-4b9e-9a7e-1d2f3a4b5c6d";
        let b = "1c9e7d4f-7b63-4caf-8b8f-2e3f4a5b6c7e";
        std::fs::write(&path, format!("[\"{a}\",\"{b}\",\"2d")).unwrap();
        let c = "3e0f8e5a-8c74-4db0-9c90-3f4a5b6c7d8f";
        change_left(&path, |l| l.push(c.into())).unwrap();
        assert_eq!(read_left(&path).unwrap().0, [a, b, c]);
        let aside = std::fs::read_dir(&dir).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().contains(".unreadable-")).count();
        assert_eq!(aside, 1, "the damaged file is kept");
        // damaged, and the change itself changes nothing: still written back with its ids
        std::fs::write(&path, format!("[\"{a}\"")).unwrap();
        change_left(&path, |l| l.retain(|x| x != "nothing")).unwrap();
        assert_eq!(read_left(&path).unwrap(), (vec![a.to_string()], false));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A conditional change only happens while the vault holds what the caller expects, so an
    /// undo never rewinds a newer secret (S3-4) and a renewed sign-in never comes back after a
    /// deletion or over a newer sign-in (S3-2).
    #[test]
    fn conditional_secret_changes_leave_newer_values_alone() {
        let mut m = HashMap::new();
        fn is(v: Option<&'static str>) -> impl FnOnce(Option<&String>) -> bool {
            move |now| now.map(String::as_str) == v
        }
        // save A wrote s1, save B then s2: A's undo (back to s0) leaves s2 alone
        m.insert("k".to_string(), "s2".to_string());
        assert_eq!(swap_if(&mut m, "k", is(Some("s1")), Some("s0".into())), (false, false));
        assert_eq!(m["k"], "s2");
        // nothing changed it meanwhile: s0 goes back
        assert_eq!(swap_if(&mut m, "k", is(Some("s2")), Some("s0".into())), (true, true));
        assert_eq!(m["k"], "s0");
        // "Remove saved password" undone only while there is still none
        m.remove("k");
        assert_eq!(swap_if(&mut m, "k", is(None), Some("old".into())), (true, true));
        assert_eq!(m["k"], "old");
        // a renewed token after a deletion: nothing there, nothing written
        assert_eq!(swap_if(&mut m, "t", |now| now.is_some(), Some("rt".into())), (false, false));
        assert!(!m.contains_key("t"));
        assert!(!put_secret(&mut m, "k", Some("old".into())), "same value: nothing to write");
    }

    #[test]
    fn profiles_from_a_newer_kybl_survive_a_save() {
        let file = r#"[
            {"id":"a","name":"A","kind":"s3","provider":"aws","endpoint":"","region":"","accessKeyId":"K","pathStyle":false},
            {"id":"n","name":"New","kind":"quantum","quantum":{"qubits":3}},
            {"id":"t","name":"T","kind":"ftp","net":{"host":"h","tls":"quic"}}
        ]"#;
        let dir = std::env::temp_dir().join(format!("kybl-profiles-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("profiles.json");
        std::fs::write(&path, file).unwrap();
        // the list loads; the one it can't read at all is left out, not the whole list
        let mut list = load_profiles_from(&path).unwrap();
        assert_eq!(list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["a", "n"]);
        assert_eq!(list[1].kind, ConnKind::Unknown);
        list[1].group = Some("Later".into());
        list[0].name = "A2".into();
        let old: Vec<serde_json::Value> = serde_json::from_str(file).unwrap();
        let saved = profiles_to_save(Some(old), &list).unwrap();
        write_atomic(&path, serde_json::to_string(&saved).unwrap().as_bytes()).unwrap();
        let back: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(back[0]["name"], "A2");
        assert_eq!(back[1]["kind"], "quantum", "the newer kind stays");
        assert_eq!(back[1]["quantum"]["qubits"], 3, "and its settings");
        assert_eq!(back[1]["group"], "Later");
        assert_eq!(back[2]["net"]["tls"], "quic", "an unreadable one is kept as it was");
        // deleting a readable one really deletes it
        let saved = profiles_to_save(Some(back), &list[1..]).unwrap();
        assert_eq!(saved.iter().map(|v| v["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["n", "t"]);
        // nothing left next to it
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn profile_changes_wait_for_each_other() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let first = lock_profiles().await;
            let waited = tokio::time::timeout(std::time::Duration::from_millis(50), lock_profiles()).await;
            assert!(waited.is_err(), "a second change waits while the first holds the list");
            drop(first);
            let _second = tokio::time::timeout(std::time::Duration::from_secs(1), lock_profiles()).await.expect("and goes once it's done");
        });
    }

    #[test]
    fn group_paths_are_tidied() {
        assert_eq!(normalize_group(" Clients / Acme /").as_deref(), Some("Clients/Acme"));
        assert_eq!(normalize_group("//Work//").as_deref(), Some("Work"));
        assert_eq!(normalize_group("  / "), None);
        assert_eq!(normalize_group(""), None);
    }

    static LIMIT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(2);
    fn limit() -> usize {
        LIMIT.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[test]
    fn slots_follow_a_changing_limit_in_queue_order() {
        use std::sync::atomic::Ordering::Relaxed;
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let slots = Arc::new(Slots::new(limit));
            let a = slots.acquire().await;
            let b = slots.acquire().await;
            let started = Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
            let mut waiters = Vec::new();
            for i in 0..3u32 {
                let (s, st) = (slots.clone(), started.clone());
                waiters.push(tokio::spawn(async move {
                    let g = s.acquire().await;
                    st.lock().unwrap().push(i);
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    drop(g);
                }));
                // queue them in a known order
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            assert!(started.lock().unwrap().is_empty(), "two running, limit two");
            // a higher limit lets the first waiter in without anything finishing
            LIMIT.store(3, Relaxed);
            slots.notify.notify_waiters();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            assert_eq!(*started.lock().unwrap(), vec![0]);
            // a lower limit: finishing one running transfer doesn't start another yet (3 > 1)
            LIMIT.store(1, Relaxed);
            drop(a);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            assert_eq!(*started.lock().unwrap(), vec![0]);
            drop(b);
            for w in waiters {
                w.await.unwrap();
            }
            // everyone ran, one at a time, in the order they queued
            assert_eq!(*started.lock().unwrap(), vec![0, 1, 2]);
            assert_eq!(slots.st.lock().unwrap().running, 0);
            LIMIT.store(2, Relaxed);
        });
    }

    #[test]
    fn a_waiting_transfer_can_move_to_the_front() {
        fn one() -> usize {
            1
        }
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let slots = Arc::new(Slots::new(one));
            let running = slots.acquire_as("r").await;
            let started = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let mut waiters = Vec::new();
            for id in ["a", "b", "c"] {
                let (s, st) = (slots.clone(), started.clone());
                waiters.push(tokio::spawn(async move {
                    let g = s.acquire_as(id).await;
                    st.lock().unwrap().push(id.to_string());
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    drop(g);
                }));
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            assert!(slots.to_front("c"));
            assert!(!slots.to_front("r"), "running, not waiting");
            assert!(!slots.to_front("nope"));
            drop(running);
            for w in waiters {
                w.await.unwrap();
            }
            assert_eq!(*started.lock().unwrap(), ["c", "a", "b"]);
            let st = slots.st.lock().unwrap();
            assert!(st.waiting.is_empty() && st.place.is_empty() && st.named.is_empty(), "nothing left in line");
        });
    }

    #[test]
    fn unreachable_server_reads_plainly_and_keeps_the_details() {
        // nothing listens on port 1
        let p = Profile {
            id: "t".into(),
            name: "t".into(),
            provider: "custom".into(),
            endpoint: "http://127.0.0.1:1".into(),
            region: "us-east-1".into(),
            access_key_id: "k".into(),
            bucket: None,
            path_style: true,
            ..Default::default()
        };
        let client = build_client(&p, "s");
        let e = tauri::async_runtime::block_on(client.list_buckets().send()).unwrap_err();
        let msg = sdk_err(e);
        let (say, details) = msg.split_once("\n\n").expect("a plain sentence, then the details");
        assert_eq!(say, REFUSED);
        assert!(details.contains("Connection refused"), "{details}");
    }

    #[test]
    fn s3_codes_read_plainly() {
        let e = std::io::Error::other("x");
        assert_eq!(friendly(&e, "ServiceError { code: Some(\"AccessDenied\") }"), Some("Access denied. This key isn't allowed to do that. If the key is brand new, give it a few minutes: some providers take a while to activate new keys."));
        assert!(friendly(&e, "NoSuchBucket: gone").unwrap().contains("doesn't exist"));
        assert_eq!(friendly(&e, "something nobody has seen"), None);
    }

    #[test]
    fn trusted_certificates_save_and_old_connections_load() {
        // saved before certificates could be trusted
        let old: NetConfig = serde_json::from_str(r#"{"host":"ftp.example.test","port":0,"user":"me","basePath":"","tls":"explicit","auth":"password","hostKey":null,"url":null}"#).unwrap();
        assert_eq!(old.cert_fingerprint, None);
        assert_eq!(old.tls, TlsMode::Explicit);
        let n = NetConfig { host: "ftp.example.test".into(), cert_fingerprint: Some("AB:CD".into()), ..Default::default() };
        let json = serde_json::to_value(&n).unwrap();
        assert_eq!(json["certFingerprint"], "AB:CD");
        assert_eq!(serde_json::from_value::<NetConfig>(json).unwrap(), n);
    }
}
