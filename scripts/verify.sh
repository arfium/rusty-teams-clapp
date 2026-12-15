#!/usr/bin/env sh
# Does this clapp work, as far as a machine with no Teams account can tell? build → package →
# every verb through the PACKAGED binary → an MCP session → `clatch validate`. One command,
# one PASS/FAIL. Run it before every commit.
#
# Nothing here signs in or reaches Teams: the binary runs with a HOME and a data folder of its
# own that hold no sign-in, so every network verb must stop at "not signed in" (exit 3)
# before any engine starts. What talks to Teams is upstream's code, unchanged; what is tested
# here is everything around it: the manual, the arguments, the exit codes, the cache, MCP,
# and the web engine the sign-in lives in, checked offline with nothing installed: the
# system's own engine on a page of its own (no Teams, no network, PATH without browsers),
# and the background helper that holds it, started detached and stopped again.
set -eu
. "$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/lib.sh"

CLI="$(manifest connector.cli)" || fail "clatch.json: connector.cli is missing"
DIST="$("$ROOT/scripts/package.sh")"
BIN="$DIST/bin/$CLI$(exe_suffix)"

W="$(mktemp -d "${TMPDIR:-/tmp}/teams-verify.XXXXXX")"
mkdir -p "$W/home" "$W/data"
f() { (cd "$W" && env HOME="$W/home" USERPROFILE="$W/home" TEAMS_CLAPP_HOME="$W/data" "$BIN" "$@"); }
expect() { # <exit-code> <what> <command…>: the verb must exit with exactly that code
  _want=$1; _what=$2; shift 2
  _got=0; f "$@" >"$W/out" 2>"$W/err" </dev/null || _got=$?
  [ "$_got" = "$_want" ] || fail "$_what: \`$CLI $*\` exited $_got, expected $_want:
$(sed 's/^/      /' "$W/out" "$W/err")"
}
verbs() { node -e 'for (const c of JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).connector.commands) console.log(c.name)' "$ROOT/clatch.json"; }

step "the manual"
expect 0 "help" help
for v in $(verbs); do
  grep -q "^  $CLI $v\b" "$W/out" || fail "\`$CLI help\` does not document $v"
done
for v in $(verbs); do
  expect 0 "$v --help" "$v" --help
done
expect 0 "version" --version
ok "every declared verb, in \`$CLI help\` and in its own --help"

step "the command line"
expect 2 "an unknown verb" no-such-verb
expect 2 "a missing argument" read messages
expect 2 "an unknown flag" chats list --no-such-flag
ok "usage errors exit 2"

step "signed out: nothing reaches Teams, no engine starts"
expect 3 "auth status" auth status
grep -q 'teams auth login' "$W/err" || fail "\`$CLI auth status\` does not say how to sign in"
for words in "chats list" "channels list" "read messages Ada" "read recent" "people search ada" \
             "send message Ada hello" "react add Ada 1 like" "status show" "calendar meetings" \
             "files recent" "mark read Ada" "manage leave Ada" "watch --seconds 1"; do
  # shellcheck disable=SC2086
  expect 3 "$words" $words
done
[ ! -e "$W/data/browser-profile" ] || fail "a signed-out verb created a browser profile"
[ ! -e "$W/data/engine.log" ] || fail "a signed-out verb started the engine helper"
ok "every network verb answers exit 3 and names \`$CLI auth login\`, no engine starts"

step "the system web engine, offline, nothing installed"
case "$(uname -s)" in
  Darwin) want=webkit ;;
  MINGW*|MSYS*|CYGWIN*) want=webview2 ;;
  *) want= ;;
esac
# WebKit keeps identified stores under the account's real home, whatever HOME says.
webkit_dir="$(node -e 'process.stdout.write(require("os").userInfo().homedir)')/Library/WebKit/$CLI"
webkit_before="$([ -e "$webkit_dir" ] && echo yes || true)"
if [ -n "$want" ]; then
  # No browser on PATH: the engine is the operating system's, never an installed program.
  (cd "$W" && env PATH="/usr/bin:/bin" HOME="$W/home" USERPROFILE="$W/home" TEAMS_CLAPP_HOME="$W/data" \
    "$BIN" __selftest >"$W/out" 2>"$W/err" </dev/null) || fail "the engine self test failed:
$(sed 's/^/      /' "$W/out" "$W/err")"
  node -e '
    const r = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
    if (r.engine !== process.argv[2]) { console.error(`engine ${r.engine}, expected ${process.argv[2]}`); process.exit(1); }
    if (process.argv[2] === "webkit")
      for (const k of ["evaluate","await","statements","exception","binding","script","cookies","popup","store_removed"])
        if (r[k] !== true) { console.error(`self test step ${k} did not pass`); process.exit(1); }
    if (process.argv[2] === "webkit" && !/^Mozilla\/5\.0 \(Macintosh; Intel Mac OS X 10_15_7\) AppleWebKit\/605\.1\.15 \(KHTML, like Gecko\) Version\/\d+(\.\d+)* Safari\/605\.1\.15$/.test(r.user_agent))
      { console.error(`not the Safari user agent: ${r.user_agent}`); process.exit(1); }
    if (process.argv[2] === "webkit" && !(r.remote?.evaluate && r.remote?.binding_event))
      { console.error("the remote tab (over the socket) did not pass"); process.exit(1); }
  ' "$W/out" "$want" || fail "engine self test report: $(cat "$W/out")"
  [ ! -e "$W/data/engine.token" ] || fail "the self test left the helper running"
  if [ "$want" = webkit ] && [ -z "$webkit_before" ] && [ -e "$webkit_dir" ]; then
    fail "the self test left $webkit_dir behind"
  fi
  ok "$want: evaluate, bindings, injected scripts, cookies, window.open popups, its data store, a tab over the helper's socket"
