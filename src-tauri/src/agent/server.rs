//! The control socket the running app listens on (see `proto` for where and the format).
//!
//! Who may connect: on macOS and Linux the socket sits in `~/.kybl` (this account's only, 0700)
//! as a 0600 file, and every connection's peer is checked to be this same user. On Windows the
//! pipe has an owner-only DACL, refuses remote clients and has a random name.
//! What they may do: whatever Settings → AI agents allows, checked on every request (`ops`).

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use tauri::AppHandle;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{watch, Semaphore},
};

use super::{
    ops::{self, Ctx, OpError},
    policy,
    proto::{Request, Response, MAX_LINE},
};

/// Agents connected at once, at most.
const MAX_CONNECTIONS: usize = 16;
/// A connection that sends nothing for this long (between requests) is closed, so idle ones
/// can't hold every place.
const IDLE: std::time::Duration = std::time::Duration::from_secs(600);

/// Set while this run owns the socket file (and so removes it as it quits).
static OWNED: AtomicBool = AtomicBool::new(false);

pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if let Err(e) = listen(app).await {
            eprintln!("kybl: the agent control socket isn't available: {e}");
        }
    });
}

/// Removes the socket file as the app quits (only the run that made it does).
pub fn stop() {
    if !OWNED.swap(false, Ordering::SeqCst) {
        return;
    }
    #[cfg(unix)]
    if let Some(p) = super::proto::socket_path() {
        let _ = std::fs::remove_file(p);
    }
    #[cfg(windows)]
    if let Some(p) = super::proto::pipe_name_file() {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(unix)]
async fn listen(app: AppHandle) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let path = super::proto::socket_path().ok_or_else(|| std::io::Error::other("no home folder"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        let meta = std::fs::symlink_metadata(dir)?;
        // a folder someone else made (or a link to one) is not trusted with the socket
        if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
            return Err(std::io::Error::other(format!("{} isn't a folder of this account", dir.display())));
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if path.exists() {
        // another Kybl answering there keeps it; a file nobody answers on is left from a crash
        if tokio::net::UnixStream::connect(&path).await.is_ok() {
            return Err(std::io::Error::other("another Kybl is already listening"));
        }
        std::fs::remove_file(&path)?;
    }
    let listener = tokio::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    OWNED.store(true, Ordering::SeqCst);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let me = unsafe { libc::geteuid() };
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(s) => s,
            Err(_) => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        if stream.peer_cred().map(|c| c.uid()).ok() != Some(me) {
            continue;
        }
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            let mut s = stream;
            let _ = s.write_all(&busy_line()).await;
            continue;
        };
        let app = app.clone();
        tokio::spawn(async move {
            serve(app, stream).await;
            drop(permit);
        });
    }
}

/// Windows: a pipe only this account may open (an explicit owner-only DACL: the default one lets
/// everyone connect for reading), under a random name kept in `~/.kybl/pipe`.
#[cfg(windows)]
async fn listen(app: AppHandle) -> std::io::Result<()> {
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Security::{Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES};
    let file = super::proto::pipe_name_file().ok_or_else(|| std::io::Error::other("no home folder"))?;
    // another Kybl answering on the recorded name keeps it
    if let Some(old) = super::proto::socket_path()
        && std::fs::OpenOptions::new().read(true).write(true).open(&old).is_ok()
    {
        return Err(std::io::Error::other("another Kybl is already listening"));
    }
    let name = format!(r"\\.\pipe\kybl-agent-{}", uuid::Uuid::new_v4().simple());
    // owner (this account) and SYSTEM only; made once and kept for the life of the app
    let sddl: Vec<u16> = "D:P(A;;GA;;;OW)(A;;GA;;;SY)\0".encode_utf16().collect();
    // kept as an address: a raw pointer held across an await would make the task not Send
    let sd: usize = {
        let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, std::ptr::null_mut()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        sd as usize
    };
    let create = |first: bool| -> std::io::Result<NamedPipeServer> {
        let mut sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd as *mut core::ffi::c_void, bInheritHandle: 0 };
        let mut o = ServerOptions::new();
        o.first_pipe_instance(first).reject_remote_clients(true);
        unsafe { o.create_with_security_attributes_raw(&name, &mut sa as *mut SECURITY_ATTRIBUTES as *mut core::ffi::c_void) }
    };
    let mut server = create(true)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::state::write_atomic(&file, name.as_bytes())?;
    OWNED.store(true, Ordering::SeqCst);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        if server.connect().await.is_err() {
            // a client that went away mid-connect: a fresh instance, the listener stays up
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            server = match create(false) {
                Ok(s) => s,
                Err(_) => continue,
            };
            continue;
        }
        let stream = server;
        server = loop {
            match create(false) {
                Ok(s) => break s,
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(250)).await,
            }
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            let mut s = stream;
            let _ = s.write_all(&busy_line()).await;
            continue;
        };
        let app = app.clone();
        tokio::spawn(async move {
            serve(app, stream).await;
            drop(permit);
        });
    }
}

