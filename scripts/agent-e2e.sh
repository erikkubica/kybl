#!/usr/bin/env bash
# End-to-end test of the AI agent control socket and the `kybl` command, against the real (debug)
# app and a throwaway S3 server. Everything runs under a temporary HOME, so the real app, its
# connections and the keychain are never touched (debug builds read KYBL_E2E_S3, see agent/mod.rs).
#
#   docker run -d --name kybl-agent-s3 -p 127.0.0.1:9135:9090 -e initialBuckets=testbucket,otherbucket adobe/s3mock:3.12.0
#   (cd src-tauri && cargo build) && scripts/agent-e2e.sh
#
# KYBL_E2E_ENDPOINT changes the S3 server (default http://127.0.0.1:9135). With rclone installed,
# a WebDAV server (one root, no root names) is tested too.
set -uo pipefail
cd "$(dirname "$0")/.."

BIN="$PWD/src-tauri/target/debug/kybl"
ENDPOINT="${KYBL_E2E_ENDPOINT:-http://127.0.0.1:9135}"
[ -x "$BIN" ] || { echo "Build first: (cd src-tauri && cargo build)"; exit 1; }
curl -sf "$ENDPOINT/" >/dev/null || { echo "No S3 server at $ENDPOINT (see the top of this script)"; exit 1; }

T="$(mktemp -d /tmp/kybl-e2e.XXXXXX)"
export HOME="$T/home"
CFG="$HOME/Library/Application Support/app.kybl.desktop"
[ "$(uname)" = Linux ] && CFG="$HOME/.config/app.kybl.desktop"
DATA="$CFG"
[ "$(uname)" = Linux ] && DATA="$HOME/.local/share/app.kybl.desktop"
mkdir -p "$CFG" "$DATA" "$T/work"
export KYBL_E2E_S3="e2e|testsecret"
export KYBL_E2E_SECRETS='{"dav":"davpw"}'
DAV_PORT=9137
export KYBL_CLIENT="e2e script"
C="Test S3"

cat >"$CFG/profiles.json" <<EOF
[
  {"id":"e2e","name":"$C","kind":"s3","provider":"custom","endpoint":"$ENDPOINT","region":"us-east-1","accessKeyId":"testkey","pathStyle":true},
  {"id":"hidden","name":"Hidden one","kind":"s3","provider":"custom","endpoint":"$ENDPOINT","region":"us-east-1","accessKeyId":"testkey","pathStyle":true},
  {"id":"dav","name":"Dav","kind":"webdav","net":{"host":"127.0.0.1","port":$DAV_PORT,"user":"davuser","tls":"none","auth":"password"}}
]
EOF

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  ok   $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL $1"; [ -n "${2:-}" ] && echo "$2" | sed 's/^/       /'; }

# expect <exit code> <description> <kybl args...>: runs, keeps stdout+stderr in $OUT
expect() {
  local want="$1" what="$2"
  shift 2
  OUT="$("$BIN" "$@" 2>&1)"
  local got=$?
  if [ "$got" = "$want" ]; then ok "$what"; else bad "$what (exit $got, wanted $want)" "$OUT"; fi
}
has() { if grep -qF -- "$2" <<<"$OUT"; then ok "$1"; else bad "$1 (no \"$2\")" "$OUT"; fi; }
hasnt() { if grep -qF -- "$2" <<<"$OUT"; then bad "$1 (has \"$2\")" "$OUT"; else ok "$1"; fi; }

