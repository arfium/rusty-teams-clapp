# Teams

[rusty-teams](https://github.com/danieldaeschle/rusty-teams), a native Microsoft Teams client
in Rust, as a Clatch command line. This is its engine — the sync engine, Graph and chat
service clients, the session, the local cache and its sign-in — without its window,
so an agent can read and answer Teams chats and channels, search, share files, see people
and presence, and work with the Outlook calendar.

Unofficial: not affiliated with Microsoft, and not made by rusty-teams' authors. It uses the
same web APIs as the Teams web app, which can change at any time.

## Get it

```sh
clatch install ./com.arfium.teams-macos-arm64.clapp
teams auth login     # a window opens once for the Microsoft sign-in
teams chats list
```

Nothing needs to be installed. The Teams page runs hidden in the system's own web engine —
WebKit on macOS (a data store of its own in `~/Library/WebKit/teams/WebsiteDataStore/`, so
Safari is never touched), WebView2 on Windows (a user data folder in the data folder) — and a
window shows only for the Microsoft sign-in (and its popup, when the tenant's sign-in opens
one). `teams auth logout` removes either.
The Microsoft session stays in that engine's store; nothing here sees a password.

A background `teams` process (the engine helper) holds the page for every command, so the
next one is fast. It starts with the first command that needs Teams, detached from it, and
stops after 20 idle minutes; `teams auth stop` ends it sooner.

`teams auth login --browser` signs in through an installed browser instead (Chrome, Edge,
Brave, Chromium, Vivaldi, Helium, or Firefox, Zen, LibreWolf, Floorp), with a profile of its
own. Login also takes that path when the system engine cannot start.

## The verbs

`teams help` is the agent's manual; `teams <verb> --help` lists each verb's subcommands and
flags. Every verb is its own grant in Clatch, so reading and sending can be allowed apart.
Answers are one JSON document on stdout. Exit codes: 0 done, 1 Teams refused, 2 bad command
line, 3 not signed in, 4 no web engine to sign in with.

Conversations are named by id or by a piece of their title (`"Ada"`, `"Design / General"`).

| verb | what | rusty-teams |
|---|---|---|
| `auth login\|status\|logout\|stop` | sign in, check, sign out (erases the session and the cache), stop the engine | WebKit or `webview` (WebView2), the sign-in check of `browser`; `--browser`: `browser` crate |
| `chats list\|show\|members\|folders` | chats newest first, one chat, members, folders | `refresh_sidebar`, `chat_folders` |
| `channels list\|show\|members\|tags` | teams and channels, one channel (description, members, tabs, links), members, tags | `channel_description`, `team_members`, `team_tags` |
| `read messages\|thread\|message\|around\|receipts\|recent\|activity\|pinned\|saved\|calls\|scheduled` | messages with text, files, images, reactions, mentions, quotes, forwards, cards, links | `fetch_newer`, `load_older`, `refresh_thread`, `load_window`, `refresh_receipts`, `refresh_activity`, `chat_pins`, `list_saved`, `list_call_logs` |
| `search messages\|chats\|server` | full-text over the cache; Teams' server search over all history | store `search_messages`, `server_query` |
| `people search\|show\|presence\|mentionable\|photo` | directory, profile, presence, @mention targets, picture | `search_people`, `person_profile`, `refresh_presence`, `mention_candidates` |
| `files list\|download\|image\|library\|upload\|mkdir\|recent\|search\|browse\|shared\|sites` | shared files and images, channel Files libraries, OneDrive and SharePoint | `download_file`, `fetch_image`, `library_children`, `upload_to_library`, `picker_*` |
| `send message\|direct\|forward\|schedule\|unschedule\|typing` | messages, quoted and thread replies, channel posts, @mentions, files, images, importance | `send_message_with_extras`, `reply_to_with_extras`, `post_to_channel_with_extras`, `forward_messages`, `schedule_message` |
| `edit message\|delete\|undelete` | your own messages | `edit_message_html`, `soft_delete_message` |
| `react add\|remove` | emoji or reaction names | `set_reaction` |
| `mark …` | read, unread, urgent ack, mute, hide, pin, save, follow | `mark_read`, `ack_urgent_message`, `pin_message`, `set_saved`, … |
| `manage …` | chats, members, folders, channels, list visibility, notifications | `create_group`, `add_chat_members`, `create_channel`, `set_channel_shown`, … |
| `status show\|set\|note\|location` | your presence, status message, work location | `set_own_availability`, `set_own_status_note` |
| `calendar meetings\|availability\|create\|respond\|delete\|transcript\|join-url` | Outlook calendar and meeting transcripts | chatsvc `Calendar`, `Transcripts` |
| `cards list\|press` | buttons and fields of adaptive cards: approvals, polls, forms | `card_action` |
| `translate`, `copilot` | Teams' translation; Copilot about a chat | `translate_messages`, `ask_copilot` |
| `watch` | live messages, edits, typing, presence as JSON lines | chatsvc `Realtime` |
| `mcp` | stdio MCP server (`{"command": "teams", "args": ["mcp"]}`) | rusty-teams' MCP tools |

### MCP

`teams mcp` has rusty-teams' own tools — `list_chats`, `list_channels`, `read_messages`,
`recent_messages`, `search_messages`, `get_image`, `write_message`, `add_reaction`,
`wait_for_event`, `list_meetings`, `find_availability`, `create_meeting`, `get_transcript` —
and `teams`, which runs any other verb. Upstream's server lives in its window, shows only the
conversations a person allowed there and holds each write for review on screen. Here the
Clatch grant is the permission: every conversation is readable and writes go out at once.
`schedule_wakeup` resumes sessions upstream's window started and has no counterpart.

### What is not here

Calls and meetings audio and video (upstream's `calling` crate is media for a window), the
composer's pickers and previews, and the window's own settings. `npm run check` names every
engine method this package does not reach and why (`UNEXPOSED` in
`scripts/check-manifest.mjs`).

## Building

```sh
git clone https://github.com/arfium/rusty-teams-clapp && cd rusty-teams-clapp
npm run verify   # build → depot → every verb offline → an MCP session → clatch validate
npm run pack     # com.arfium.teams-macos-arm64.clapp and its .sha256
```

rusty-teams lives in `rusty-teams/`, upstream's tree at the commit `package.json` names
(`rusty-teams.commit`), merged in as a subtree; `npm run check` holds the two to each other.

## License

MIT ([`LICENSE`](LICENSE)), as rusty-teams is (© Daniel Däschle, `rusty-teams/LICENSE`). What
else it bundles is [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
