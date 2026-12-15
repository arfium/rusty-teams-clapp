//! The command line: every verb, its subcommands and their flags. `HELP` is the agent's manual
//! and names every declared verb; clap answers `teams <verb> --help` from these definitions.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

pub const HELP: &str = r#"teams - Teams for an agent: chats, channels, messages, files, people, presence and calendar.

Built on rusty-teams (MIT), a native Teams client; this is its engine without the window. The
Teams page runs hidden in the system's own web engine (WebKit on macOS, WebView2 on Windows),
held by a background `teams` process that stops after 20 idle minutes; a window shows only
for the Microsoft sign-in. `--browser` signs in through an installed browser instead. Every
answer is one JSON document on stdout. Exit codes: 0 done, 1 Teams refused (stderr says why),
2 bad command line, 3 not signed in (run `teams auth login`), 4 no web engine to sign in with.

Conversations are named by id (from `teams chats list` or `teams channels list`) or by a piece
of their title ("Ada", "Design / General"); a title that matches more than one is refused with
the candidates. Reads go to Teams first and answer from the local cache it fills; --cached
skips the network.

Sign-in (Clatch's login, loginCheck and logout):
  teams auth login [--timeout SECS] [--browser]
                                show the Microsoft sign-in, wait until Teams is signed in
  teams auth status             exit 0 and the account when signed in, exit 3 when not
  teams auth logout             stop the engine, erase the session and the cache
  teams auth stop               stop the background engine, keep the sign-in

Reading:
  teams chats list|show|members|folders …
                                chats (1:1, group, meeting), newest first; one chat; its
                                members; the chat folders
  teams channels list|show|members|tags …
                                teams and their channels; one channel (description, members,
                                tabs, link); team or channel members; team tags
  teams read messages|thread|message|around|receipts|recent|activity|pinned|saved|calls|scheduled …
                                messages of a chat or channel (paged back with --before), one
                                channel thread, one message, the messages around one far back,
                                who read yours, the newest across everything, the activity
                                feed, pinned and saved messages, call history, scheduled ones
  teams search messages|chats|server …
                                full-text search over cached messages, chat and channel
                                titles, and Teams' own server search (all history, people,
                                chats, channels, files)
  teams people search|show|presence|mentionable|photo …
                                find people, a person's profile, presence of people, who can
                                be @mentioned in a conversation, a profile picture
  teams files list|download|image|library|upload|mkdir|recent|search|browse|shared|sites …
                                files shared in a conversation, download one, a message's
                                image, a channel's Files library (list, upload, new folder),
                                recent and searched cloud files, OneDrive and SharePoint

Writing (each goes out at once; nothing is held for review):
  teams send message|direct|forward|schedule|unschedule|typing …
                                a message, reply, thread reply or channel post (markdown,
                                @mentions, files, images, importance); a 1:1 message to a
                                person; forward; schedule or cancel a scheduled message
  teams edit message|delete|undelete …
                                change or delete your own message
  teams react add|remove …      add or remove an emoji reaction
  teams mark read|unread|all-channels-read|ack|activity-read|mute|unmute|hide|unhide|pin|unpin|save|unsave|follow|unfollow …
                                read state, urgent acknowledgement, mute, hide, pin, save,
                                follow a channel post
  teams manage chat-create|rename|add|remove|leave|clear-history|picture|folder-add|folder-remove|
               channel-create|channel-edit|channel-delete|channel-pin|channel-unpin|
               channel-show|channel-hide|team-show|team-hide|notify …
                                create and change chats, folders, channels and their place
                                in the list, notifications
  teams cards list|press …      the buttons and fields of a message's adaptive cards, and
                                pressing one (approvals, polls, forms)
  teams status show|set|note|location …
                                your own presence, status message and work location
  teams calendar meetings|availability|create|respond|delete|transcript|join-url …
                                Outlook calendar: meetings, free/busy, create, answer or delete
                                an invitation, a meeting's transcript, a chat's join link
  teams translate <conversation> <message-id>… --to LANG
                                Teams' own translation of messages
  teams copilot <chat> <prompt> ask Microsoft 365 Copilot about a chat, where the tenant has it

Live:
  teams watch [--seconds N] [--conversation C]… [--presence USER_ID]…
                                new messages, edits, typing and presence as they happen, one
                                JSON line each, until --seconds pass
  teams mcp                     a stdio MCP server with the same reach (list_chats,
                                list_channels, read_messages, recent_messages, search_messages,
                                get_image, write_message, add_reaction, wait_for_event,
                                list_meetings, find_availability, create_meeting, get_transcript)

`teams <verb> --help` lists each verb's subcommands and flags. `teams help` prints this.
"#;