APP_PID=""
start_app() {
  "$BIN" --hidden >"$T/app.log" 2>&1 &
  APP_PID=$!
  for _ in $(seq 1 80); do KYBL_NO_LAUNCH=1 "$BIN" status >/dev/null 2>&1 && return 0; sleep 0.25; done
  echo "the app didn't start"; cat "$T/app.log"; exit 1
}
ours() {
  for p in $(pgrep -f "^$BIN --hidden" || true); do
    ps eww -p "$p" 2>/dev/null | grep -qF "HOME=$HOME" && echo "$p"
  done
}
stop_app() {
  [ -n "$APP_PID" ] && kill "$APP_PID" 2>/dev/null && wait "$APP_PID" 2>/dev/null
  APP_PID=""
  for p in $(ours); do kill "$p" 2>/dev/null; done
  for _ in $(seq 1 40); do [ -z "$(ours)" ] && return 0; sleep 0.25; done
}
settings() { printf '%s' "$1" >"$CFG/agents.json"; }
DAV_PID=""
cleanup() {
  # also an app the command started itself (only ours: this binary under this HOME)
  stop_app
  [ -n "$DAV_PID" ] && kill "$DAV_PID" 2>/dev/null
  rm -rf "$T"
}
trap cleanup EXIT

# test data
mkdir -p "$T/work/site/css" "$T/work/dl"
echo "<h1>hello</h1>" >"$T/work/site/index.html"
echo "body{}" >"$T/work/site/css/app.css"
printf 'line one\nline two\n' >"$T/work/notes.txt"
head -c 200000 /dev/urandom >"$T/work/blob.bin"
RUN="run-$$"

echo "== turned off"
settings '{"enabled":false}'
start_app
expect 0 "status answers while off" status
has "status says off" "off"
expect 3 "requests are refused while off" ls "$C"
has "and say how to turn it on" "Settings → AI agents"
stop_app

