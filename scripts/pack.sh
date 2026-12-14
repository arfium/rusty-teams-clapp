#!/usr/bin/env sh
# `npm run pack` — assemble the depot, validate it, then build the host-platform
# `.clapp` from it: <id>-<os>-<arch>.clapp, the single file `clatch install` takes and
# clappfather publishes, with its .sha256 beside it (a stale one from an older pack would
# vouch for the wrong bytes). Always repackages first, for the same reason validate does.
set -eu
. "$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/lib.sh"

DIST="$("$ROOT/scripts/package.sh")"
CLATCH="$(find_clatch)" || fail "the clatch CLI was not found. Put it on PATH, set
      CLATCH_BIN=/path/to/clatch, or build it: cargo build --release in ../../clatch"

step "clatch validate"
"$CLATCH" validate "$DIST" || fail "clatch validate rejected the depot"
ok

step "clatch pack"
out="$(cd "$ROOT" && "$CLATCH" pack "$DIST")" || fail "clatch pack failed"
printf '%s\n' "$out"
ok

# The name comes from clatch pack itself, not the newest file: an older or downloaded
# .clapp beside it must not be the one that gets the digest.
clapp="$(printf '%s\n' "$out" | sed -n 's#^packed \(\./\)\{0,1\}##p' | tail -n 1)"
[ -n "$clapp" ] && [ -f "$ROOT/$clapp" ] || fail "clatch pack did not say which file it wrote"
( cd "$ROOT" && { command -v sha256sum >/dev/null && sha256sum "$clapp" || shasum -a 256 "$clapp"; } > "$clapp.sha256" )
printf '%s\n' "$(cat "$ROOT/$clapp.sha256")"
