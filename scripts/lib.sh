#!/usr/bin/env sh
# Shared helpers for this clapp:cli's scripts. SOURCED, never executed:
#
#   . "$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/lib.sh"
#
# NOT the template's lib.sh. That one builds a window (Tauri, the .app bundle, the launch
# key); a clapp:cli has none of it, so this is the short subset Teams needs, the way
# sculta-clapp and gws-clapp keep their own. Identity is read from clatch.json, never written into a script.

# The repo root. Computed from $0 — the script that sourced us, always scripts/*.sh.
ROOT="$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"
# The ONE Cargo target.
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"

# Everything here goes to STDERR. stdout is reserved: package.sh prints exactly one line
# there, the depot path, so `clatch validate "$(npm run -s package)"` is legal.
step() { printf '\n▸ %s\n' "$1" >&2; }
ok()   { printf '  ok%s\n' "${1:+ — $1}" >&2; }
note() { printf '  (%s)\n' "$1" >&2; }
fail() { printf '\n✗ FAIL — %s\n' "$1" >&2; exit 1; }

# One dotted path out of clatch.json (`manifest connector.cli`). The file goes in as an
# ARGUMENT: under Git Bash $ROOT is `/c/…`, which node.exe cannot open if interpolated.
manifest() {
  node -e '
    const [path, file] = process.argv.slice(1);
    let v = JSON.parse(require("fs").readFileSync(file, "utf8"));
    for (const k of path.split(".")) v = (v == null ? v : v[k]);
    if (v === undefined || v === null) process.exit(1);
    process.stdout.write(String(v));
  ' "$1" "$ROOT/clatch.json"
}

# Every picture the manifest declares, one per line, with a trailing newline (`while read`
# drops a last line that has none).
manifest_assets() {
  node -e '
    const m = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
    const out = [m.icon, m.banner, ...(Array.isArray(m.photos) ? m.photos : [])];
    for (const a of out.filter(Boolean)) process.stdout.write(a + "\n");
  ' "$ROOT/clatch.json"
}

host_os() {
  case "$(uname -s)" in
    Darwin)               printf 'macos' ;;
    Linux)                printf 'linux' ;;
    MINGW*|MSYS*|CYGWIN*) printf 'windows' ;;
    *)                    printf 'unknown' ;;
  esac
}
# Windows will not run an extensionless image.
exe_suffix() { if [ "$(host_os)" = windows ]; then printf '.exe'; fi; }

# $CLATCH_BIN wins, then PATH, then the sibling checkout (clapps/<app>-clapp/../../clatch).
# Prints the path; returns 1 when there is none.
find_clatch() {
  if [ -n "${CLATCH_BIN:-}" ] && [ -x "$CLATCH_BIN" ]; then printf '%s' "$CLATCH_BIN"; return 0; fi
  if command -v clatch >/dev/null 2>&1; then command -v clatch; return 0; fi
  for c in "$ROOT/../../clatch/target/release/clatch$(exe_suffix)"; do
    if [ -x "$c" ]; then (CDPATH= cd -- "$(dirname -- "$c")" && printf '%s/%s' "$(pwd)" "$(basename -- "$c")"); return 0; fi
  done
  return 1
}
