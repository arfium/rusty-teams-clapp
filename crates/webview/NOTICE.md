# teams-webview

`src/` is rusty-teams' `crates/webview` at the commit pinned in `../../package.json`
(MIT, the rusty-teams authors; licence in `../../rusty-teams/LICENSE`), changed only where a
line says "Teams clapp":

- `transport.rs`: `tokio::spawn` instead of `app_base::runtime::handle().spawn` (app-base pulls
  in the window toolkit); `set_visible`, `shown`, `url` and `quit` for the engine helper.
- `host.rs`: `HostConfig::prompt` (off: a sign-in page does not show the window on its own),
  the `Show` and `Quit` requests, `shown` in the host state, and `selftest`.
