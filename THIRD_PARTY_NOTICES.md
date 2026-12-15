# Third-party notices

This package is MIT ([`LICENSE`](LICENSE)), as rusty-teams is. The depot's `LICENSE` carries
both notices.

## Bundled

- **rusty-teams** 0.9.0 (danieldaeschle/rusty-teams at
  `b1dacfbd018da437f787c4adb920477d8cbcd744`, in `rusty-teams/`) — MIT, © 2026 Daniel
  Däschle. Its crates `core` (teams-core), `graph`, `chatsvc`, `session`, `store` and
  `browser` are compiled unchanged into `bin/teams`. Its `webview` crate (the WebView2 host)
  is in `crates/webview/`, copied and changed where a line says "Teams clapp"
  (`crates/webview/NOTICE.md`); it is built into the Windows binary only. Its window crates
  (`app`, `app-state`, `app-base`, `app-ui-kit`, `app-call-model`, `calling`, `agents`, `mcp`)
  and its `vendor/` forks are not built. `src/engine/signin.rs` copies its sign-in check from
  `crates/browser/src/sign_in_ready.rs`. Source: this repository's `rusty-teams/`, and upstream.
- The icon is rusty-teams' own (`crates/app/assets/icon/teams-rust-1024.png`), MIT.
- Rust dependencies of those crates and of this binary (tokio, reqwest, rustls with ring,
  rusqlite with a bundled SQLite, serde, chrono, clap, rmcp, image, the objc2 crates on macOS,
  webview2-com and windows on Windows, and their dependencies) are MIT, Apache-2.0, Zlib, ISC,
  BSD or Unicode-3.0 licensed, as `Cargo.lock` lists them. SQLite is in the public domain.

## Not bundled

- **The system web engine**: WebKit on macOS, WebView2 on Windows. Both are part of the
  operating system; the package links to them and carries none of them.
- **An installed browser**, only with `teams auth login --browser` (a Chromium or Firefox
  browser), run with a profile of this package's own.
