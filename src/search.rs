//! `teams search` and `teams people`: the cache's full-text index (store `search.rs`), Teams'
//! own server search (Substrate, as the web client's search box uses it), and the directory.

use chatsvc::substrate_search::{MessageFilter, QueryRequest, QueryScope, SearchSession};
use serde_json::{Value, json};

use crate::cli::{People, Search};
use crate::connect;
use crate::home::Home;
use crate::out::{Failure, Outcome, time, time_opt};
use crate::target;

fn strip_highlights(text: &str) -> String {
    text.replace([teams_core::HIGHLIGHT_START, teams_core::HIGHLIGHT_END], "")
}

fn scope(name: &str) -> Result<QueryScope, Failure> {
    Ok(match name {
        "all" => QueryScope::All,
        "messages" => QueryScope::Messages,
        "people" => QueryScope::People,
        "chats" => QueryScope::Chats,
        "channels" => QueryScope::Channels,
        "files" => QueryScope::Files,
        other => {
            return Err(Failure::usage(format!(
                "--scope {other:?}: use all, messages, people, chats, channels or files"
            )));
        }
    })
}

pub async fn search(command: Search, home: &Home) -> Outcome {
    match command {
        Search::Messages {
            query,
            conversation,
            limit,
        } => {
            let store = connect::open_store(home)?;
            let titles = titles(&store)?;
            let hits = match conversation {
                Some(conversation) => {
                    let target = target::resolve_cached(&store, &conversation)?;
                    store.search_messages(&query, Some(&target.id), limit)?
                }
                None => store.search_messages(&query, None, limit)?,
            };
            let hits: Vec<Value> = hits
                .into_iter()
                .map(|hit| {
                    json!({
                        "conversation_id": hit.conversation_id,
                        "conversation": titles.get(&hit.conversation_id),
                        "message_id": hit.message_id,
                        "sender": hit.sender_name,
                        "time": time(hit.created_at),
                        "snippet": strip_highlights(&hit.snippet),
                    })
                })
                .collect();
            Ok(json!({"hits": hits, "note": "cached messages only; `teams search server` searches all history"}))
        }
        Search::Chats { query, limit } => {
            let store = connect::open_store(home)?;
            let hits: Vec<Value> = store
                .search_conversations(&query, limit)?
                .into_iter()
                .map(|hit| json!({"id": hit.conversation_id, "title": hit.title}))
                .collect();
            Ok(json!({"conversations": hits}))
        }
        Search::Server {
            query,
            scope: scope_name,
            conversation,
            mentions_me,
            with_files,
            from,
        } => {
            let scope = scope(&scope_name)?;
            let engine = connect::engine(home).await?;
            let mut filters = Vec::new();
            if let Some(conversation) = conversation {
                let target = target::resolve(&engine, &conversation).await?;
                filters.push(MessageFilter::InChat { thread_id: target.id });
            }
            if mentions_me {
                filters.push(MessageFilter::MentionsMe);
            }
            if with_files {
                filters.push(MessageFilter::HasAttachment);
            }
            let session = SearchSession::new();
            engine.server_search_init(&session).await?;
            let request = QueryRequest::new(query, scope).with_filters(filters).page(from);
            let results = engine.server_query(&session, &request).await?;
            let page = |total: u64, more: bool, items: Vec<Value>| json!({"total": total, "more": more, "items": items});
            Ok(json!({
                "messages": page(results.messages.total, results.messages.more_available, results.messages.items.into_iter().map(|message| json!({
                    "conversation_id": message.conversation_id,
                    "message_id": message.message_id,
                    "thread_root_id": message.root_message_id,
                    "time": time_opt(message.sent_at),
                    "sender": message.sender_name,
                    "sender_email": message.sender_address,
                    "text": message.preview,
                    "summary": message.highlighted_summary.as_deref().map(strip_highlights),
                    "conversation_type": message.thread_type,
                    "read": message.is_read,
                    "mentions_me": message.is_mentioned,
                    "has_files": message.has_attachments,
                })).collect()),
                "people": page(results.people.total, results.people.more_available, results.people.items.into_iter().map(person).collect()),
                "chats": page(results.chats.total, results.chats.more_available, results.chats.items.into_iter().map(|chat| json!({
                    "id": chat.thread_id,
                    "title": chat.name,
                    "kind": chat.thread_type,
                    "last_message_at": time_opt(chat.last_message_at),
                    "members": chat.total_members,
                })).collect()),
                "channels": page(results.channels.total, results.channels.more_available, results.channels.items.into_iter().map(|channel| json!({
                    "id": channel.thread_id,
                    "name": channel.name,
                    "team": channel.team_name,
                    "team_id": channel.team_id,
                })).collect()),
                "files": page(results.files.total, results.files.more_available, results.files.items.into_iter().map(|file| json!({
                    "name": file.name,
                    "size": file.size,
                    "url": file.url,
                    "author": file.author,
                    "modified_at": time_opt(file.modified_at),
                })).collect()),
                "next_from": from + 25,
            }))
        }
    }
}

