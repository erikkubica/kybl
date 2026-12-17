//! `kybl mcp`: an MCP server on stdin/stdout (JSON-RPC 2.0, one message a line) for agent apps
//! that have no shell, such as Claude Desktop. Each tool is one control socket request, so it is
//! checked, asked about and logged by the app exactly like the `kybl` command.

use std::{
    collections::HashMap,
    io::{BufRead, Write},
    sync::{Arc, Mutex},
};

use serde_json::{json, Value};

use super::cli::{CallError, Link};

const PROTOCOL: &str = "2025-06-18";

const INSTRUCTIONS: &str = "Kybl is the user's file manager: these tools work with their S3 buckets, SFTP/FTP/WebDAV servers and cloud drives without their keys. Places are \"connection:root/path\" (folders end with /); kybl_connections lists the connections you may use. Existing files are never replaced unless overwrite is true; ask the user first. Deletes and replacing files may wait for the user to click Allow in Kybl (up to 5 minutes): tell them to look at Kybl. An answer that was refused or declined is final: don't retry, tell the user (access is set in Kybl → Settings → AI agents). Never ask for storage keys.";

fn place(desc: &str) -> Value {
    json!({ "type": "string", "description": desc })
}

fn tools() -> Value {
    let loc = || place("Place as connection:root/path, e.g. Production:photos/2024/ (folders end with /)");
    let tool = |name: &str, desc: &str, props: Value, required: &[&str], read_only: bool, destructive: bool| {
        json!({
            "name": name,
            "description": desc,
            "inputSchema": { "type": "object", "properties": props, "required": required },
            "annotations": { "readOnlyHint": read_only, "destructiveHint": destructive, "openWorldHint": true },
        })
    };
    json!([
        tool("kybl_connections", "The connections you may use, with your access level on each (read, write or full).", json!({}), &[], true, false),
        tool("kybl_list", "Lists a folder (or a connection's roots when given just the connection name). Pass the nextToken back as cursor for the next page.", json!({ "location": loc(), "cursor": { "type": "string" } }), &["location"], true, false),
        tool("kybl_stat", "A file's details: size, modified, type, metadata.", json!({ "location": loc() }), &["location"], true, false),
        tool("kybl_read_text", "Reads a text file (256 KB by default, up to 4 MB).", json!({ "location": loc(), "maxBytes": { "type": "integer" } }), &["location"], true, false),
        tool("kybl_find", "Finds files whose names contain the text, below a folder.", json!({ "location": loc(), "query": { "type": "string" }, "regex": { "type": "boolean" }, "caseSensitive": { "type": "boolean" } }), &["location", "query"], true, false),
        tool("kybl_folder_size", "A folder's total size and file count.", json!({ "location": loc() }), &["location"], true, false),
        tool("kybl_share_link", "A link anyone can open to download a file, for expires seconds (60 to 604800, default 3600). On cloud drives this makes a public link in the account and asks the user first.", json!({ "location": loc(), "expires": { "type": "integer" } }), &["location"], false, false),
        tool("kybl_mkdir", "Makes a folder.", json!({ "location": loc() }), &["location"], false, false),
        tool("kybl_upload", "Uploads local files or folders (absolute paths in the home or temporary folder). A place ending with / receives each under its own name. Fails, uploading nothing, if any file is already there unless overwrite (asks the user). Links inside folders are skipped.", json!({ "local": { "type": "string", "description": "absolute local path" }, "locals": { "type": "array", "items": { "type": "string" }, "description": "several absolute local paths (instead of local)" }, "location": loc(), "overwrite": { "type": "boolean" }, "wait": { "type": "boolean", "description": "wait for the upload to end (default true)" } }), &["location"], false, true),
        tool("kybl_download", "Downloads a file or folder (ending with /) to an absolute local path in the home or temporary folder; an existing file is kept and the new one gets a numbered name, unless overwrite (asks the user).", json!({ "location": loc(), "local": { "type": "string", "description": "absolute local path (a folder to download into, or the file to write)" }, "overwrite": { "type": "boolean" }, "wait": { "type": "boolean" } }), &["location", "local"], false, false),
        tool("kybl_copy", "Copies a file or folder within one connection.", json!({ "from": loc(), "to": loc(), "overwrite": { "type": "boolean" } }), &["from", "to"], false, true),
        tool("kybl_move", "Moves or renames a file or folder within one connection.", json!({ "from": loc(), "to": loc(), "overwrite": { "type": "boolean" } }), &["from", "to"], false, true),
        tool("kybl_delete", "Deletes files and folders (folders end with /). Usually asks the user in Kybl first.", json!({ "locations": { "type": "array", "items": { "type": "string" } } }), &["locations"], false, true),
        tool("kybl_transfers", "Uploads and downloads running in Kybl now.", json!({}), &[], true, false),
    ])
}