echo "== full access"
settings '{"enabled":true,"defaultAccess":"full","connections":{"hidden":"off"}}'
start_app
expect 0 "connections" connections
has "lists the allowed one" "$C"
hasnt "never the one turned off" "Hidden one"
expect 1 "a connection turned off is not found" ls "Hidden one"
expect 0 "roots" ls "$C"
has "lists buckets" "testbucket/"
expect 0 "upload a folder" upload "$T/work/site" "$C:testbucket/$RUN/"
has "names each file" "$RUN/site/css/app.css"
expect 0 "upload a file under a new name" upload "$T/work/notes.txt" "$C:testbucket/$RUN/n.txt"
expect 0 "upload binary" upload "$T/work/blob.bin" "$C:testbucket/$RUN/"
expect 1 "uploading over a file is refused" upload "$T/work/notes.txt" "$C:testbucket/$RUN/n.txt"
has "and says so" "already there"
expect 0 "--overwrite replaces it" upload "$T/work/notes.txt" "$C:testbucket/$RUN/n.txt" --overwrite
expect 0 "ls folder" ls "$C:testbucket/$RUN/"
has "shows the folder" "site/"
has "shows the file" "n.txt"
expect 0 "ls --json" ls "$C:testbucket/$RUN/site/" --json
has "json has keys" "\"key\": \"$RUN/site/index.html\""
expect 0 "ls on a file shows the file" ls "$C:testbucket/$RUN/n.txt"
has "the file" "n.txt"
expect 0 "cat" cat "$C:testbucket/$RUN/n.txt"
[ "$OUT" = "$(cat "$T/work/notes.txt")" ] && ok "cat is exact" || bad "cat is exact" "$OUT"
expect 0 "stat" stat "$C:testbucket/$RUN/blob.bin"
has "stat size" "200000 bytes"
expect 0 "find" find "$C:testbucket/$RUN/" app.css
has "finds it" "$RUN/site/css/app.css"
expect 0 "du" du "$C:testbucket/$RUN/"
has "counts the files" "in 4 file(s)"
expect 0 "share" share "$C:testbucket/$RUN/n.txt" --expires 10m
has "a signed link" "X-Amz-Signature"
URL="$OUT"
[ "$(curl -sf "$URL")" = "$(cat "$T/work/notes.txt")" ] && ok "the link downloads the file" || bad "the link downloads the file" "$(curl -s "$URL" | head -c 300)"
expect 2 "share of a folder is wrong use" share "$C:testbucket/$RUN/"
expect 0 "mkdir" mkdir "$C:testbucket/$RUN/empty/"
expect 0 "cp" cp "$C:testbucket/$RUN/n.txt" "$C:testbucket/$RUN/copy/"
expect 1 "cp onto an existing file is refused" cp "$C:testbucket/$RUN/n.txt" "$C:testbucket/$RUN/copy/n.txt"
expect 0 "mv (rename)" mv "$C:testbucket/$RUN/copy/n.txt" "$C:testbucket/$RUN/copy/renamed.txt"
expect 0 "cp a folder to another bucket" cp "$C:testbucket/$RUN/site/" "$C:otherbucket/$RUN/"
expect 0 "it is there" ls "$C:otherbucket/$RUN/site/css/"
has "copied file" "app.css"
expect 0 "ls after" ls "$C:testbucket/$RUN/copy/"
has "renamed there" "renamed.txt"
hasnt "old name gone" "  n.txt"
expect 0 "download a folder" download "$C:testbucket/$RUN/site/" "$T/work/dl"
diff -r "$T/work/site" "$T/work/dl/site" >/dev/null && ok "download matches" || bad "download matches" "$(diff -r "$T/work/site" "$T/work/dl/site")"
expect 0 "download a file" download "$C:testbucket/$RUN/blob.bin" "$T/work/dl"
cmp -s "$T/work/blob.bin" "$T/work/dl/blob.bin" && ok "binary is exact" || bad "binary is exact"
expect 0 "download again" download "$C:testbucket/$RUN/blob.bin" "$T/work/dl"
[ -f "$T/work/dl/blob (1).bin" ] && ok "never replaces a local file" || bad "never replaces a local file" "$(ls "$T/work/dl")"
expect 0 "transfers" transfers
expect 2 "paths with .. are refused" ls "$C:testbucket/$RUN/../x"
expect 3 "a whole bucket can't be deleted" rm "$C:testbucket/"
expect 1 "deleting what isn't there" rm "$C:testbucket/$RUN/nope.txt"
expect 0 "rm a file and a folder" rm "$C:testbucket/$RUN/n.txt" "$C:testbucket/$RUN/site/"
expect 0 "ls after rm" ls "$C:testbucket/$RUN/"
hasnt "folder gone" "site/"
has "others stay" "blob.bin"
expect 1 "a folder written without its /" rm "$C:testbucket/$RUN/copy"
has "gets a hint" "end it with /"
expect 1 "cp of a missing file" cp "$C:testbucket/$RUN/nope.txt" "$C:testbucket/$RUN/x.txt"
has "says it isn't there" "isn't there"
expect 0 "upload several files at once" upload "$T/work/notes.txt" "$T/work/blob.bin" "$C:testbucket/$RUN/multi"
expect 0 "they go into a folder" ls "$C:testbucket/$RUN/multi/"
has "first" "notes.txt"
has "second" "blob.bin"
echo "x" >"$T/work/fresh.txt"
expect 1 "several, one already there" upload "$T/work/fresh.txt" "$T/work/notes.txt" "$C:testbucket/$RUN/multi/"
expect 0 "nothing of it was uploaded" ls "$C:testbucket/$RUN/multi/"
hasnt "the new one isn't there" "fresh.txt"
expect 2 "a file onto a folder's name" upload "$T/work/fresh.txt" "$C:testbucket/$RUN/multi"
has "says to add /" "add a / at the end"
# the local disk: home and temp only, minus the private parts
mkdir -p "$HOME/.ssh" "$HOME/Documents"
echo "secret" >"$HOME/.ssh/id_test"
expect 3 "uploading from ~/.ssh is refused" upload "$HOME/.ssh/id_test" "$C:testbucket/$RUN/"
has "and says where agents may go" "home folder"
expect 3 "downloading into a hidden home folder is refused" download "$C:testbucket/$RUN/blob.bin" "$HOME/.ssh/"
expect 3 "downloading over a dotfile is refused" download "$C:testbucket/$RUN/blob.bin" "$HOME/.zshrc"
expect 3 "downloading into Kybl's own folder is refused" download "$C:testbucket/$RUN/blob.bin" "$CFG/"
expect 3 "downloading outside home and temp is refused" download "$C:testbucket/$RUN/blob.bin" "/usr/local/blob.bin"
ln -s "$HOME/.ssh" "$HOME/Documents/keys"
expect 3 "a link leading out is refused" download "$C:testbucket/$RUN/blob.bin" "$HOME/Documents/keys/"
expect 0 "a normal home folder works" download "$C:testbucket/$RUN/blob.bin" "$HOME/Documents/"
expect 0 "--overwrite replaces a local file" download "$C:testbucket/$RUN/multi/notes.txt" "$HOME/Documents/blob.bin" --overwrite
cmp -s "$T/work/notes.txt" "$HOME/Documents/blob.bin" && ok "with the downloaded one" || bad "with the downloaded one" "$(ls -la "$HOME/Documents")"
expect 2 "unknown option" ls "$C" --frobnicate
expect 2 "missing arguments" upload onlyone

