//! `teams read`: messages and feeds. Network first (the engine's own fetch into the cache),
//! then the cache, the way rusty-teams' MCP server reads.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use store::RecentScope;

use crate::cli::Read;
use crate::connect::{self, Engine};
use crate::home::Home;
use crate::out::{Failure, Outcome, time, time_opt};
use crate::target::{self, Target};
use crate::view;

const MAX_LIMIT: usize = 500;
const REFRESH_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REFRESHED: usize = 20;

pub fn me(engine: &Engine) -> Option<String> {
    engine
        .me()
        .map(|me| me.user_id)
        .or_else(|| engine.store().meta("me_user_id").ok().flatten())
}

pub async fn run(command: Read, home: &Home) -> Outcome {
    match command {
        Read::Messages {
            conversation,
            limit,
            before,
            cached,
        } => {
            let engine = connect::engine(home).await?;
            let target = target::resolve(&engine, &conversation).await?;
            messages(&engine, &target, limit.clamp(1, MAX_LIMIT), before, cached.cached).await
        }
        Read::Thread {
            channel,
            root_message_id,
            cached,
        } => {
            let engine = connect::engine(home).await?;
            let target = target::resolve(&engine, &channel).await?;
            if !target.is_channel() {
                return Err(Failure::usage("threads are in channels; in a chat use `read messages`"));
            }
            if !cached.cached {
                engine.refresh_thread(&target.id, &root_message_id).await?;
            }
            let me = me(&engine);
            let thread: Vec<Value> = engine
                .store()
                .thread_messages(&target.id, &root_message_id)?
                .iter()
                .map(|record| view::message(record, me.as_deref(), true))
                .collect();
            if thread.is_empty() {
                return Err(Failure::failed(format!("no thread {root_message_id} in {}", target.id)));
            }
            Ok(json!({"conversation": target.json(), "root_message_id": root_message_id, "messages": thread}))
        }
        Read::Message {
            conversation,
            message_id,
        } => {
            let engine = connect::engine(home).await?;
            let target = target::resolve(&engine, &conversation).await?;
            let record = match engine.refresh_message(&target.id, &message_id).await {
                Ok(Some(record)) => Some(record),
                _ => engine
                    .store()
                    .messages_by_id(&target.id, std::slice::from_ref(&message_id))?
                    .remove(&message_id),
            };
            let record = record.ok_or_else(|| Failure::failed(format!("no message {message_id} in {}", target.id)))?;
            let mut answer = view::message(&record, me(&engine).as_deref(), target.is_channel());
            answer["conversation"] = target.json();
            answer["link"] = json!(engine.message_link(&target.id, &message_id).await.ok());
            Ok(answer)
        }
        Read::Around { chat, message_id } => {
            let engine = connect::engine(home).await?;
            let target = target::resolve(&engine, &chat).await?;
            if target.is_channel() {
                return Err(Failure::usage("`read around` is for chats; in a channel read the post's thread"));
            }
            let page = engine.load_window(&target.id, &message_id).await?;
            let me = me(&engine);
            let messages: Vec<Value> = page
                .records
                .iter()
                .map(|record| view::message(record, me.as_deref(), false))
                .collect();
            Ok(json!({
                "conversation": target.json(),
                "around": message_id,
                "messages": messages,
                "from": time_opt(page.oldest),
                "to": time_opt(page.newest),
            }))
        }
        Read::Receipts { chat, limit } => {
            let engine = connect::engine(home).await?;
            let target = target::resolve(&engine, &chat).await?;
            engine.fetch_newer(&target.id).await?;
            engine.refresh_receipts(&target.id).await?;
            let me = me(&engine).ok_or_else(|| Failure::failed("your own user id is not known yet"))?;
            let mine: Vec<store::MessageRecord> = engine
                .store()
                .messages(&target.id, None, 200)?
                .into_iter()
                .filter(|record| record.sender_id.as_deref() == Some(me.as_str()) && !record.deleted)
                .collect();
            let receipts: Vec<Value> = mine
                .iter()
                .rev()
                .take(limit)
                .map(|record| {
                    let state = match engine.receipt_state_for(record) {
                        teams_core::ReceiptState::Sent => json!({"state": "sent"}),
                        teams_core::ReceiptState::Read { readers, total_others } => json!({
                            "state": "read",
                            "read_by": readers.iter().map(|reader| json!({"name": reader.name, "at": time(reader.at)})).collect::<Vec<_>>(),
                            "others": total_others,
                        }),
                        teams_core::ReceiptState::Unknown => json!({"state": "unknown"}),
                    };
                    json!({"message_id": record.message_id, "time": time(record.created_at), "text": teams_core::readable_text(record), "receipt": state})
                })
                .collect();
            Ok(json!({"conversation": target.json(), "messages": receipts}))
        }
        Read::Recent {
            hours,
            unread,
            limit,
            cached,
        } => recent(home, hours, unread, limit.clamp(1, MAX_LIMIT), cached.cached).await,
        Read::Activity { limit, unread } => {
            let engine = connect::engine(home).await?;
            engine.refresh_activity().await;
            let Some(snapshot) = teams_core::stored_activity_feed(engine.store()) else {
                return Ok(json!({"activity": []}));
            };
            let items: Vec<Value> = snapshot
                .items
                .iter()
                .filter(|item| !unread || !snapshot.is_read(item))
                .take(limit)
                .map(|item| {
                    json!({
                        "message_id": item.message_id,
                        "type": item.activity_type,
                        "subtype": item.activity_subtype,
                        "conversation_id": item.source_thread_id,
                        "source_message_id": item.source_message_id,
                        "thread_root_id": item.source_reply_chain_id,
                        "from": item.source_user_name,
                        "from_id": item.source_user_id,
                        "conversation": item.thread_topic,
                        "preview": item.preview,
                        "count": item.count,
                        "time": DateTime::from_timestamp_millis(item.timestamp_ms).map(time),
                        "read": snapshot.is_read(item),
                    })
                })
                .collect();
            Ok(json!({"activity": items}))
        }
        Read::Pinned { conversation } => {
            let engine = connect::engine(home).await?;
            let target = target::resolve(&engine, &conversation).await?;
            let pins = engine.chat_pins(&target.id).await?;
            let ids: Vec<String> = pins.iter().map(|pin| pin.message_id.clone()).collect();
            let mut cached = engine.store().messages_by_id(&target.id, &ids)?;
            let me = me(&engine);
            let pinned: Vec<Value> = pins
                .into_iter()
                .map(|pin| {
                    json!({
                        "message_id": pin.message_id,
                        "pinned_at": time_opt(pin.pinned_at),
                        "parent_id": pin.parent_id,
                        "message": cached.remove(&pin.message_id)
                            .map(|record| view::message(&record, me.as_deref(), target.is_channel())),
                    })
                })
                .collect();
            Ok(json!({"conversation": target.json(), "pinned": pinned}))
        }
        Read::Saved => {
            let engine = connect::engine(home).await?;
            let saved: Vec<Value> = engine
                .list_saved()
                .await?
                .into_iter()
                .map(|saved| {
                    json!({
                        "conversation_id": saved.conversation_id,
                        "message_id": saved.message_id,
                        "root_id": saved.root_id,
                        "sender": saved.author_name,
                        "sender_id": saved.author_id,
                        "text": saved.preview,
                        "saved_at": time(saved.saved_at),
                        "conversation": saved.topic,
                    })
                })
                .collect();
            Ok(json!({"saved": saved}))
        }
        Read::Calls => {
            let engine = connect::engine(home).await?;
            let calls: Vec<Value> = engine
                .list_call_logs()
                .await?
                .into_iter()
                .map(|call| {
                    json!({
                        "call_id": call.call_id,
                        "started_at": time(call.started_at),
                        "duration_seconds": call.duration_seconds,
                        "direction": format!("{:?}", call.direction).to_lowercase(),
                        "outcome": format!("{:?}", call.outcome).to_lowercase(),
                        "meeting": call.is_meeting,
                        "with": call.peer_name,
                        "with_id": call.peer_id,
                        "conversation_id": call.thread_id,
                    })
                })
                .collect();
            Ok(json!({"calls": calls}))
        }
        Read::Scheduled => {
            let engine = connect::engine(home).await?;
            let scheduled: Vec<Value> = engine
                .scheduled_messages()
                .await?
                .into_iter()
                .map(|draft| {
                    json!({
                        "id": draft.id,
                        "conversation_id": draft.inner_thread_id,
                        "send_at": time(draft.send_at),
                        "text": store::plain_text(&draft.html),
                        "state": draft.delivery_state,
                    })
                })
                .collect();
            Ok(json!({"scheduled": scheduled}))
        }
    }
}