#[cfg(not(any(unix, windows)))]
async fn listen(_app: AppHandle) -> std::io::Result<()> {
    Err(std::io::Error::other("not available on this system"))
}

/// What the agent calls itself, as shown to people: short, one line, without characters that
/// reorder or hide text (it is the agent's own claim, never proof).
pub(super) fn client_label(raw: Option<&str>) -> String {
    let s: String = raw
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'))
        .take(40)
        .collect();
    let s = s.trim();
    if s.is_empty() { "An agent".into() } else { s.to_string() }
}

fn busy_line() -> Vec<u8> {
    line(&Response { id: serde_json::Value::Null, ok: false, result: None, error: Some(OpError::new("busy", "Too many agents are connected to Kybl right now. Try again in a moment.").body()) })
}

fn line(r: &Response) -> Vec<u8> {
    let mut v = serde_json::to_vec(r).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    v.push(b'\n');
    v
}

/// One connection: requests are read on their own task, so the agent hanging up is noticed
/// while a request still runs (a question in Kybl is then taken down).
async fn serve<S: AsyncRead + AsyncWrite + Send + 'static>(app: AppHandle, stream: S) {
    let (rd, mut wr) = tokio::io::split(stream);
    let (closed_tx, closed) = watch::channel(false);
    let (req_tx, mut req_rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, &'static str>>(4);
    let reader = tokio::spawn(async move {
        let mut rd = BufReader::new(rd);
        loop {
            let mut buf = Vec::new();
            let n = match (&mut rd).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut buf).await {
                Ok(n) => n,
                Err(_) => break,
            };
            if n == 0 {
                break;
            }
            if buf.last() != Some(&b'\n') {
                // over the limit, or cut off: the connection ends
                let _ = req_tx.send(Err(if buf.len() > MAX_LINE { "That request is too long." } else { "The request was cut off." })).await;
                break;
            }
            if req_tx.send(Ok(buf)).await.is_err() {
                break;
            }
        }
        let _ = closed_tx.send(true);
    });
    loop {
        let next = match tokio::time::timeout(IDLE, req_rx.recv()).await {
            Ok(Some(n)) => n,
            Ok(None) | Err(_) => break,
        };
        let raw = match next {
            Ok(raw) => raw,
            Err(msg) => {
                let _ = wr.write_all(&line(&Response { id: serde_json::Value::Null, ok: false, result: None, error: Some(OpError::new("bad_request", msg).body()) })).await;
                break;
            }
        };
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let resp = match serde_json::from_slice::<Request>(&raw) {
            Err(e) => Response { id: serde_json::Value::Null, ok: false, result: None, error: Some(OpError::new("bad_request", format!("Not a request Kybl can read: {e}")).body()) },
            Ok(req) => handle(&app, req, closed.clone()).await,
        };
        if wr.write_all(&line(&resp)).await.is_err() {
            break;
        }
    }
    reader.abort();
}

async fn handle(app: &AppHandle, req: Request, closed: watch::Receiver<bool>) -> Response {
    let client = client_label(req.client.as_deref());
    // `status` answers when turned off too, so the agent can tell the user what to do
    if !policy::current().enabled && req.method != "status" {
        let e = OpError::new("disabled", "AI agent access is turned off in Kybl. The user can turn it on in Kybl → Settings → AI agents.");
        ops::log(&client, &req.method, "", &Err(OpError::new(e.code, e.message.clone())));
        return Response { id: req.id, ok: false, result: None, error: Some(e.body()) };
    }
    let ctx = Ctx { app: app.clone(), client: client.clone(), closed };
    let (r, target) = ops::run(&ctx, &req.method, &req.params).await;
    ops::log(&client, &req.method, &target, &r);
    if r.is_ok() && !matches!(req.method.as_str(), "status" | "connections" | "ls" | "stat" | "transfers" | "cat" | "find" | "du") {
        use tauri::Emitter;
        let _ = app.emit("agent-activity", serde_json::json!({ "client": client, "method": req.method, "target": target.chars().take(300).collect::<String>() }));
    }
    match r {
        Ok(v) => Response { id: req.id, ok: true, result: Some(v), error: None },
        Err(e) => Response { id: req.id, ok: false, result: None, error: Some(e.body()) },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn client_names_are_short_and_plain() {
        assert_eq!(super::client_label(None), "An agent");
        assert_eq!(super::client_label(Some("  ")), "An agent");
        assert_eq!(super::client_label(Some("Claude\u{202E}edoC\n")), "ClaudeedoC");
        assert_eq!(super::client_label(Some(&"x".repeat(500))).len(), 40);
    }
}