if command -v rclone >/dev/null; then
  echo "== WebDAV (one root)"
  mkdir -p "$T/dav/www"
  echo "dav file" >"$T/dav/www/a.txt"
  rclone serve webdav "$T/dav" --addr "127.0.0.1:$DAV_PORT" --user davuser --pass davpw >"$T/dav.log" 2>&1 &
  DAV_PID=$!
  for _ in $(seq 1 40); do curl -s -o /dev/null "http://127.0.0.1:$DAV_PORT/" && break; sleep 0.25; done
  expect 0 "ls the server" ls "Dav:"
  has "its top folder" "www/"
  expect 0 "ls just the name" ls "Dav"
  has "lists the folder too" "www/"
  expect 0 "ls a folder" ls "Dav:www/"
  has "the file" "a.txt"
  expect 0 "cat" cat "Dav:www/a.txt"
  has "its text" "dav file"
  expect 0 "ls on a file" ls "Dav:www/a.txt"
  has "the file itself" "a.txt"
  expect 0 "upload" upload "$T/work/notes.txt" "Dav:www/"
  [ -f "$T/dav/www/notes.txt" ] && ok "it lands on the server" || bad "it lands on the server" "$(ls -R "$T/dav")"
  expect 1 "upload again is refused" upload "$T/work/notes.txt" "Dav:www/"
  expect 0 "mkdir" mkdir "Dav:www/sub/"
  expect 0 "mv" mv "Dav:www/notes.txt" "Dav:www/sub/"
  [ -f "$T/dav/www/sub/notes.txt" ] && ok "moved on the server" || bad "moved on the server" "$(ls -R "$T/dav")"
  expect 0 "download" download "Dav:www/a.txt" "$T/work/dl/"
  cmp -s "$T/dav/www/a.txt" "$T/work/dl/a.txt" && ok "download is exact" || bad "download is exact"
  expect 3 "the server's top can't be deleted" rm "Dav:"
  expect 0 "rm" rm "Dav:www/sub/"
  [ ! -e "$T/dav/www/sub" ] && ok "gone from the server" || bad "gone from the server" "$(ls -R "$T/dav")"
  kill "$DAV_PID" 2>/dev/null
  DAV_PID=""
else
  echo "== WebDAV skipped (no rclone)"
fi

echo "== MCP"
OUT="$(printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"e2e-mcp"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"kybl_list\",\"arguments\":{\"location\":\"$C:testbucket/$RUN/\"}}}" \
  "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"kybl_delete\",\"arguments\":{\"locations\":[\"$C:testbucket/\"]}}}" |
  (cat; sleep 3) | "$BIN" mcp)"
has "initialize answers" '"protocolVersion":"2025-06-18"'
has "lists tools" '"name":"kybl_upload"'
has "a tool call lists the folder" "blob.bin"
has "refusals come back as errors" '"isError":true'
grep -q '"id":4' <<<"$OUT" && ok "every call is answered" || bad "every call is answered" "$OUT"