fn person(person: chatsvc::substrate_search::SearchPerson) -> Value {
    json!({
        "user_id": person.user_id,
        "name": person.display_name,
        "emails": person.email_addresses,
        "upn": person.user_principal_name,
        "job_title": person.job_title,
        "department": person.department,
        "company": person.company_name,
        "office": person.office_location,
    })
}

fn titles(store: &store::Store) -> Result<std::collections::HashMap<String, String>, Failure> {
    let sidebar = store.sidebar()?;
    let mut titles: std::collections::HashMap<String, String> =
        sidebar.chats.iter().map(|chat| (chat.id.clone(), chat.display_title())).collect();
    for entry in sidebar.teams {
        for channel in entry.channels {
            titles.insert(channel.id, format!("{} / {}", entry.team.name, channel.name));
        }
    }
    Ok(titles)
}

pub fn presence_json(presence: Option<teams_core::Presence>) -> Value {
    match presence {
        Some(presence) => json!({
            "availability": format!("{:?}", presence.availability),
            "activity": presence.activity.map(|activity| format!("{activity:?}")),
        }),
        None => Value::Null,
    }
}

pub async fn people(command: People, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    match command {
        People::Search { query } => {
            let people: Vec<Value> = engine
                .search_people(&query)
                .await?
                .into_iter()
                .map(|user| {
                    json!({
                        "user_id": user.id,
                        "name": user.display_name,
                        "email": user.mail,
                        "upn": user.user_principal_name,
                        "job_title": user.job_title,
                        "department": user.department,
                    })
                })
                .collect();
            Ok(json!({"people": people}))
        }
        People::Show { user_id } => {
            let profile = engine.person_profile(&user_id).await?;
            let org = |person: &teams_core::OrgPerson| {
                json!({"user_id": person.id, "name": person.display_name, "job_title": person.job_title})
            };
            Ok(json!({
                "user_id": profile.user_id,
                "name": profile.display_name,
                "job_title": profile.job_title,
                "department": profile.department,
                "company": profile.company,
                "office": profile.office_location,
                "email": profile.email,
                "work_phones": profile.work_phones,
                "mobile_phone": profile.mobile_phone,
                "manager": profile.manager.as_ref().map(org),
                "direct_reports": profile.direct_reports.iter().map(org).collect::<Vec<_>>(),
                "time_zone": profile.time_zone,
                "availability": profile.availability.map(|availability| format!("{availability:?}")),
                "status_message": profile.status_message,
                "out_of_office": profile.out_of_office,
                "work_location": profile.work_location.map(|location| format!("{location:?}")),
            }))
        }
        People::Mentionable {
            conversation,
            query,
            limit,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            let candidates: Vec<Value> = engine
                .mention_candidates(&target.id, &query, limit)
                .await?
                .into_iter()
                .map(|candidate| match candidate {
                    teams_core::MentionCandidate::Person(person) => json!({
                        "type": "person", "mention": format!("{}={}", person.user_id, person.display_name),
                        "name": person.display_name, "email": person.mail, "job_title": person.job_title,
                    }),
                    teams_core::MentionCandidate::Channel { channel_id, name } => {
                        json!({"type": "channel", "mention": format!("channel:{channel_id}={name}"), "name": name})
                    }
                    teams_core::MentionCandidate::Team { team_id, name } => {
                        json!({"type": "team", "mention": format!("team:{team_id}={name}"), "name": name})
                    }
                    teams_core::MentionCandidate::Everyone { .. } => {
                        json!({"type": "everyone", "mention": "everyone=Everyone", "name": "Everyone"})
                    }
                    teams_core::MentionCandidate::Tag { tag_id, name, member_count } => json!({
                        "type": "tag", "mention": format!("tag:{tag_id}={name}"), "name": name, "members": member_count,
                    }),
                })
                .collect();
            Ok(json!({"conversation": target.json(), "candidates": candidates}))
        }
        People::Photo { user_id, out } => {
            engine.fetch_avatars(std::slice::from_ref(&user_id)).await?;
            let avatar = engine
                .avatar(&user_id)
                .ok_or_else(|| Failure::failed(format!("{user_id} has no profile picture")))?;
            let extension = match avatar.content_type.as_str() {
                "image/png" => "png",
                "image/gif" => "gif",
                _ => "jpg",
            };
            let name: String = user_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            let path = if out.is_dir() { out.join(format!("{name}.{extension}")) } else { out };
            std::fs::write(&path, &avatar.bytes)?;
            Ok(json!({"saved": path.display().to_string(), "type": avatar.content_type}))
        }
        People::Presence { user_ids } => {
            engine.refresh_presence(&user_ids).await?;
            let people: Vec<Value> = user_ids
                .iter()
                .map(|user_id| json!({"user_id": user_id, "presence": presence_json(engine.presence(user_id))}))
                .collect();
            Ok(json!({"presence": people}))
        }
    }
}
