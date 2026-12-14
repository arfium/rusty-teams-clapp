#!/usr/bin/env sh
# `npm run build` — the teams binary, a release build in the one target. It links rusty-teams'
# crates from rusty-teams/ (core, graph, chatsvc, session, store, browser), never its window
# crates. Prints the binary's path.
set -eu
. "$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/lib.sh"

step "build — $(manifest connector.cli) $(manifest version)"
( cd "$ROOT" && CARGO_TARGET_DIR="$TARGET" cargo build --release --locked ) >&2 || fail "cargo build failed"
ok
printf '%s\n' "$TARGET/release/$(manifest connector.cli)$(exe_suffix)"