echo "== socket"
[ "$(stat -f %Lp "$HOME/.kybl" 2>/dev/null || stat -c %a "$HOME/.kybl")" = 700 ] && ok "folder is 0700" || bad "folder is 0700"
[ "$(stat -f %Lp "$HOME/.kybl/kybl.sock" 2>/dev/null || stat -c %a "$HOME/.kybl/kybl.sock")" = 600 ] && ok "socket is 0600" || bad "socket is 0600"
OUT="$(python3 -c '
import socket,os
s=socket.socket(socket.AF_UNIX); s.connect(os.path.expanduser("~/.kybl/kybl.sock"))
try:
    s.sendall(b"{\"id\":1,\"method\":\"ls\",\"params\":{\"location\":\"" + b"x"*2_000_000 + b"\"}}\n")
    print(s.recv(4096).decode() or "closed")
except OSError:
    print("closed")' 2>&1)"
grep -qE "too long|closed" <<<"$OUT" && ok "an oversized request ends the connection" || bad "an oversized request ends the connection" "$OUT"
expect 0 "and Kybl keeps answering" status
OUT="$(python3 -c '
import socket,os
s=socket.socket(socket.AF_UNIX); s.connect(os.path.expanduser("~/.kybl/kybl.sock"))
s.sendall(b"not json\n{\"id\":7,\"method\":\"status\"}\n"); import time; time.sleep(0.5)
print(s.recv(8192).decode())')"
has "garbage gets an error" "bad_request"
has "and the connection still works" '"id":7'
grep -q '"method":"upload"' "$DATA/agent-activity.jsonl" && ok "uploads are logged" || bad "uploads are logged"
grep -q '"outcome":"refused"' "$DATA/agent-other.jsonl" && ok "refusals are logged" || bad "refusals are logged"
grep -q '"client":"e2e script"' "$DATA/agent-activity.jsonl" && ok "the client is logged" || bad "the client is logged"
stop_app

echo "== read-only"
settings '{"enabled":true,"defaultAccess":"read"}'
start_app
expect 0 "reads work" ls "$C:testbucket/$RUN/"
expect 3 "uploads are refused" upload "$T/work/notes.txt" "$C:testbucket/$RUN/"
has "and say why" "read-only"
expect 3 "deletes are refused" rm "$C:testbucket/$RUN/blob.bin"
expect 3 "mkdir is refused" mkdir "$C:testbucket/$RUN/x/"
expect 0 "downloads work" download "$C:testbucket/$RUN/blob.bin" "$T/work/dl/ro.bin"
stop_app

echo "== write: deletes wait for the user"
settings '{"enabled":true,"defaultAccess":"write"}'
start_app
expect 0 "new uploads go straight through" upload "$T/work/notes.txt" "$C:testbucket/$RUN/w.txt"
"$BIN" rm "$C:testbucket/$RUN/w.txt" >"$T/rm.out" 2>&1 &
RM=$!
sleep 3
kill "$RM" 2>/dev/null
wait "$RM" 2>/dev/null
sleep 1
expect 0 "the file is still there after the agent gave up" stat "$C:testbucket/$RUN/w.txt"
grep '"method":"rm"' "$DATA/agent-other.jsonl" | tail -1 | grep -q '"outcome":"cancelled"' && ok "logged as cancelled" || bad "logged as cancelled" "$(tail -3 "$DATA/agent-other.jsonl")"
stop_app

echo "== starting the app"
settings '{"enabled":true,"defaultAccess":"full"}'
kill -9 $(ours) 2>/dev/null
APP_PID=""
sleep 0.5
[ -S "$HOME/.kybl/kybl.sock" ] && ok "a crash leaves the socket file" || ok "no socket file left"
expect 0 "the command starts Kybl when it isn't running" status
has "and it answers" "agent access on"
expect 0 "cleanup" rm "$C:testbucket/$RUN/"
expect 0 "cleanup" rm "$C:otherbucket/$RUN/"

echo
echo "$PASS passed, $FAIL failed"
[ "$FAIL" = 0 ]
