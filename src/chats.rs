//! `teams chats` and `teams channels`: the sidebar rusty-teams syncs (sidebar_sync.rs), read
//! back from its cache.

use serde_json::{Value, json};
use teams_core::Remote;

use crate::cli::{Channels, Chats};
use crate::connect::{self, Engine};
use crate::home::Home;
use crate::out::{Failure, Outcome, time_opt};
use crate::target::{self, Kind};
use crate::view;

async fn engine_for(home: &Home, cached: bool) -> Result<std::sync::Arc<Engine>, Failure> {
    let engine = connect::engine(home).await?;
    if !cached {
        engine.refresh_sidebar().await?;
    }
    Ok(engine)
}

pub async fn chats(command: Chats, home: &Home) -> Outcome {
    match command {
        Chats::List {
            unread,
            kind,
            limit,
            all,
            full,
            cached,
        } => {
            let store = if cached.cached {
                connect::open_store(home)?
            } else {
                let engine = connect::engine(home).await?;
                if full {
                    engine.refresh_sidebar_full().await?;
                } else {
                    engine.refresh_sidebar().await?;
                }
                if all {
                    while engine.has_older_chats() {
                        if engine.load_older_chats().await? == 0 {
                            break;
                        }
                    }
                }
                engine.store().clone()
            };
            let sidebar = store.sidebar()?;
            let total = sidebar.chats.len();
            let chats: Vec<Value> = sidebar
                .chats
                .iter()
                .filter(|chat| !unread || chat.unread)
                .filter(|chat| kind.as_deref().is_none_or(|kind| chat.kind.eq_ignore_ascii_case(kind)))
                .take(limit)
                .map(|chat| view::chat(chat, false))
                .collect();
            Ok(json!({"chats": chats, "cached_chats": total}))
        }
        Chats::Show { chat, cached } => {
            let (store, link) = if cached.cached {
                (connect::open_store(home)?, None)
            } else {
                let engine = engine_for(home, false).await?;
                let target = target::resolve_cached(engine.store(), &chat)?;
                (engine.store().clone(), Some(teams_core::chat_link(&target.id)))
            };
            let target = target::resolve_cached(&store, &chat)?;
            let record = store
                .chat(&target.id)?
                .ok_or_else(|| Failure::usage(format!("{} is not a chat", target.id)))?;
            let mut answer = view::chat(&record, true);
            answer["link"] = json!(link);
            Ok(answer)
        }
        Chats::Members { chat, cached } => {
            let store = if cached.cached {
                connect::open_store(home)?
            } else {
                engine_for(home, false).await?.store().clone()
            };
            let target = target::resolve_cached(&store, &chat)?;
            let record = store
                .chat(&target.id)?
                .ok_or_else(|| Failure::usage(format!("{} is not a chat", target.id)))?;
            Ok(json!({"chat": target.id, "members": view::chat(&record, true)["members"]}))
        }
        Chats::Folders { cached } => {
            let engine = connect::engine(home).await?;
            if !cached.cached {
                engine.refresh_folders().await?;
            }
            let titles = titles(&engine)?;
            let folders: Vec<Value> = engine
                .chat_folders()?
                .into_iter()
                .map(|folder| {
                    json!({
                        "id": folder.id,
                        "name": folder.name,
                        "kind": format!("{:?}", folder.kind),
                        "conversations": folder.conversation_ids.iter()
                            .map(|id| json!({"id": id, "title": titles.get(id)}))
                            .collect::<Vec<_>>(),
                    })
                })
                .collect();
            Ok(json!({"folders": folders, "pinned_channels": engine.pinned_channels()?}))
        }
    }
}

fn titles(engine: &Engine) -> Result<std::collections::HashMap<String, String>, Failure> {
    let sidebar = engine.sidebar()?;
    let mut titles: std::collections::HashMap<String, String> = sidebar
        .chats
        .iter()
        .map(|chat| (chat.id.clone(), chat.display_title()))
        .collect();
    for entry in sidebar.teams {
        for channel in entry.channels {
            titles.insert(channel.id, format!("{} / {}", entry.team.name, channel.name));
        }
    }
    Ok(titles)
}