async fn messages(
    engine: &Engine,
    target: &Target,
    limit: usize,
    before: Option<String>,
    cached: bool,
) -> Outcome {
    let store = engine.store();
    if !cached {
        engine.fetch_newer(&target.id).await?;
    }
    let before_time = match &before {
        Some(message_id) => Some(
            store
                .messages_by_id(&target.id, std::slice::from_ref(message_id))?
                .remove(message_id)
                .ok_or_else(|| Failure::usage(format!("unknown --before message {message_id}")))?
                .created_at,
        ),
        None => None,
    };
    let mut records = store.messages(&target.id, before_time, limit)?;
    // Older history is in the cache only once it was loaded: page back until there is enough.
    while !cached && records.len() < limit {
        match engine.load_older(&target.id).await {
            Ok(older) if !older.is_empty() => records = store.messages(&target.id, before_time, limit)?,
            _ => break,
        }
    }
    let me = me(engine);
    let messages: Vec<Value> = records
        .iter()
        .map(|record| view::message(record, me.as_deref(), target.is_channel()))
        .collect();
    let older = records.first().map(|record| record.message_id.clone());
    Ok(json!({
        "conversation": target.json(),
        "messages": messages,
        "older_than": older,
    }))
}

struct Candidate {
    id: String,
    title: String,
    channel: bool,
    last_message_at: Option<DateTime<Utc>>,
    after: DateTime<Utc>,
}

