# AGENTS.md — Teams as a clapp:cli

You are a coding agent in **rusty-teams-clapp**: [rusty-teams](https://github.com/danieldaeschle/rusty-teams)
(remote `upstream`, push disabled), a native Teams client in Rust, packaged for Clatch as a
**clapp:cli** — one binary, `teams`, built on upstream's engine crates, with no window. No
control pipe, no signals; the type forbids both. (`CLAUDE.md` points here.
`rusty-teams/AGENTS.md` is upstream's and is about its window; it is not about this repo.)

## Orient

```text
agent ─ teams <verb> … ─▶ src/ ─▶ rusty-teams/crates/{core,graph,chatsvc,session,store}
                           │
                           └─ socket ─▶ teams __engine (the helper, detached, one per data folder)
                                        └─ the Teams page: WKWebView (macOS) │ WebView2 (Windows,
                                           crates/webview) │ an installed browser (--browser)
agent ─ teams mcp ─▶ src/mcp.rs: upstream's tool names, each answered by the verb's own code
```

| path | what it is |
|---|---|
| `rusty-teams/` | upstream's tree, verbatim, at `package.json` `rusty-teams.commit`. Never edit it |
| `src/cli.rs` | every verb and flag, and `HELP` — the agent's manual |
| `src/connect.rs` | helper → session → `SyncEngine<Graph>`, as `app-state/src/backend.rs` builds them; the installed-browser setup (the launcher that adds Edge on Windows) |
| `src/engine/` | the helper: `client.rs` (start it, `RemoteTransport`), `helper.rs` (the socket server), `wire.rs` (the line protocol), `host.rs` (one engine; the system sign-in wait), `webkit.rs`, `webview2.rs`, `signin.rs` (upstream's sign-in check) |
| `crates/webview/` | upstream's WebView2 host, copied; every change says "Teams clapp" (`NOTICE.md`) |
| `src/home.rs` | the data folder: `TEAMS_CLAPP_HOME`, else `CLATCH_DATA_DIR`, else the platform's |
| `src/view.rs` | a message or chat as JSON, from teams-core's own readers |
| `src/*.rs` | one module per verb group; `out.rs` is the JSON and exit-code contract |
| `assets/icon.png` | upstream's `crates/app/assets/icon/teams-rust-1024.png`, MIT |

## Commands

| | |
|---|---|
| `npm run verify` | **the gate**: build → `pkg/` → every verb through the packaged binary with an empty HOME and data folder (help, usage errors, exit 3 signed out, the cache offline, logout) → the system engine's offline self test with no browser on PATH → the helper starts detached and stops → an MCP session → `clatch validate` |
| `npm run check` | manifest ⇄ code, store text, the icon, `rusty-teams/` = the pinned tree, and **upstream's reach**: every `SyncEngine` method, MCP tool and teams-probe command reached or explained |
| `npm test` | unit tests: naming conversations, the JSON views, mentions, reactions, images, MCP tools |
| `npm run build` · `npm run pack` | the binary · the macOS `.clapp` and its `.sha256` |
| `gh workflow run Windows -R arfium/rusty-teams-clapp --ref stage -f ref=stage` | the Windows `.clapp` on GitHub's `windows-latest` (this repo is public). It lands in a draft release: download it, check the sha256, delete the draft. Run it once; a failure goes to the master with its log |

One Cargo target, `target/`. The binary links upstream's crates by path; it never builds
upstream's workspace, its window crates or its `vendor/` forks.

## Follow upstream

Every work turn starts with `git fetch upstream`.

1. On `dev`: `git merge -s ours --no-commit upstream/main`, `git rm -r -q rusty-teams`,
   `git read-tree --prefix=rusty-teams/ -u upstream/main`, commit; set `rusty-teams.commit`
   in `package.json`. `npm run check` fails until the two agree.
2. `npm run check` names every new engine method and MCP tool. Reach it from a verb (declare,
   document in `HELP` and README) or add it to `UNEXPOSED` with the reason.
3. Copy dependency versions upstream changed into `Cargo.toml` (`rmcp` is pinned like
   upstream's) and `cargo update` the lockfile; `cargo build` names what moved.
4. Update the version in `THIRD_PARTY_NOTICES.md`, bump the package, `npm run verify`.

## Rules

- **Never against a real account.** No test signs in or reaches Teams; `verify` runs with an
  empty data folder, so every network verb must stop at exit 3 before any engine starts. The
  engine itself is tested offline on a page of its own (`teams __selftest`). The proof that a
  Teams call works is upstream's code, which runs unchanged.
- **Assume nothing installed.** The sign-in lives in the operating system's own web engine;
  an installed browser is opt-in (`--browser`) or the fallback, never a requirement.
- **Every answer is JSON on stdout**, every failure one sentence on stderr, with the exit
  codes in `src/out.rs`. Help and errors name verbs exactly as `teams help` does.
- **Writes go out at once.** The Clatch grant is the review; there is no proposal queue.
- **No window code of ours.** The only window is the engine's, holding Microsoft's sign-in
  page; nothing here draws.
- `teams mcp` speaks on stdin, so nothing it runs may read stdin (`send::forbid_stdin`).
- `pkg/`, `target/` and `*.clapp` are derived and never committed.
- The banner (`assets/banner.png`, 3440x512, no icon in it) was chosen by Berkin through the
  master; a new one comes the same way, never drawn here.

## The family's rules

Every clapp repo keeps these. Each clapp has one owner session that runs its repo; the
master session is the only one that publishes, and the only one that talks to Berkin.

**Branches.** `dev` is where work lands. `stage` is the next release: version bumped in
`clatch.json` and `package.json`, `CHANGELOG.md` entry written, `npm run verify` green, and
a macOS and a Windows `.clapp` built from that commit. `main` is what the store has — it
moves to `stage` only after the master reports the publish. No other long-lived branches,
no CI that starts by itself (`workflow_dispatch` only), no tags on private repos.

**Release.** Both platforms, one version, every time: macOS from `npm run pack`, Windows
from `gh workflow run Windows`. Hand the master the two paths and their sha256. Never run
clappfather; publishing is the master's. Once they are sent, `stage` is frozen until the
master answers; more work waits on `dev` for the next version.

**Tests never touch the human's machine.** Anything run to measure or smoke-test runs with
its own `HOME` and data folder, so nothing lands in Berkin's settings or sign-ins.

**The disk is shared and nearly full.** Once the two `.clapp`s are handed over, delete the
build output that made them — `target/`, `build/`, `pkg/` and anything under `~/.cache/<repo>`.
Keep one Cargo target per repo (no `target-*` copies) and no git worktree that isn't in use.

**Store text.** `description` and `about` in `clatch.json` are for a person deciding whether
to install: what the app does for them and what they need (an account, a sign-in), in plain
words — under 90 and 500 characters. The person is the subject; the agent is the helper,
named at most once. No runtimes, protocols, versions or command names; that is README's.
`npm run check` enforces the length and the words.

**Docs.** These and nothing else, each with one job:

| file | its job |
|---|---|
| `README.md` | the human: what it does, how to get it, the verbs |
| `AGENTS.md` | the agent: orient, commands, rules |
| `CLAUDE.md` | one line pointing at `AGENTS.md` |
| `CHANGELOG.md` | one entry per published version |
| `THIRD_PARTY_NOTICES.md` | what is bundled, under which license |

No reports, roadmaps or how-to-update guides: a fact goes in one of these or in a commit
message. A fork leaves upstream's own files as upstream wrote them so merges stay clean,
and follows upstream — when upstream moves, merge it, rerun the gates, release.