else
  note "no system web engine on $(uname -s) — skipped"
fi

step "the engine helper starts detached and stops"
# Through a pipe, as Clatch reads a command's output: a helper that kept the pipe would hold
# this pipeline open for its whole life.
( f __selftest helper </dev/null 2>"$W/err" | cat >"$W/out" ) &
pipeline=$!
waited=0
while kill -0 "$pipeline" 2>/dev/null; do
  [ "$waited" -lt 300 ] || { kill "$pipeline" 2>/dev/null || true; fail "the helper held the command's output open"; }
  sleep 0.1; waited=$((waited + 1))
done
wait "$pipeline" || fail "\`$CLI __selftest helper\` failed: $(cat "$W/out" "$W/err")"
pid="$(node -e 'process.stdout.write(String(JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).pid))' "$W/out")"
if [ "$(uname -s)" = Darwin ] || [ "$(uname -s)" = Linux ]; then
  kill -0 "$pid" 2>/dev/null || fail "the helper did not keep running after the command"
  [ "$(ps -o pgid= -p "$pid" | tr -d ' ')" = "$pid" ] || fail "the helper shares the command's process group"
fi
expect 0 "auth stop" auth stop
grep -q '"stopped": true' "$W/out" || fail "auth stop did not stop the helper: $(cat "$W/out")"
[ ! -e "$W/data/engine.token" ] || fail "the stopped helper left its token"
if [ "$(uname -s)" = Darwin ] || [ "$(uname -s)" = Linux ]; then
  ! kill -0 "$pid" 2>/dev/null || fail "the helper still runs after auth stop"
fi
# A system sign-in's logout: the helper erases the engine's store without loading Teams.
printf system >"$W/data/engine"
if [ "$(uname -s)" = Darwin ]; then printf '3F2A9C1E-1B2C-4D3E-A4F5-0123456789AB' >"$W/data/webkit-store"; fi
expect 0 "auth logout of a system sign-in" auth logout
grep -q '"engine_cleared": true' "$W/out" || fail "logout did not clear the engine: $(cat "$W/out")"
[ ! -e "$W/data/engine" ] && [ ! -e "$W/data/webkit-store" ] || fail "logout left the engine's files"
[ ! -e "$W/data/engine.token" ] || fail "logout left the helper running"
expect 0 "auth stop again" auth stop
grep -q '"stopped": false' "$W/out" || fail "a second auth stop found a helper: $(cat "$W/out")"
ok "its own process group, no inherited output, gone after \`$CLI auth stop\`; logout clears the engine"

step "the cache, offline"
expect 0 "chats list --cached" chats list --cached
expect 0 "channels list --cached" channels list --cached
expect 0 "read recent --cached" read recent --cached
expect 0 "search messages" search messages hello
grep -q '"hits"' "$W/out" || fail "search messages printed no hits list: $(cat "$W/out")"
expect 0 "search chats" search chats ada
[ -s "$W/data/cache.sqlite" ] || fail "the cache was not created in the data folder"
expect 0 "auth logout" auth logout
[ ! -e "$W/data/cache.sqlite" ] || fail "auth logout left the cache behind"
expect 0 "auth logout again" auth logout
ok "an empty cache answers; logout erases it and is idempotent"

step "a session: teams mcp"
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"verify","version":"0"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search_messages","arguments":{"query":"hello"}}}' \
  '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_chats","arguments":{}}}' \
  '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"teams","arguments":{"args":["search","chats","ada"]}}}' >"$W/mcp.in"
# The server ends when stdin does, after it has answered what it read.
(sleep 4; cat "$W/mcp.in"; sleep 4) | f mcp >"$W/mcp.out" 2>"$W/mcp.err" || true
node -e '
  const lines = require("fs").readFileSync(process.argv[1], "utf8").split("\n").filter((l) => l.startsWith("{"));
  const by = Object.fromEntries(lines.map((l) => JSON.parse(l)).map((m) => [m.id, m]));
  const fail = (m) => { console.error(m); process.exit(1); };
  const tools = (by[2]?.result?.tools ?? []).map((t) => t.name);
  for (const t of ["list_chats","list_channels","read_messages","recent_messages","search_messages","get_image","write_message","add_reaction","wait_for_event","list_meetings","find_availability","create_meeting","get_transcript","teams"])
    if (!tools.includes(t)) fail(`tools/list has no ${t}: ${tools}`);
  if (by[3]?.result?.isError !== false) fail(`search_messages failed: ${JSON.stringify(by[3])}`);
  if (!(by[4]?.result?.isError && /auth login/.test(JSON.stringify(by[4])))) fail(`list_chats signed out: ${JSON.stringify(by[4])}`);
  if (by[5]?.result?.isError !== false) fail(`the teams tool failed: ${JSON.stringify(by[5])}`);
' "$W/mcp.out" || fail "mcp:
$(sed 's/^/      /' "$W/mcp.out" "$W/mcp.err")"
ok "14 tools; a cached search answers, a network tool says to sign in, \`teams\` runs a verb"
rm -rf "$W"

step "clatch validate"
if CLATCH="$(find_clatch)"; then
  "$CLATCH" validate "$DIST" >&2 || fail "clatch validate rejected the depot"
  ok
else
  note "clatch not found — skipped. Put it on PATH or set CLATCH_BIN to run the oracle"
fi

printf '\n✓ PASS — %s builds, packages%s, and every verb answers.\n' \
  "$CLI" "$(find_clatch >/dev/null 2>&1 && printf ', validates' || printf ' (validate skipped)')" >&2
