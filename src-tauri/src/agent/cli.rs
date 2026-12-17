//! The `kybl` command: this same binary run with a command word (`kybl ls ...`). It talks to the
//! running app over the control socket, starting the app in the menu bar when it isn't running,
//! so the keys stay in the app and the user's settings decide what is allowed.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::{json, Value};

use super::proto::{self, ErrorBody, Request, Response};

/// Prints to whoever reads the output, often `head`, which stops reading early. When the reader
/// has gone the command ends quietly, as other command-line tools do; the standard `print!`
/// panics there instead, and with `panic = "abort"` every `kybl cat … | head` left a crash report.
fn out(args: std::fmt::Arguments, newline: bool) {
    use std::io::Write;
    let mut o = std::io::stdout().lock();
    let written = o.write_fmt(args).and_then(|_| if newline { o.write_all(b"\n") } else { o.flush() });
    if let Err(e) = written {
        drop(o);
        std::process::exit(if e.kind() == std::io::ErrorKind::BrokenPipe { exit::OK } else { exit::FAILED });
    }
}

macro_rules! println {
    () => { out(format_args!(""), true) };
    ($($t:tt)*) => { out(format_args!($($t)*), true) };
}

macro_rules! print {
    ($($t:tt)*) => { out(format_args!($($t)*), false) };
}

/// The words that make this binary the command line instead of the app.
const WORDS: &[&str] = &[
    "help", "--help", "-h", "version", "--version", "status", "connections", "conns", "ls", "stat", "cat", "find", "du", "share", "mkdir", "upload", "put", "download", "get", "cp", "mv", "rm", "transfers", "mcp",
    "skill",
];

/// Runs the command line when the first argument is one of its words; `None` starts the app.
pub fn main_if_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first()?;
    if !WORDS.contains(&first.as_str()) {
        return None;
    }
    #[cfg(windows)]
    attach_console();
    Some(run(args))
}

/// A Windows app has no console of its own: the one it was started from prints its output.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

pub(super) mod exit {
    pub const OK: i32 = 0;
    pub const FAILED: i32 = 1;
    pub const USAGE: i32 = 2;
    pub const REFUSED: i32 = 3;
    pub const UNREACHABLE: i32 = 4;
}

const HELP: &str = "kybl: your Kybl connections from the command line (and for AI agents)

Places are connection:root/path (folders end with /), e.g. Production:photos/2024/

  kybl status                         Kybl's version and whether agents may connect
  kybl connections                    connections agents may use, with their access
  kybl ls <conn>[:<root>/<path>]      roots of a connection, or a folder
  kybl stat <place>                   a file's details
  kybl cat <place> [--max-bytes N]    a text file
  kybl find <place> <text> [--regex] [--case-sensitive]
  kybl du <place>                     a folder's size
  kybl share <place> [--expires 1h]   a link anyone can open (60s .. 7d)
  kybl mkdir <place>
  kybl upload <local>... <place> [--overwrite] [--no-wait]
  kybl download <place> <local> [--overwrite] [--no-wait]
  kybl cp <place> <place> [--overwrite]      (same connection)
  kybl mv <place> <place> [--overwrite]
  kybl rm <place>...
  kybl transfers                      uploads and downloads running now
  kybl mcp                            run as an MCP server (stdio)
  kybl skill                          print the agent skill

  --json   print the answer as JSON

What agents may do is set in Kybl → Settings → AI agents. Deletes and replacing files can wait
for the user to allow them in Kybl. Exit codes: 0 done, 1 failed, 2 wrong use, 3 refused,
declined or cancelled, 4 Kybl not reachable.";

// ------------------------------------------------------------------ talking to the app

trait Duplex: Read + Write + Send {}
impl<T: Read + Write + Send> Duplex for T {}

/// Ends a connection from another thread (an MCP request the client cancelled): Kybl sees the
/// agent hang up, and a question waiting for the user is withdrawn.
pub(super) type Closer = Arc<dyn Fn() + Send + Sync>;

pub(super) struct Link {
    rd: BufReader<Box<dyn Read + Send>>,
    wr: Box<dyn Duplex>,
    next: u64,
    client: String,
    close: Closer,
}

