//! Naming a conversation: its id, or a piece of its title. The sidebar rusty-teams caches is the
//! phone book; an id that is not in it is taken as it is.

use serde_json::{Value, json};
use store::{Sidebar, Store};

use crate::connect::Engine;
use crate::out::Failure;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Chat { kind: String },
    Channel { team_id: String, team: String },
    /// An id the cache does not know, e.g. a meeting chat from the calendar.
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Target {
    pub id: String,
    pub title: String,
    pub kind: Kind,
}

impl Target {
    pub fn is_channel(&self) -> bool {
        match &self.kind {
            Kind::Channel { .. } => true,
            Kind::Chat { .. } => false,
            Kind::Unknown => looks_like_channel(&self.id),
        }
    }

    pub fn json(&self) -> Value {
        match &self.kind {
            Kind::Chat { kind } => json!({"id": self.id, "title": self.title, "type": "chat", "kind": kind}),
            Kind::Channel { team_id, team } => json!({
                "id": self.id, "title": self.title, "type": "channel", "team_id": team_id, "team": team,
            }),
            Kind::Unknown => json!({"id": self.id, "type": if self.is_channel() { "channel" } else { "chat" }}),
        }
    }
}

/// Channel threads are `@thread.tacv2` (and older `@thread.skype`); chats are `@thread.v2`,
/// `@unq.gbl.spaces` or Notes' `48:notes`.
fn looks_like_channel(id: &str) -> bool {
    id.ends_with("@thread.tacv2") || id.ends_with("@thread.skype")
}

fn looks_like_id(text: &str) -> bool {
    text.starts_with("19:") || text.starts_with("48:") || text.contains("@thread") || text.contains("@unq")
}

fn all(sidebar: &Sidebar) -> Vec<Target> {
    let chats = sidebar.chats.iter().map(|chat| Target {
        id: chat.id.clone(),
        title: chat.display_title(),
        kind: Kind::Chat {
            kind: chat.kind.clone(),
        },
    });
    let channels = sidebar.teams.iter().flat_map(|entry| {
        entry.channels.iter().map(|channel| Target {
            id: channel.id.clone(),
            title: format!("{} / {}", entry.team.name, channel.name),
            kind: Kind::Channel {
                team_id: entry.team.id.clone(),
                team: entry.team.name.clone(),
            },
        })
    });
    chats.chain(channels).collect()
}

enum Found {
    One(Target),
    None,
    Many(Vec<Target>),
}

fn find(sidebar: &Sidebar, needle: &str) -> Found {
    let targets = all(sidebar);
    if let Some(exact) = targets.iter().find(|target| target.id == needle) {
        return Found::One(exact.clone());
    }
    let lower = needle.to_lowercase();
    let exact_title: Vec<Target> = targets
        .iter()
        .filter(|target| target.title.to_lowercase() == lower)
        .cloned()
        .collect();
    if exact_title.len() == 1 {
        return Found::One(exact_title.into_iter().next().unwrap_or_else(|| unreachable!()));
    }
    let matches: Vec<Target> = targets
        .into_iter()
        .filter(|target| target.title.to_lowercase().contains(&lower))
        .collect();
    match matches.len() {
        0 => Found::None,
        1 => Found::One(matches.into_iter().next().unwrap_or_else(|| unreachable!())),
        _ => Found::Many(matches),
    }
}

fn ambiguous(needle: &str, matches: &[Target]) -> Failure {
    let listed: Vec<String> = matches
        .iter()
        .take(12)
        .map(|target| format!("  {}  {}", target.id, target.title))
        .collect();
    Failure::usage(format!(
        "{} conversations match {needle:?}; name one by id:\n{}",
        matches.len(),
        listed.join("\n")
    ))
}

/// From the cache only.
pub fn resolve_cached(store: &Store, needle: &str) -> Result<Target, Failure> {
    let sidebar = store.sidebar()?;
    match find(&sidebar, needle) {
        Found::One(target) => Ok(target),
        Found::Many(matches) => Err(ambiguous(needle, &matches)),
        Found::None if looks_like_id(needle) => Ok(Target {
            id: needle.to_owned(),
            title: String::new(),
            kind: Kind::Unknown,
        }),
        Found::None => Err(Failure::usage(format!(
            "no chat or channel is called {needle:?}: list them with `teams chats list` and `teams channels list`"
        ))),
    }
}