#[derive(Parser)]
#[command(
    name = "teams",
    version,
    disable_help_subcommand = true,
    about = "Teams for an agent: chats, channels, messages, files, people, presence and calendar."
)]
pub struct Cli {
    #[command(subcommand)]
    pub verb: Verb,
}

#[derive(Subcommand)]
pub enum Verb {
    /// Sign in, check the sign-in, sign out
    #[command(subcommand)]
    Auth(Auth),
    /// Chats: list, one chat, members, folders
    #[command(subcommand)]
    Chats(Chats),
    /// Teams and channels
    #[command(subcommand)]
    Channels(Channels),
    /// Messages and feeds
    #[command(subcommand)]
    Read(Read),
    /// Search messages, conversations and Teams' server index
    #[command(subcommand)]
    Search(Search),
    /// People: search, profile, presence
    #[command(subcommand)]
    People(People),
    /// Files and images
    #[command(subcommand)]
    Files(Files),
    /// Send, forward and schedule messages
    #[command(subcommand)]
    Send(Send),
    /// Edit or delete your own messages
    #[command(subcommand)]
    Edit(Edit),
    /// Emoji reactions
    #[command(subcommand)]
    React(React),
    /// Read state, mute, hide, pin, save, follow
    #[command(subcommand)]
    Mark(Mark),
    /// Create and change chats and channels
    #[command(subcommand)]
    Manage(Manage),
    /// Your own presence and status
    #[command(subcommand)]
    Status(Status),
    /// Outlook calendar and meetings
    #[command(subcommand)]
    Calendar(Calendar),
    /// Adaptive cards in messages: their buttons and fields
    #[command(subcommand)]
    Cards(Cards),
    /// Translate messages
    Translate(Translate),
    /// Ask Microsoft 365 Copilot about a chat
    Copilot(Copilot),
    /// Live events as JSON lines
    Watch(Watch),
    /// A stdio MCP server
    Mcp,
}

#[derive(Subcommand)]
pub enum Auth {
    /// Show the Microsoft sign-in and wait until Teams is signed in
    Login {
        /// How long to wait for the sign-in, in seconds
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Sign in through an installed browser instead of the system's web engine
        #[arg(long)]
        browser: bool,
    },
    /// Exit 0 with the account when signed in, 3 when not
    Status,
    /// Sign out: stop the engine, erase the session and the cache
    Logout,
    /// Stop the background engine; the sign-in stays
    Stop,
}

#[derive(Args, Clone, Copy, Default)]
pub struct Cached {
    /// Answer from the local cache only, without asking Teams
    #[arg(long)]
    pub cached: bool,
}

#[derive(Subcommand)]
pub enum Chats {
    /// Chats, newest activity first
    List {
        /// Only chats with unread messages
        #[arg(long)]
        unread: bool,
        /// Only this kind: oneOnOne, group or meeting
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Also load older chats beyond the first pages
        #[arg(long)]
        all: bool,
        /// Refresh every chat from Teams, not only the changed ones
        #[arg(long)]
        full: bool,
        #[command(flatten)]
        cached: Cached,
    },
    /// One chat: title, kind, members, unread, muted, link
    Show {
        chat: String,
        #[command(flatten)]
        cached: Cached,
    },
    /// Members of a chat
    Members {
        chat: String,
        #[command(flatten)]
        cached: Cached,
    },
    /// The chat folders (Favorites, custom folders) and the conversations in them
    Folders {
        #[command(flatten)]
        cached: Cached,
    },
}

#[derive(Subcommand)]
pub enum Channels {
    /// Teams and their channels
    List {
        /// Only channels with unread messages
        #[arg(long)]
        unread: bool,
        /// Include teams and channels hidden in the sidebar
        #[arg(long)]
        hidden: bool,
        #[command(flatten)]
        cached: Cached,
    },
    /// One channel: team, description, member count, tabs, link
    Show { channel: String },
    /// Members of a team, or of the team a channel belongs to
    Members { team_or_channel: String },
    /// The tags of a team (for @tag mentions)
    Tags { team_or_channel: String },
}

