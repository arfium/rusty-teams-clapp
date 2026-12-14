# Third-party notices

This package is MIT ([`LICENSE`](LICENSE)), as rusty-teams is. The depot's `LICENSE` carries
both notices.

## Bundled

- **rusty-teams** 0.9.0 (danieldaeschle/rusty-teams at
  `b1dacfbd018da437f787c4adb920477d8cbcd744`, in `rusty-teams/`) — MIT, © 2026 Daniel
  Däschle. Its crates `core` (teams-core), `graph`, `chatsvc`, `session`, `store` and
  `browser` are compiled unchanged into `bin/teams`; its window crates (`app`, `app-state`,
  `app-base`, `app-ui-kit`, `app-call-model`, `webview`, `calling`, `agents`, `mcp`) and
  its `vendor/` forks are not built. Source: this repository's `rusty-teams/`, and upstream.
- The icon is rusty-teams' own (`crates/app/assets/icon/teams-rust-1024.png`), MIT.
- Rust dependencies of those crates and of this binary (tokio, reqwest, rustls with ring,
  rusqlite with a bundled SQLite, serde, chrono, clap, rmcp, image and their dependencies)
  are MIT, Apache-2.0, ISC, BSD or Unicode-3.0 licensed, as `Cargo.lock` lists them. SQLite
  is in the public domain.

## Not bundled

- **A Chromium browser** (Google Chrome, Microsoft Edge, Brave, Chromium, Vivaldi, Helium)
  — the sign-in runs in the one installed on the machine, with a profile of this package's
  own; the package carries none of it.