pub(super) enum CallError {
    /// Kybl answered no
    App(ErrorBody),
    /// Kybl couldn't be reached, or hung up
    Link(String),
}

impl CallError {
    pub(super) fn message(&self) -> String {
        match self {
            CallError::App(e) => e.message.clone(),
            CallError::Link(m) => m.clone(),
        }
    }
    pub(super) fn exit_code(&self) -> i32 {
        match self {
            CallError::App(e) => match e.code.as_str() {
                "refused" | "declined" | "disabled" | "cancelled" => exit::REFUSED,
                "bad_request" => exit::USAGE,
                _ => exit::FAILED,
            },
            CallError::Link(_) => exit::UNREACHABLE,
        }
    }
}

/// A connection's read half, write half and closer.
type Opened = (Box<dyn Read + Send>, Box<dyn Duplex>, Closer);

fn open_socket(path: &Path) -> std::io::Result<Opened> {
    #[cfg(unix)]
    {
        let s = std::os::unix::net::UnixStream::connect(path)?;
        let r = s.try_clone()?;
        let c = s.try_clone()?;
        Ok((Box::new(r), Box::new(s), Arc::new(move || {
            let _ = c.shutdown(std::net::Shutdown::Both);
        })))
    }
    // Windows: a blocking pipe read can't be interrupted from here; a cancelled request runs
    // to its end and its answer is dropped
    #[cfg(windows)]
    {
        let f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
        let r = f.try_clone()?;
        Ok((Box::new(r), Box::new(f), Arc::new(|| {})))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(std::io::Error::other("not available on this system"))
    }
}

/// Starts Kybl quietly in the menu bar (the window stays closed).
fn launch() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    if let Some(bundle) = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")) {
        std::process::Command::new("/usr/bin/open").arg("-g").arg("-a").arg(bundle).args(["--args", "--hidden"]).status()?;
        return Ok(());
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--hidden").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // its own session: the app outlives the shell (or agent) that ran this command
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x8;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map(|_| ())
}

pub(super) fn client_name() -> String {
    if let Ok(c) = std::env::var("KYBL_CLIENT")
        && !c.trim().is_empty()
    {
        return c;
    }
    let has = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if has("CLAUDECODE") {
        "Claude Code".into()
    } else if has("CODEX_SANDBOX") || has("CODEX_MANAGED_BY_NPM") || has("CODEX_THREAD_ID") {
        "Codex".into()
    } else if has("CURSOR_TRACE_ID") {
        "Cursor".into()
    } else if has("GEMINI_CLI") {
        "Gemini CLI".into()
    } else {
        "kybl command".into()
    }
}