#[derive(Subcommand)]
pub enum Read {
    /// Messages of a chat or channel, oldest first
    Messages {
        conversation: String,
        /// How many of the newest messages
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Only messages older than this message id (page backwards)
        #[arg(long)]
        before: Option<String>,
        #[command(flatten)]
        cached: Cached,
    },
    /// One channel post and its replies
    Thread {
        channel: String,
        root_message_id: String,
        #[command(flatten)]
        cached: Cached,
    },
    /// One message, fetched fresh
    Message {
        conversation: String,
        message_id: String,
    },
    /// Messages around one message, e.g. a search hit far back in a chat
    Around { chat: String, message_id: String },
    /// Who has read your latest messages in a chat
    Receipts {
        chat: String,
        /// How many of your latest messages
        #[arg(long, default_value_t = 5)]
        limit: usize,
    },
    /// The newest messages across all chats and channels, newest first
    Recent {
        /// How far back, in hours
        #[arg(long, default_value_t = 24)]
        hours: u32,
        /// Only conversations with unread messages
        #[arg(long)]
        unread: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[command(flatten)]
        cached: Cached,
    },
    /// The activity feed: mentions, replies, reactions
    Activity {
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Only unread items
        #[arg(long)]
        unread: bool,
    },
    /// Messages pinned in a chat
    Pinned { conversation: String },
    /// Your saved messages
    Saved,
    /// Your call history
    Calls,
    /// Your scheduled messages
    Scheduled,
}