pub async fn channels(command: Channels, home: &Home) -> Outcome {
    match command {
        Channels::List {
            unread,
            hidden,
            cached,
        } => {
            let store = if cached.cached {
                connect::open_store(home)?
            } else {
                engine_for(home, false).await?.store().clone()
            };
            let teams: Vec<Value> = store
                .sidebar()?
                .teams
                .into_iter()
                .filter(|entry| hidden || !entry.hidden)
                .map(|entry| {
                    let channels: Vec<Value> = entry
                        .channels
                        .iter()
                        .filter(|channel| hidden || !entry.hidden_channel_ids.contains(&channel.id))
                        .filter(|channel| !unread || channel.unread)
                        .map(|channel| {
                            let mentions = entry.channel_mentions(&channel.id);
                            json!({
                                "id": channel.id,
                                "name": channel.name,
                                "membership": channel.membership_type,
                                "last_message_at": time_opt(channel.last_message_at),
                                "unread": channel.unread,
                                "mentions": mentions.personal + mentions.channel + mentions.team,
                                "notifications": entry.channel_notifications(&channel.id).level.key(),
                            })
                        })
                        .collect();
                    json!({
                        "id": entry.team.id,
                        "name": entry.team.name,
                        "hidden": entry.hidden,
                        "owner": entry.rights.owner,
                        "channels": channels,
                    })
                })
                .filter(|team| !unread || team["channels"].as_array().is_some_and(|list| !list.is_empty()))
                .collect();
            Ok(json!({"teams": teams}))
        }
        Channels::Show { channel } => {
            let engine = connect::engine(home).await?;
            let target = target::resolve(&engine, &channel).await?;
            let Kind::Channel { team_id, team } = target.kind.clone() else {
                return Err(Failure::usage(format!("{} is a chat, not a channel", target.id)));
            };
            let store = engine.store();
            let record = store.channel(&target.id)?;
            let mut tabs: Vec<Value> = Vec::new();
            for tab in store.channel_tabs(&target.id)? {
                let web_url = engine.channel_tab_web_url(&target.id, &tab.tab_id).await.ok().flatten();
                tabs.push(json!({"id": tab.tab_id, "name": tab.name, "app": tab.definition_id, "url": tab.open_url, "web_url": web_url}));
            }
            Ok(json!({
                "id": target.id,
                "name": record.as_ref().map(|channel| channel.name.clone()),
                "team_id": team_id,
                "team": team,
                "membership": record.as_ref().and_then(|channel| channel.membership_type.clone()),
                "description": engine.channel_description(&target.id).await.ok(),
                "member_count": engine.channel_member_count(&target.id).await.ok(),
                "link": engine.channel_link(&target.id).await.ok(),
                "team_link": engine.team_link(&team_id).await.ok(),
                "tabs": tabs,
            }))
        }
        Channels::Members { team_or_channel } => {
            let engine = connect::engine(home).await?;
            if engine.sidebar()?.teams.is_empty() {
                engine.refresh_sidebar().await?;
            }
            let (team_id, team) = target::team(engine.store(), &team_or_channel)?;
            let channel = target::resolve_cached(engine.store(), &team_or_channel)
                .ok()
                .filter(|target| target.is_channel());
            let members = match &channel {
                Some(channel) => engine.remote().channel_members(&team_id, &channel.id).await?,
                None => engine.team_members(&team_id).await?,
            };
            let members: Vec<Value> = members
                .into_iter()
                .map(|member| {
                    json!({
                        "user_id": member.user_id,
                        "name": member.display_name,
                        "email": member.email,
                        "roles": member.roles,
                        "tenant_id": member.tenant_id,
                    })
                })
                .collect();
            Ok(json!({
                "team_id": team_id,
                "team": team,
                "channel_id": channel.map(|channel| channel.id),
                "members": members,
            }))
        }
        Channels::Tags { team_or_channel } => {
            let engine = connect::engine(home).await?;
            if engine.sidebar()?.teams.is_empty() {
                engine.refresh_sidebar().await?;
            }
            let (team_id, team) = target::team(engine.store(), &team_or_channel)?;
            let tags: Vec<Value> = engine
                .team_tags(&team_id)
                .await?
                .into_iter()
                .map(|tag| json!({"id": tag.id, "name": tag.display_name, "member_count": tag.member_count}))
                .collect();
            Ok(json!({"team_id": team_id, "team": team, "tags": tags}))
        }
    }
}