fn method_of(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "kybl_connections" => "connections",
        "kybl_list" => "ls",
        "kybl_stat" => "stat",
        "kybl_read_text" => "cat",
        "kybl_find" => "find",
        "kybl_folder_size" => "du",
        "kybl_share_link" => "share",
        "kybl_mkdir" => "mkdir",
        "kybl_upload" => "upload",
        "kybl_download" => "download",
        "kybl_copy" => "cp",
        "kybl_move" => "mv",
        "kybl_delete" => "rm",
        "kybl_transfers" => "transfers",
        _ => return None,
    })
}

fn reply(out: &Mutex<std::io::Stdout>, v: &Value) {
    let mut o = out.lock().unwrap();
    let _ = serde_json::to_writer(&mut *o, v);
    let _ = o.write_all(b"\n");
    let _ = o.flush();
}

/// Requests running now, by their JSON-RPC id, so a cancel can end them.
type Running = Arc<Mutex<HashMap<String, super::cli::Closer>>>;

fn call_tool(client: &str, params: &Value, id: &Value, running: &Running) -> Value {
    let name = params["name"].as_str().unwrap_or("");
    let Some(method) = method_of(name) else {
        return json!({ "content": [{ "type": "text", "text": format!("Unknown tool {name}") }], "isError": true });
    };
    let mut args = params.get("arguments").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
    if matches!(method, "upload" | "download") && args.get("wait").is_none() {
        args["wait"] = json!(true);
    }
    let key = id.to_string();
    let r = Link::open(client.to_string()).and_then(|mut l| {
        running.lock().unwrap().insert(key.clone(), l.closer());
        l.call(method, args)
    });
    running.lock().unwrap().remove(&key);
    match r {
        Ok(v) => json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }], "structuredContent": if v.is_object() { v.clone() } else { json!({ "items": v }) } }),
        Err(e) => {
            let code = match &e {
                CallError::App(b) => b.code.clone(),
                CallError::Link(_) => "unreachable".into(),
            };
            json!({ "content": [{ "type": "text", "text": format!("{code}: {}", e.message()) }], "isError": true })
        }
    }
}

pub fn serve() -> i32 {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let client = Arc::new(Mutex::new(super::cli::client_name()));
    let running: Running = Default::default();
    let cancelled: Arc<Mutex<std::collections::HashSet<String>>> = Default::default();
    let mut stdin = std::io::stdin().lock();
    let mut raw = Vec::new();
    loop {
        raw.clear();
        // bytes, not text: one line that isn't UTF-8 is answered as unreadable, not the end
        match stdin.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&raw) else {
            reply(&out, &json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } }));
            continue;
        };
        let id = msg.get("id").cloned();
        let Some(method) = msg["method"].as_str().map(str::to_string) else {
            // a response to something we never ask: ignored
            continue;
        };
        if method == "notifications/cancelled" {
            if let Some(rid) = msg.pointer("/params/requestId") {
                let key = rid.to_string();
                cancelled.lock().unwrap().insert(key.clone());
                if let Some(close) = running.lock().unwrap().get(&key) {
                    close();
                }
            }
            continue;
        }
        // notifications (no id) get no answer
        let Some(id) = id else { continue };
        match method.as_str() {
            "initialize" => {
                if let Some(n) = msg.pointer("/params/clientInfo/name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
                    *client.lock().unwrap() = n.chars().take(60).collect();
                }
                let asked = msg.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL);
                let version = if ["2024-11-05", "2025-03-26", "2025-06-18"].contains(&asked) { asked } else { PROTOCOL };
                reply(
                    &out,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": {
                        "protocolVersion": version,
                        "capabilities": { "tools": { "listChanged": false } },
                        "serverInfo": { "name": "kybl", "title": "Kybl", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": INSTRUCTIONS,
                    }}),
                );
            }
            "ping" => reply(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
            "tools/list" => reply(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools() } })),
            "tools/call" => {
                // its own thread and connection: a long upload doesn't hold up other calls
                let (out, client, running, cancelled) = (out.clone(), client.lock().unwrap().clone(), running.clone(), cancelled.clone());
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                std::thread::spawn(move || {
                    let result = call_tool(&client, &params, &id, &running);
                    // a cancelled request gets no answer (the client has moved on)
                    if !cancelled.lock().unwrap().remove(&id.to_string()) {
                        reply(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                    }
                });
            }
            "resources/list" => reply(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": { "resources": [] } })),
            "prompts/list" => reply(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": { "prompts": [] } })),
            _ => reply(&out, &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("Method not found: {method}") } })),
        }
    }
    super::cli::exit::OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_maps_to_a_request() {
        for t in tools().as_array().unwrap() {
            let name = t["name"].as_str().unwrap();
            assert!(method_of(name).is_some(), "{name}");
            assert_eq!(t["inputSchema"]["type"], "object");
        }
    }
}