/// From the cache, refreshing the chat and channel list once when the name is not in it.
pub async fn resolve(engine: &Engine, needle: &str) -> Result<Target, Failure> {
    let sidebar = engine.sidebar()?;
    if let Found::None = find(&sidebar, needle)
        && (sidebar.chats.is_empty() || !looks_like_id(needle))
    {
        engine.refresh_sidebar().await?;
    }
    resolve_cached(engine.store(), needle)
}

/// A team by id or name, or the team of a channel.
pub fn team(store: &Store, needle: &str) -> Result<(String, String), Failure> {
    let sidebar = store.sidebar()?;
    let lower = needle.to_lowercase();
    for entry in &sidebar.teams {
        if entry.team.id == needle || entry.channels.iter().any(|channel| channel.id == needle) {
            return Ok((entry.team.id.clone(), entry.team.name.clone()));
        }
    }
    let named: Vec<_> = sidebar
        .teams
        .iter()
        .filter(|entry| entry.team.name.to_lowercase().contains(&lower))
        .collect();
    match named.as_slice() {
        [one] => Ok((one.team.id.clone(), one.team.name.clone())),
        [] => match resolve_cached(store, needle)?.kind {
            Kind::Channel { team_id, team } => Ok((team_id, team)),
            _ => Err(Failure::usage(format!("no team is called {needle:?}: list them with `teams channels list`"))),
        },
        many => Err(Failure::usage(format!(
            "{} teams match {needle:?}: {}",
            many.len(),
            many.iter()
                .map(|entry| format!("{} ({})", entry.team.name, entry.team.id))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::{ChannelRecord, ChatRecord, SidebarTeam, TeamRecord, TeamRights};

    fn sidebar() -> Sidebar {
        let chat = |id: &str, title: &str| ChatRecord {
            id: id.to_owned(),
            kind: "oneOnOne".to_owned(),
            title: title.to_owned(),
            ..ChatRecord::default()
        };
        Sidebar {
            chats: vec![chat("19:a@unq.gbl.spaces", "Ada Lovelace"), chat("19:b@thread.v2", "Ada fans")],
            teams: vec![SidebarTeam {
                team: TeamRecord {
                    id: "team-1".to_owned(),
                    name: "Design".to_owned(),
                },
                channels: vec![ChannelRecord {
                    id: "19:general@thread.tacv2".to_owned(),
                    team_id: "team-1".to_owned(),
                    name: "General".to_owned(),
                    membership_type: None,
                    last_message_at: None,
                    unread: false,
                }],
                hidden: false,
                rights: TeamRights::default(),
                hidden_channel_ids: Vec::new(),
                notifications: Default::default(),
                mentions: Default::default(),
            }],
        }
    }

    #[test]
    fn an_id_a_unique_title_and_an_exact_title_each_name_one() {
        let sidebar = sidebar();
        assert!(matches!(find(&sidebar, "19:b@thread.v2"), Found::One(t) if t.title == "Ada fans"));
        assert!(matches!(find(&sidebar, "design / gen"), Found::One(t) if t.is_channel()));
        assert!(matches!(find(&sidebar, "ada fans"), Found::One(t) if t.id == "19:b@thread.v2"));
        assert!(matches!(find(&sidebar, "ada"), Found::Many(m) if m.len() == 2));
        assert!(matches!(find(&sidebar, "nobody"), Found::None));
    }

    #[test]
    fn an_unknown_id_keeps_its_kind_from_its_shape() {
        let channel = Target { id: "19:x@thread.tacv2".into(), title: String::new(), kind: Kind::Unknown };
        let chat = Target { id: "19:x@thread.v2".into(), title: String::new(), kind: Kind::Unknown };
        assert!(channel.is_channel());
        assert!(!chat.is_channel());
    }
}