#[derive(Subcommand)]
pub enum Search {
    /// Full-text search over cached messages; every word is a prefix, from:name filters by sender
    Messages {
        query: String,
        /// Only in this conversation
        #[arg(long = "in")]
        conversation: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Chats and channels whose title or members match
    Chats {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Teams' own server search over all history
    Server {
        query: String,
        /// What to search: all, messages, people, chats, channels or files
        #[arg(long, default_value = "messages")]
        scope: String,
        /// Only messages in this conversation
        #[arg(long = "in")]
        conversation: Option<String>,
        /// Only messages that mention you
        #[arg(long)]
        mentions_me: bool,
        /// Only messages with attachments
        #[arg(long)]
        with_files: bool,
        /// Result offset, for the next page
        #[arg(long, default_value_t = 0)]
        from: usize,
    },
}

#[derive(Subcommand)]
pub enum People {
    /// Find people in the directory by name or email
    Search { query: String },
    /// A person's profile: title, department, manager, reports, contact, presence
    Show { user_id: String },
    /// Presence of one or more people
    Presence {
        #[arg(required = true)]
        user_ids: Vec<String>,
    },
    /// Who and what can be @mentioned in a conversation: people, the channel, the team, tags, everyone
    Mentionable {
        conversation: String,
        #[arg(default_value = "")]
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Save a person's profile picture
    Photo {
        user_id: String,
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
pub enum Files {
    /// Files and images shared in a conversation's cached messages
    List {
        conversation: String,
        /// How many recent messages to look through
        #[arg(long, default_value_t = 200)]
        scan: usize,
        #[command(flatten)]
        cached: Cached,
    },
    /// Download a shared file by its URL (the url of `files list`, `read`, or `files library`)
    Download {
        url: String,
        /// Where to write it; a folder keeps the file's own name
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },
    /// Save an image of a message (image_id from `read`)
    Image {
        conversation: String,
        message_id: String,
        image_id: String,
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },
    /// List a channel's Files library, or a folder in it
    Library {
        channel: String,
        /// A folder in it: drive_id:item_id from an earlier listing
        #[arg(long)]
        folder: Option<String>,
    },
    /// Upload a file to a channel's Files library
    Upload {
        channel: String,
        path: PathBuf,
        /// A folder in it: drive_id:item_id
        #[arg(long)]
        folder: Option<String>,
    },
    /// Create a folder in a channel's Files library
    Mkdir {
        channel: String,
        name: String,
        /// The parent folder: drive_id:item_id
        #[arg(long)]
        folder: Option<String>,
    },
    /// Your recent cloud files
    Recent,
    /// Browse OneDrive, or a SharePoint site's files
    Browse {
        /// A site id from `files sites`; without it, your OneDrive
        #[arg(long)]
        site: Option<String>,
        /// A folder in it: drive_id:item_id
        #[arg(long)]
        folder: Option<String>,
    },
    /// Files others shared with you
    Shared,
    /// SharePoint sites you use
    Sites,
    /// Search your cloud files
    Search { query: String },
}

#[derive(Args)]
pub struct Body {
    /// The message, in markdown; `-` or nothing reads it from stdin
    pub text: Option<String>,
    /// The text is HTML, sent as it is
    #[arg(long)]
    pub html: bool,
    /// Mention: USER_ID=Name for a person, or channel:ID=Name, team:ID=Name, tag:ID=Name,
    /// everyone=Name (ids from `people mentionable`); written as @Name in the text
    #[arg(long = "mention", value_name = "USER_ID=NAME")]
    pub mentions: Vec<String>,
}

#[derive(Subcommand)]
pub enum Send {
    /// A message in a chat or channel; a reply, a thread reply or a new channel post
    Message {
        conversation: String,
        #[command(flatten)]
        body: Body,
        /// In a chat, a quoted reply to this message; in a channel, a reply in its thread
        #[arg(long)]
        reply_to: Option<String>,
        /// The title of a new channel post
        #[arg(long)]
        subject: Option<String>,
        /// Attach a file (uploaded to OneDrive or the channel's library and shared)
        #[arg(long = "file")]
        files: Vec<PathBuf>,
        /// Attach an image inline (png, jpeg, gif, webp)
        #[arg(long = "image")]
        images: Vec<PathBuf>,
        /// high or urgent
        #[arg(long)]
        importance: Option<String>,
    },
    /// A 1:1 message to a person, starting the chat when there is none
    Direct {
        /// The person's user id or email address
        person: String,
        #[command(flatten)]
        body: Body,
    },
    /// Forward messages to another conversation
    Forward {
        from: String,
        #[arg(required = true)]
        message_ids: Vec<String>,
        #[arg(long)]
        to: String,
        /// A comment above the forwarded messages, in markdown
        #[arg(long, default_value = "")]
        comment: String,
    },
    /// Schedule a message for later
    Schedule {
        conversation: String,
        /// When to send it: RFC 3339, e.g. 2026-12-15T09:00:00+01:00
        #[arg(long)]
        at: String,
        #[command(flatten)]
        body: Body,
        /// A reply in this channel thread
        #[arg(long)]
        thread: Option<String>,
    },
    /// Cancel a scheduled message (id from `read scheduled`)
    Unschedule { id: String },
    /// Show or clear the typing indicator in a conversation
    Typing {
        conversation: String,
        #[arg(long)]
        stop: bool,
    },
}

#[derive(Subcommand)]
pub enum Edit {
    /// Replace the text of your message
    Message {
        conversation: String,
        message_id: String,
        #[command(flatten)]
        body: Body,
        /// A new title, for a channel post
        #[arg(long)]
        subject: Option<String>,
    },
    /// Delete your message
    Delete {
        conversation: String,
        message_id: String,
    },
    /// Bring back a message you deleted
    Undelete {
        conversation: String,
        message_id: String,
    },
}

#[derive(Subcommand)]
pub enum React {
    /// Add a reaction: an emoji or a Teams reaction name (like, heart, laugh, surprised, sad, angry)
    Add {
        conversation: String,
        message_id: String,
        emoji: String,
    },
    /// Remove your reaction
    Remove {
        conversation: String,
        message_id: String,
        emoji: String,
    },
}

#[derive(Subcommand)]
pub enum Mark {
    /// Mark a chat or channel read
    Read { conversation: String },
    /// Mark a chat unread, or unread from one message on
    Unread {
        chat: String,
        #[arg(long)]
        from: Option<String>,
    },
    /// Mark every channel read
    AllChannelsRead,
    /// Acknowledge an urgent message, so Teams stops repeating its notification
    Ack { chat: String, message_id: String },
    /// Mark an activity item read, or all of them
    ActivityRead {
        message_id: Option<String>,
        #[arg(long)]
        all: bool,
    },
    /// Mute a chat
    Mute { chat: String },
    /// Unmute a chat
    Unmute { chat: String },
    /// Hide a chat from the list until a new message
    Hide { chat: String },
    /// Show a hidden chat again
    Unhide { chat: String },
    /// Pin a message in a chat
    Pin {
        conversation: String,
        message_id: String,
    },
    /// Unpin a message
    Unpin {
        conversation: String,
        message_id: String,
    },
    /// Save a message
    Save {
        conversation: String,
        message_id: String,
    },
    /// Unsave a message
    Unsave {
        conversation: String,
        message_id: String,
    },
    /// Follow a channel post: be notified of its replies
    Follow {
        channel: String,
        root_message_id: String,
    },
    /// Stop following a channel post
    Unfollow {
        channel: String,
        root_message_id: String,
    },
}

#[derive(Subcommand)]
pub enum Manage {
    /// Start a chat: one person is a 1:1 chat, more are a group chat
    ChatCreate {
        #[arg(required = true)]
        user_ids: Vec<String>,
        /// The group chat's name
        #[arg(long)]
        topic: Option<String>,
    },
    /// Rename a group chat
    Rename { chat: String, topic: String },
    /// Add people to a group chat
    Add {
        chat: String,
        #[arg(required = true)]
        user_ids: Vec<String>,
        /// How much history they see: none, all, or a number of days
        #[arg(long, default_value = "none")]
        history: String,
    },
    /// Remove a person from a group chat
    Remove { chat: String, user_id: String },
    /// Leave a group chat
    Leave { chat: String },
    /// Create a channel in a team
    ChannelCreate {
        team: String,
        name: String,
        #[arg(long, default_value = "")]
        description: String,
        /// A private channel
        #[arg(long)]
        private: bool,
    },
    /// Rename a channel or change its description
    ChannelEdit {
        channel: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Delete a channel
    ChannelDelete { channel: String },
    /// Put a conversation into a chat folder (folder id from `chats folders`)
    FolderAdd {
        conversation: String,
        folder_id: String,
    },
    /// Take a conversation out of a chat folder
    FolderRemove {
        conversation: String,
        folder_id: String,
    },
    /// Pin a channel to the top of the list
    ChannelPin { channel: String },
    /// Unpin a channel
    ChannelUnpin { channel: String },
    /// Show a hidden channel in the list
    ChannelShow { channel: String },
    /// Hide a channel from the list
    ChannelHide { channel: String },
    /// Show a hidden team in the list
    TeamShow { team: String },
    /// Hide a team from the list
    TeamHide { team: String },
    /// Delete a chat for yourself: its history goes, the chat leaves your list
    ClearHistory { chat: String },
    /// Set a group chat's picture (png or jpeg, up to 4 MB)
    Picture { chat: String, path: PathBuf },
    /// Notifications of a chat (all, mute) or a channel (all, mentions, off)
    Notify {
        conversation: String,
        level: String,
        /// For a channel: also notify for replies
        #[arg(long)]
        replies: bool,
    },
}

#[derive(Subcommand)]
pub enum Status {
    /// Your presence, status message, out-of-office and work location
    Show,
    /// Set your presence: available, busy, dnd, brb, away, offline, or reset
    Set {
        availability: String,
        /// Until when (RFC 3339); without it, until you change it
        #[arg(long)]
        until: Option<String>,
    },
    /// Set or clear your status message
    Note {
        text: Option<String>,
        /// Clear the status message
        #[arg(long)]
        clear: bool,
        /// Show it when people message you
        #[arg(long)]
        show_when_messaged: bool,
        #[arg(long)]
        until: Option<String>,
    },
    /// Set your work location for today: office, remote, or clear
    Location { location: String },
}

#[derive(Subcommand)]
pub enum Calendar {
    /// Meetings in a time window, oldest first (default: today and the next 7 days)
    Meetings {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
    },
    /// When people are busy, to find a time
    Availability {
        #[arg(required = true)]
        emails: Vec<String>,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
    },
    /// Create a Teams meeting and invite people
    Create {
        #[arg(long)]
        subject: String,
        /// RFC 3339
        #[arg(long)]
        start: String,
        /// RFC 3339
        #[arg(long)]
        end: String,
        #[arg(long = "attendee")]
        attendees: Vec<String>,
        #[arg(long, default_value = "")]
        details: String,
    },
    /// Accept, tentatively accept or decline an invitation
    Respond {
        event_id: String,
        /// accept, tentative or decline
        reply: String,
        #[arg(long, default_value = "")]
        comment: String,
        /// Do not tell the organizer
        #[arg(long)]
        silent: bool,
    },
    /// Delete or cancel a meeting
    Delete { event_id: String },
    /// The transcript of a meeting, by its meeting chat id
    Transcript { meeting_chat_id: String },
    /// The join link of a meeting chat
    JoinUrl { chat: String },
}

#[derive(Subcommand)]
pub enum Cards {
    /// The cards of a message: their text, fields and buttons
    List {
        conversation: String,
        message_id: String,
    },
    /// Press a button of a card (its index from `cards list`), with field values
    Press {
        conversation: String,
        message_id: String,
        /// The button: its index, e.g. 2, or 2.1 for a button inside a shown card
        action: String,
        /// A field value: ID=VALUE (ids from `cards list`); fields left out keep their default
        #[arg(long = "input", value_name = "ID=VALUE")]
        inputs: Vec<String>,
    },
}

#[derive(Args)]
pub struct Translate {
    pub conversation: String,
    #[arg(required = true)]
    pub message_ids: Vec<String>,
    /// The language code to translate into, e.g. en, de, tr
    #[arg(long)]
    pub to: String,
}

#[derive(Args)]
pub struct Copilot {
    pub chat: String,
    pub prompt: String,
}

#[derive(Args)]
pub struct Watch {
    /// How long to watch
    #[arg(long, default_value_t = 60)]
    pub seconds: u64,
    /// Only events of these conversations
    #[arg(long = "conversation")]
    pub conversations: Vec<String>,
    /// Also follow the presence of these people
    #[arg(long = "presence", value_name = "USER_ID")]
    pub presence: Vec<String>,
}
