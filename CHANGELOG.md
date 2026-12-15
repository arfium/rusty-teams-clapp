# Changelog

[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Pre-1.0, so a minor bump may
break: SemVer 0.x rules. One entry per published version; the rusty-teams inside each is named.

## [0.1.2] - 2026-12-15

### Added
- The store banner.

### Fixed
- A Microsoft sign-in that opens a popup now gets one on macOS. The popup is a window of its
  own in the page's session, so the page that opened it can still reach it, and it closes
  when the page or the popup closes it. WebView2 on Windows already opens such popups itself.
- The macOS engine reports the user agent of the Safari that ships with that macOS, read from
  Safari itself, instead of a version guessed from the system version.

## [0.1.1] - 2026-12-15

### Fixed
- Sign-in no longer needs a browser installed. 0.1.0 required Chrome, Edge or another Chromium
  browser and refused Firefox, so a machine with neither could not sign in.

### Changed
- The Teams page now runs in the system's own web engine, WebKit on macOS and WebView2 on
  Windows (upstream's WebView2 host, `crates/webview`). A background `teams` process holds it
  for every command and stops after 20 idle minutes; `teams auth stop` ends it sooner. A
  window shows only for the Microsoft sign-in.
- `teams auth login --browser` signs in through an installed browser instead, Firefox
  included. Login also falls back to it when the system engine cannot start.
- Data folders signed in with 0.1.0 keep their browser sign-in.

## [0.1.0] - 2026-12-14

### Added
- Teams as a Clatch command line, built from rusty-teams (danieldaeschle/rusty-teams
  `b1dacfb`, 0.9.0): its sync engine, Graph, chat service, session, cache and sign-in browser
  crates, without the window.
- `auth`: sign-in through a Chromium browser profile of its own that runs headless and shows
  a window only to sign in; status, logout, stop. Declared as Clatch's login, loginCheck and
  logout.
- Reading: `chats`, `channels`, `read` (messages, threads, one message, around a message,
  receipts, recent, activity, pinned, saved, calls, scheduled), `search` (cache and Teams'
  server search), `people` (directory, profile, presence, mentionable, photo), `files`
  (shared files, downloads, images, channel libraries, OneDrive and SharePoint).
- Writing: `send` (messages, replies, thread replies, channel posts, mentions, files,
  images, importance, 1:1, forward, schedule, typing), `edit`, `react`, `mark`, `manage`,
  `status`, `calendar`, `cards`, `translate`, `copilot`.
- Live: `watch` (JSON lines) and `mcp`, a stdio MCP server with rusty-teams' tool names.