async fn recent(home: &Home, hours: u32, unread: bool, limit: usize, cached: bool) -> Outcome {
    let since = Utc::now() - chrono::Duration::hours(i64::from(hours));
    let engine = if cached {
        None
    } else {
        let engine = connect::engine(home).await?;
        engine.refresh_sidebar().await?;
        Some(engine)
    };
    let store = match &engine {
        Some(engine) => engine.store().clone(),
        None => connect::open_store(home)?,
    };
    let sidebar = store.sidebar()?;
    let mut candidates: Vec<Candidate> = Vec::new();
    for chat in &sidebar.chats {
        if unread && !chat.unread {
            continue;
        }
        let after = match chat.last_read_at.filter(|_| unread) {
            Some(read) => since.max(read),
            None => since,
        };
        candidates.push(Candidate {
            id: chat.id.clone(),
            title: chat.display_title(),
            channel: false,
            last_message_at: chat.last_message_at,
            after,
        });
    }
    for entry in &sidebar.teams {
        for channel in &entry.channels {
            if unread && !channel.unread {
                continue;
            }
            candidates.push(Candidate {
                id: channel.id.clone(),
                title: format!("{} / {}", entry.team.name, channel.name),
                channel: true,
                last_message_at: channel.last_message_at,
                after: since,
            });
        }
    }
    if let Some(engine) = &engine {
        // Upstream's refresh_stale: conversations whose last message is newer than the newest
        // cached one, most recent first.
        let mut stale: Vec<(DateTime<Utc>, &str)> = candidates
            .iter()
            .filter_map(|candidate| {
                let last = candidate.last_message_at.filter(|time| *time > since)?;
                let newest = store.messages(&candidate.id, None, 1).ok()?.first().map(|record| record.created_at);
                newest.is_none_or(|stored| last > stored).then_some((last, candidate.id.as_str()))
            })
            .collect();
        stale.sort_by(|left, right| right.0.cmp(&left.0));
        for (_, id) in stale.into_iter().take(MAX_REFRESHED) {
            let _ = tokio::time::timeout(REFRESH_TIMEOUT, engine.fetch_newer(id)).await;
        }
    }
    let scopes: Vec<RecentScope> = candidates
        .iter()
        .map(|candidate| RecentScope {
            conversation_id: candidate.id.clone(),
            after: candidate.after,
        })
        .collect();
    let records = store.recent_messages(&scopes, None, limit)?;
    let by_id: HashMap<&str, &Candidate> = candidates.iter().map(|candidate| (candidate.id.as_str(), candidate)).collect();
    let me = engine
        .as_ref()
        .and_then(|engine| me(engine))
        .or_else(|| store.meta("me_user_id").ok().flatten());
    let messages: Vec<Value> = records
        .iter()
        .filter_map(|record| {
            let candidate = by_id.get(record.conversation_id.as_str())?;
            let mut view = view::message(record, me.as_deref(), candidate.channel);
            view["conversation_id"] = json!(record.conversation_id);
            view["conversation"] = json!(candidate.title);
            Some(view)
        })
        .collect();
    Ok(json!({"since": time(since), "messages": messages}))
}
