# Changelog

[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Pre-1.0, so a minor bump may
break: SemVer 0.x rules. One entry per published version; the rusty-teams inside each is named.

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
