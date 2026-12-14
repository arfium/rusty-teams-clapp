#!/usr/bin/env sh
# Assemble the Clatch DEPOT — the folder `clatch validate`, `clatch install` and
# `clatch pack` consume:
#
#   <depot>/clatch.json               the manifest (cliBin gains .exe on Windows)
#   <depot>/bin/teams[.exe]           the one binary
#   <depot>/assets/…                  the pictures clatch.json declares
#   <depot>/THIRD_PARTY_NOTICES.md    what is bundled
#   <depot>/LICENSE                   this package's license, then rusty-teams' own
#
# Prints exactly ONE line on stdout — the depot path — and every other word on stderr, so
#   clatch validate "$(npm run -s package)"
# is legal. Runs under macOS sh and Windows' Git Bash alike.
set -eu
. "$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/lib.sh"

EXE="$(exe_suffix)"
CLI="$(manifest connector.cli)" || fail "clatch.json: connector.cli is missing"
ID="$(manifest id)"             || fail "clatch.json: id is missing"
VERSION="$(manifest version)"   || fail "clatch.json: version is missing"
DIST="$ROOT/pkg"

step "build — $ID $VERSION ($(host_os)/$(uname -m))"
BIN="$("$ROOT/scripts/build.sh")" || fail "the build failed — run scripts/build.sh to see why"
[ -f "$BIN" ] || fail "the build produced no binary at $BIN"

step "assemble pkg/"
rm -rf "$DIST"
mkdir -p "$DIST/bin"
cp "$BIN" "$DIST/bin/$CLI$EXE"
[ -n "$EXE" ] || chmod +x "$DIST/bin/$CLI"

manifest_assets | while IFS= read -r asset; do
  [ -n "$asset" ] || continue
  [ -f "$ROOT/$asset" ] || fail "clatch.json declares $asset, which is not in this repo"
  mkdir -p "$DIST/$(dirname -- "$asset")"
  cp "$ROOT/$asset" "$DIST/$asset"
done
cp "$ROOT/THIRD_PARTY_NOTICES.md" "$DIST/THIRD_PARTY_NOTICES.md"
# MIT asks for the notice wherever the code goes: rusty-teams' own follows this package's.
{ cat "$ROOT/LICENSE"; printf '\n\n---- rusty-teams (rusty-teams/LICENSE) ----\n\n'; cat "$ROOT/rusty-teams/LICENSE"; } > "$DIST/LICENSE"

# connector.cliBin is one string with no per-OS form, and Windows will not run an
# extensionless image, so the DEPOT copy names the .exe. The repo copy stays POSIX.
node -e '
  const fs = require("fs");
  const [src, dst, bin] = process.argv.slice(1);
  const m = JSON.parse(fs.readFileSync(src, "utf8"));
  m.connector.cliBin = bin;
  fs.writeFileSync(dst, JSON.stringify(m, null, 2) + "\n");
' "$ROOT/clatch.json" "$DIST/clatch.json" "bin/$CLI$EXE"
ok "$(du -sh "$DIST" | awk '{print $1}')"

step "self-check"
[ -x "$DIST/bin/$CLI$EXE" ] || fail "pkg/bin/$CLI$EXE is missing or not executable"
"$DIST/bin/$CLI$EXE" --version >/dev/null 2>&1 || fail "the packaged binary does not run"
ok "the packaged binary runs"

printf '%s\n' "$DIST"