impl Link {
    /// Connects to the running app, starting it (and waiting up to 30 s) when nothing answers.
    pub(super) fn open(client: String) -> Result<Link, CallError> {
        let path = proto::socket_path().ok_or_else(|| CallError::Link("No home folder to find Kybl in.".into()))?;
        let mut launched = false;
        let start = Instant::now();
        loop {
            match open_socket(&path) {
                Ok((rd, wr, close)) => return Ok(Link { rd: BufReader::new(rd), wr, next: 1, client, close }),
                Err(e) => {
                    // nothing listening: Kybl isn't running (a busy pipe or a full server is
                    // waited for instead, never answered with a second Kybl)
                    let absent = matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused);
                    // KYBL_NO_LAUNCH=1: report instead of starting Kybl
                    if absent && std::env::var_os("KYBL_NO_LAUNCH").is_some_and(|v| !v.is_empty() && v != "0") {
                        return Err(CallError::Link(format!("Kybl isn't running ({e}).")));
                    }
                    // a Kybl that is still starting (its process recorded, no socket yet) is
                    // waited for rather than joined by a second one
                    if absent && !launched && !proto::app_running() {
                        launched = true;
                        if let Err(le) = launch() {
                            return Err(CallError::Link(format!("Kybl isn't running and couldn't be started ({le}). Open Kybl, then try again.")));
                        }
                    }
                    if start.elapsed() > Duration::from_secs(30) {
                        return Err(CallError::Link(format!(
                            "Kybl didn't answer ({e}). Open Kybl and check it is up to date; if it is running, quit and reopen it."
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }

    pub(super) fn closer(&self) -> Closer {
        self.close.clone()
    }

    pub(super) fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        let id = self.next;
        self.next += 1;
        let req = Request { id: json!(id), method: method.into(), params, client: Some(self.client.clone()) };
        let mut line = serde_json::to_vec(&req).map_err(|e| CallError::Link(e.to_string()))?;
        line.push(b'\n');
        let gone = |e: std::io::Error| CallError::Link(format!("Lost the connection to Kybl ({e}). If it quit, what it was doing may have stopped; check Kybl."));
        self.wr.write_all(&line).map_err(gone)?;
        self.wr.flush().map_err(gone)?;
        let mut buf = String::new();
        let n = self.rd.read_line(&mut buf).map_err(gone)?;
        if n == 0 {
            return Err(CallError::Link("Kybl closed the connection. If it quit, what it was doing may have stopped; check Kybl.".into()));
        }
        let resp: Response = serde_json::from_str(&buf).map_err(|e| CallError::Link(format!("Kybl's answer couldn't be read: {e}")))?;
        if resp.ok {
            Ok(resp.result.unwrap_or(Value::Null))
        } else {
            Err(CallError::App(resp.error.unwrap_or(ErrorBody { code: "failed".into(), message: "Kybl said no, without a reason.".into() })))
        }
    }
}

// ------------------------------------------------------------------ arguments

struct Args {
    words: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

/// Flags that take a value.
const VALUED: &[&str] = &["--max-bytes", "--expires"];

fn parse(args: &[String]) -> Result<Args, String> {
    let mut words = Vec::new();
    let mut flags = Vec::new();
    let mut it = args.iter();
    let mut only_words = false;
    while let Some(a) = it.next() {
        if only_words || !a.starts_with("--") {
            words.push(a.clone());
        } else if a == "--" {
            only_words = true;
        } else if let Some((k, v)) = a.split_once('=') {
            flags.push((k.to_string(), Some(v.to_string())));
        } else if VALUED.contains(&a.as_str()) {
            let v = it.next().ok_or_else(|| format!("{a} needs a value"))?;
            flags.push((a.clone(), Some(v.clone())));
        } else {
            flags.push((a.clone(), None));
        }
    }
    Ok(Args { words, flags })
}

impl Args {
    fn has(&self, f: &str) -> bool {
        self.flags.iter().any(|(k, _)| k == f)
    }
    fn value(&self, f: &str) -> Option<&str> {
        self.flags.iter().find(|(k, _)| k == f).and_then(|(_, v)| v.as_deref())
    }
    fn check(&self, known: &[&str]) -> Result<(), String> {
        for (k, _) in &self.flags {
            if k != "--json" && !known.contains(&k.as_str()) {
                return Err(format!("Unknown option {k}"));
            }
        }
        Ok(())
    }
}

/// "90", "90s", "30m", "12h", "7d" in seconds.
fn duration_secs(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (n, mul) = match s.chars().last() {
        Some('s') => (&s[..s.len() - 1], 1),
        Some('m') => (&s[..s.len() - 1], 60),
        Some('h') => (&s[..s.len() - 1], 3600),
        Some('d') => (&s[..s.len() - 1], 86400),
        _ => (s, 1),
    };
    n.parse::<u64>().map(|n| n * mul).map_err(|_| format!("\"{s}\" isn't a duration (like 90s, 30m, 12h or 7d)"))
}

fn absolute(p: &str) -> Result<String, String> {
    let path = PathBuf::from(p);
    let abs = if path.is_absolute() { path } else { std::env::current_dir().map_err(|e| e.to_string())?.join(path) };
    // "./x" and "dir/." read the way people mean them; ".." parts are left for the app to refuse
    let mut clean = PathBuf::new();
    for c in abs.components() {
        if c != std::path::Component::CurDir {
            clean.push(c);
        }
    }
    Ok(clean.to_string_lossy().into_owned())
}

// ------------------------------------------------------------------ the commands

fn run(args: Vec<String>) -> i32 {
    let cmd = args[0].clone();
    let a = match parse(&args[1..]) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    match cmd.as_str() {
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            return exit::OK;
        }
        "version" | "--version" => {
            println!("kybl {}", env!("CARGO_PKG_VERSION"));
            return exit::OK;
        }
        "skill" => {
            print!("{}", super::integrate::SKILL);
            return exit::OK;
        }
        "mcp" => return super::mcp::serve(),
        _ => {}
    }
    let json_out = a.has("--json");
    let w = &a.words;
    let need = |n: usize, what: &str| -> Result<(), String> { if w.len() < n { Err(format!("Usage: kybl {cmd} {what}")) } else { Ok(()) } };
    // (method, params) for each request; most commands are one
    let plan: Result<Vec<(&str, Value)>, String> = (|| {
        Ok(match cmd.as_str() {
            "status" => vec![("status", json!({}))],
            "connections" | "conns" => vec![("connections", json!({}))],
            "ls" => {
                a.check(&[])?;
                need(1, "<connection>[:<root>/<path>]")?;
                vec![("ls", json!({ "location": w[0] }))]
            }
            "stat" => {
                need(1, "<place>")?;
                vec![("stat", json!({ "location": w[0] }))]
            }
            "cat" => {
                a.check(&["--max-bytes"])?;
                need(1, "<place> [--max-bytes N]")?;
                let max = a.value("--max-bytes").map(|v| v.parse::<u64>().map_err(|_| "--max-bytes takes a number".to_string())).transpose()?;
                vec![("cat", json!({ "location": w[0], "maxBytes": max }))]
            }
            "find" => {
                a.check(&["--regex", "--case-sensitive"])?;
                need(2, "<place> <text> [--regex] [--case-sensitive]")?;
                vec![("find", json!({ "location": w[0], "query": w[1..].join(" "), "regex": a.has("--regex"), "caseSensitive": a.has("--case-sensitive") }))]
            }
            "du" => {
                need(1, "<place>")?;
                vec![("du", json!({ "location": w[0] }))]
            }
            "share" => {
                a.check(&["--expires"])?;
                need(1, "<place> [--expires 1h]")?;
                let secs = a.value("--expires").map(duration_secs).transpose()?;
                vec![("share", json!({ "location": w[0], "expires": secs }))]
            }
            "mkdir" => {
                need(1, "<place>")?;
                vec![("mkdir", json!({ "location": w[0] }))]
            }
            "upload" | "put" => {
                a.check(&["--overwrite", "--no-wait"])?;
                need(2, "<local>... <place> [--overwrite] [--no-wait]")?;
                let dest = w.last().expect("two words at least");
                // one request: every name is checked before anything is sent
                let locals = w[..w.len() - 1].iter().map(|l| absolute(l)).collect::<Result<Vec<_>, _>>()?;
                vec![("upload", json!({ "location": dest, "locals": locals, "overwrite": a.has("--overwrite"), "wait": !a.has("--no-wait") }))]
            }
            "download" | "get" => {
                a.check(&["--overwrite", "--no-wait"])?;
                need(2, "<place> <local> [--overwrite] [--no-wait]")?;
                vec![("download", json!({ "location": w[0], "local": absolute(&w[1])?, "overwrite": a.has("--overwrite"), "wait": !a.has("--no-wait") }))]
            }
            "cp" | "mv" => {
                a.check(&["--overwrite"])?;
                need(2, "<place> <place> [--overwrite]")?;
                vec![(if cmd == "cp" { "cp" } else { "mv" }, json!({ "from": w[0], "to": w[1], "overwrite": a.has("--overwrite") }))]
            }
            "rm" => {
                a.check(&[])?;
                need(1, "<place>...")?;
                vec![("rm", json!({ "locations": w }))]
            }
            "transfers" => vec![("transfers", json!({}))],
            _ => return Err(format!("Unknown command {cmd}")),
        })
    })();
    let plan = match plan {
        Ok(p) => p,
        Err(e) => return usage(&e),
    };
    let mut link = match Link::open(client_name()) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    let mut code = exit::OK;
    for (method, params) in plan {
        if matches!(method, "rm" | "mv") || (method == "upload" && params["overwrite"] == json!(true)) || (method == "cp" && params["overwrite"] == json!(true)) {
            eprintln!("kybl: this may need the user's OK in Kybl…");
        }
        let r = if method == "ls" { ls_all(&mut link, params) } else { link.call(method, params) };
        match r {
            Ok(v) => {
                if json_out {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                } else {
                    code = code.max(print_human(method, &v));
                }
                if code == exit::OK && method_failed_some(&v) {
                    code = exit::FAILED;
                }
            }
            Err(e) => return fail(&e),
        }
    }
    code
}

/// A listing with every page (up to 50,000 entries).
fn ls_all(link: &mut Link, params: Value) -> Result<Value, CallError> {
    let mut v = link.call("ls", params.clone())?;
    let mut pages = 1;
    while let Some(tok) = v["nextToken"].as_str().map(str::to_string) {
        if pages >= 50 {
            v["truncated"] = json!(true);
            break;
        }
        let mut p = params.clone();
        p["cursor"] = json!(tok);
        let more = link.call("ls", p)?;
        for k in ["folders", "objects"] {
            if let (Some(a), Some(b)) = (v[k].as_array_mut(), more[k].as_array()) {
                a.extend(b.iter().cloned());
            }
        }
        v["nextToken"] = more["nextToken"].clone();
        pages += 1;
    }
    Ok(v)
}

fn method_failed_some(v: &Value) -> bool {
    v["failed"].as_array().is_some_and(|a| !a.is_empty())
}

fn usage(e: &str) -> i32 {
    eprintln!("kybl: {e}\nRun `kybl help` for the commands.");
    exit::USAGE
}

fn fail(e: &CallError) -> i32 {
    eprintln!("kybl: {}", e.message());
    e.exit_code()
}

fn size(n: f64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut n = n;
    let mut i = 0;
    while n >= 1000.0 && i < U.len() - 1 {
        n /= 1000.0;
        i += 1;
    }
    if i == 0 { format!("{n:.0} {}", U[i]) } else { format!("{n:.1} {}", U[i]) }
}

fn date(ms: &Value) -> String {
    let Some(ms) = ms.as_i64() else { return "-".into() };
    // UTC, without a date library: days since the epoch to a civil date
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

fn print_human(method: &str, v: &Value) -> i32 {
    let s = |x: &Value| x.as_str().unwrap_or("").to_string();
    match method {
        "status" => {
            println!("Kybl {} · agent access {}", s(&v["version"]), if v["enabled"] == json!(true) { format!("on · {} connection(s) available", v["connections"]) } else { "off (turn it on in Kybl → Settings → AI agents)".into() });
        }
        "connections" => {
            let list = v.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("No connections are open to agents. The user can allow some in Kybl → Settings → AI agents.");
            }
            for c in list {
                println!("{}\t{}\t{}\t(id {})", s(&c["name"]), s(&c["kind"]), s(&c["access"]), s(&c["id"]));
            }
        }
        "ls" => {
            if let Some(roots) = v["roots"].as_array() {
                for r in roots {
                    let ro = if r["readOnly"] == json!(true) { "  (read-only)" } else { "" };
                    if r["id"] == r["name"] { println!("{}/{ro}", s(&r["name"])) } else { println!("{}/  (id {}){ro}", s(&r["name"]), s(&r["id"])) }
                }
                return exit::OK;
            }
            let prefix = s(&v["prefix"]);
            let rel = |k: &str| k.strip_prefix(prefix.as_str()).unwrap_or(k).to_string();
            for f in v["folders"].as_array().into_iter().flatten() {
                println!("{:>10}  {:16}  {}", "-", "", rel(&s(f)));
            }
            for o in v["objects"].as_array().into_iter().flatten() {
                println!("{:>10}  {:16}  {}", size(o["size"].as_f64().unwrap_or(0.0)), date(&o["modified"]), rel(&s(&o["key"])));
            }
            if v["truncated"] == json!(true) {
                eprintln!("kybl: only the first 50,000 entries are shown");
            }
        }
        "stat" => {
            for (k, val) in v.as_object().into_iter().flatten() {
                if val.is_null() || val.as_object().is_some_and(|o| o.is_empty()) {
                    continue;
                }
                let shown = match k.as_str() {
                    "modified" => date(val),
                    "size" => format!("{} ({} bytes)", size(val.as_f64().unwrap_or(0.0)), val),
                    _ => val.as_str().map(str::to_string).unwrap_or_else(|| val.to_string()),
                };
                println!("{k}: {shown}");
            }
        }
        "cat" => {
            print!("{}", s(&v["text"]));
            if v["truncated"] == json!(true) {
                eprintln!("\nkybl: cut off (pass --max-bytes for more, up to 4 MB)");
            }
        }
        "find" => {
            for o in v["objects"].as_array().into_iter().flatten() {
                println!("{:>10}  {}", size(o["size"].as_f64().unwrap_or(0.0)), s(&o["key"]));
            }
            if v["truncated"] == json!(true) {
                eprintln!("kybl: the search stopped early; there may be more");
            }
        }
        "du" => {
            println!("{} in {} file(s)", size(v["bytes"].as_f64().unwrap_or(0.0)), v["objects"]);
            for c in v["children"].as_array().into_iter().flatten() {
                let name = c.get("name").or_else(|| c.get("prefix")).or_else(|| c.get("key")).map(s).unwrap_or_default();
                println!("{:>10}  {}", size(c["bytes"].as_f64().unwrap_or(0.0)), name);
            }
        }
        "share" => println!("{}", s(&v["url"])),
        "mkdir" => println!("Made {}", s(&v["created"])),
        "upload" | "download" => {
            let verb = if method == "upload" { "Uploaded" } else { "Downloaded" };
            if let Some(started) = v["started"].as_array() {
                println!("Started {} transfer(s); they carry on in Kybl (`kybl transfers`).", started.len());
            }
            if let Some(done) = v["done"].as_array() {
                for d in done {
                    if method == "download" { println!("{verb} {} → {}", s(&d["path"]), s(&d["local"])) } else { println!("{verb} {}", s(&d["path"])) }
                }
            }
            for f in v["failed"].as_array().into_iter().flatten() {
                let why = f["error"].as_str().map(|e| e.split("\n\n").next().unwrap_or(e).to_string()).unwrap_or_else(|| s(&f["state"]));
                eprintln!("kybl: {} failed: {why}", s(&f["path"]));
            }
            if let Some(n) = v["skippedLinks"].as_u64() {
                eprintln!("kybl: skipped {n} link(s): links in folders are never uploaded");
            }
        }
        "cp" | "mv" => println!("{} {} object(s) to {}", if method == "cp" { "Copied" } else { "Moved" }, v["objects"], s(&v["to"])),
        "rm" => println!("Deleted {} object(s)", v["deleted"]),
        "transfers" => {
            let list = v.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("Nothing is uploading or downloading.");
            }
            for t in list {
                let pct = match (t["bytes"].as_f64(), t["total"].as_f64()) {
                    (Some(b), Some(n)) if n > 0.0 => format!("{:.0}%", b / n * 100.0),
                    _ => "-".into(),
                };
                println!("{}\t{}\t{}\t{}", s(&t["kind"]), s(&t["state"]), pct, s(&t["name"]));
            }
        }
        _ => println!("{}", serde_json::to_string_pretty(v).unwrap_or_default()),
    }
    exit::OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration_secs("90").unwrap(), 90);
        assert_eq!(duration_secs("30m").unwrap(), 1800);
        assert_eq!(duration_secs("7d").unwrap(), 604_800);
        assert!(duration_secs("soon").is_err());
    }

    #[test]
    fn flags_and_words() {
        let a = parse(&["a".into(), "--expires".into(), "1h".into(), "--json".into(), "--".into(), "--odd-name".into()]).unwrap();
        assert_eq!(a.words, vec!["a", "--odd-name"]);
        assert_eq!(a.value("--expires"), Some("1h"));
        assert!(a.has("--json"));
        assert!(a.check(&["--expires"]).is_ok());
        assert!(a.check(&[]).is_err());
    }

    #[test]
    fn dates_read_in_utc() {
        assert_eq!(date(&json!(0)), "1970-01-01 00:00");
        assert_eq!(date(&json!(1_764_331_200_000i64)), "2025-11-28 12:00");
    }

    #[test]
    fn local_paths_become_absolute() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(PathBuf::from(absolute("./x/y").unwrap()), here.join("x").join("y"));
        assert_eq!(absolute("/tmp/a").unwrap(), "/tmp/a");
    }

    #[test]
    fn only_command_words_start_the_command_line() {
        for w in ["--hidden", "kybl://connect", "-psn_0_1234"] {
            assert!(!WORDS.contains(&w));
        }
    }
}
