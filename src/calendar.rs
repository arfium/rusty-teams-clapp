//! `teams calendar`, `teams translate`, `teams copilot`, `teams watch`: the Outlook calendar
//! and transcripts as rusty-teams' agent source reads them (app-state agent_api/source.rs),
//! Teams' translation and Copilot, and its realtime socket (chatsvc `realtime`).

use std::collections::HashSet;
use std::time::Duration;

use chatsvc::{Attendee, Calendar as Outlook, EventKind, NewEvent, RealtimeEvent, Repeat, Reply, ShowAs, Transcripts, TranslationTrigger};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::cli::{Calendar, Copilot, Translate, Watch};
use crate::connect;
use crate::home::Home;
use crate::out::{Failure, Outcome, time, time_opt};
use crate::read::me;
use crate::send::parse_time;
use crate::target;
use crate::view;

fn window(from: Option<String>, to: Option<String>, days: i64) -> Result<(DateTime<Utc>, DateTime<Utc>), Failure> {
    let start = match from {
        Some(from) => parse_time(&from, "--from")?,
        None => Utc::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .map(|time| time.and_utc())
            .unwrap_or_else(Utc::now),
    };
    let end = match to {
        Some(to) => parse_time(&to, "--to")?,
        None => start + chrono::Duration::days(days),
    };
    if end <= start {
        return Err(Failure::usage("--to is not after --from"));
    }
    Ok((start, end))
}

pub async fn calendar(command: Calendar, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    let session = engine.remote().session().clone();
    let outlook = Outlook::new(&session);
    match command {
        Calendar::Meetings { from, to } => {
            let (start, end) = window(from, to, 8)?;
            let meetings: Vec<Value> = outlook
                .calendar_view(start, end)
                .await?
                .into_iter()
                .filter(|event| !event.cancelled)
                .map(|event| {
                    json!({
                        "event_id": event.object_id,
                        "title": event.subject,
                        "start": time(event.start),
                        "end": time(event.end),
                        "all_day": event.all_day,
                        "organizer": event.organizer_name,
                        "organizer_email": event.organizer_address,
                        "location": event.location,
                        "online": event.online,
                        "join_url": event.join_url,
                        "meeting_chat_id": event.thread_id,
                        "response": format!("{:?}", event.response),
                        "show_as": format!("{:?}", event.show_as),
                        "recurring": event.series,
                        "preview": event.body_preview,
                    })
                })
                .collect();
            Ok(json!({"from": time(start), "to": time(end), "meetings": meetings}))
        }
        Calendar::Availability { emails, from, to } => {
            let (start, end) = window(from, to, 1)?;
            let people: Vec<Value> = outlook
                .schedules(&emails, start, end)
                .await?
                .into_iter()
                .map(|schedule| {
                    json!({
                        "email": schedule.email,
                        "busy": schedule.busy.into_iter()
                            .map(|slot| json!({"start": time(slot.start), "end": time(slot.end), "status": slot.status}))
                            .collect::<Vec<_>>(),
                        "error": schedule.error,
                    })
                })
                .collect();
            Ok(json!({"from": time(start), "to": time(end), "people": people}))
        }
        Calendar::Create {
            subject,
            start,
            end,
            attendees,
            details,
        } => {
            let start = parse_time(&start, "--start")?;
            let end = parse_time(&end, "--end")?;
            if end <= start {
                return Err(Failure::usage("--end is not after --start"));
            }
            // As rusty-teams invites: the directory's name for each address, else the address.
            let mut invited = Vec::with_capacity(attendees.len());
            for address in attendees {
                let name = engine
                    .search_people(&address)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .find_map(|user| user.display_name)
                    .unwrap_or_else(|| address.clone());
                invited.push(Attendee { name, address });
            }
            let event = NewEvent {
                subject: subject.clone(),
                start,
                end,
                local_start: start.naive_utc(),
                local_end: end.naive_utc(),
                time_zone_name: None,
                attendees: invited,
                repeat: Repeat::Never,
                details,
                show_as: ShowAs::Busy,
            };
            let created = outlook.create_event(&event).await?;
            Ok(json!({"created": created.id, "subject": subject, "join_url": created.join_url}))
        }
        Calendar::Respond {
            event_id,
            reply,
            comment,
            silent,
        } => {
            let answer = match reply.as_str() {
                "accept" => Reply::Accept,
                "tentative" => Reply::Tentative,
                "decline" => Reply::Decline,
                other => return Err(Failure::usage(format!("{other:?}: use accept, tentative or decline"))),
            };
            outlook.respond(&event_id, None, answer, !silent, &comment).await?;
            Ok(json!({"event_id": event_id, "reply": reply}))
        }
        Calendar::Delete { event_id } => {
            outlook.delete_event(&event_id, None).await?;
            Ok(json!({"deleted": event_id}))
        }
        Calendar::Transcript { meeting_chat_id } => {
            let transcript = Transcripts::new(&session)
                .for_meeting_chat(&meeting_chat_id)
                .await
                .map_err(|error| Failure::failed(error.to_string()))?;
            let turns: Vec<Value> = transcript
                .turns
                .into_iter()
                .map(|turn| {
                    json!({"speaker": turn.speaker, "start_seconds": turn.start_seconds, "end_seconds": turn.end_seconds, "text": turn.text})
                })
                .collect();
            Ok(json!({
                "meeting_chat_id": transcript.meeting_thread_id,
                "recording": transcript.recording_name,
                "created_at": transcript.created_at,
                "turns": turns,
            }))
        }
        Calendar::JoinUrl { chat } => {
            let target = target::resolve(&engine, &chat).await?;
            let url = engine.meeting_join_url(&target.id).await?;
            Ok(json!({"chat": target.json(), "join_url": url}))
        }
    }
}

pub async fn translate(command: Translate, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    let target = target::resolve(&engine, &command.conversation).await?;
    let translations: Vec<Value> = engine
        .translate_messages(&target.id, &command.message_ids, &command.to, &TranslationTrigger::OnDemand)
        .await?
        .into_iter()
        .map(|translation| {
            json!({
                "message_id": translation.message_id,
                "status": format!("{:?}", translation.status),
                "text": translation.content_html.as_deref().map(store::plain_text),
                "subject": translation.subject,
            })
        })
        .collect();
    Ok(json!({"conversation": target.json(), "to": command.to, "translations": translations}))
}

pub async fn copilot(command: Copilot, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    let target = target::resolve(&engine, &command.chat).await?;
    let answer = engine.ask_copilot(&target.id, &command.prompt).await?;
    Ok(json!({"chat": target.json(), "answer": store::plain_text(&answer), "html": answer}))
}

fn line(value: Value) {
    println!("{value}");
}

/// `teams watch`: one JSON line per event until --seconds pass.
pub async fn watch(command: Watch, home: &Home) -> Result<(), Failure> {
    line(json!({"event": "watching", "until": time(Utc::now() + chrono::Duration::seconds(command.seconds as i64))}));
    events(home, &command.conversations, &command.presence, command.seconds, false, &mut line).await?;
    line(json!({"event": "done", "at": time_opt(Some(Utc::now()))}));
    Ok(())
}

/// Teams' realtime socket for `seconds`. A new or changed message is fetched into the cache
/// and handed over whole; typing and presence pass as they come. With `first_message`, it
/// returns once a message event was handed over (MCP's `wait_for_event`).
pub async fn events(
    home: &Home,
    conversations: &[String],
    presence: &[String],
    seconds: u64,
    first_message: bool,
    sink: &mut (dyn FnMut(Value) + Send),
) -> Result<(), Failure> {
    let engine = connect::engine(home).await?;
    let session = engine.remote().session().clone();
    let mut wanted = HashSet::new();
    for conversation in conversations {
        wanted.insert(target::resolve(&engine, conversation).await?.id);
    }
    let me = me(&engine);
    // Upstream subscribes watched people once the socket names its endpoint (presence.rs).
    if !presence.is_empty() {
        engine.watch_presence(presence).await?;
    }
    let mut realtime = chatsvc::Realtime::start(&session).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let wants = |id: &str| wanted.is_empty() || wanted.contains(id);
    loop {
        let event = tokio::select! {
            event = realtime.recv() => event,
            _ = tokio::time::sleep_until(deadline) => break,
        };
        let Some(event) = event else {
            sink(json!({"event": "disconnected"}));
            break;
        };
        match event {
            RealtimeEvent::Message(message) => {
                let Some(conversation_id) = message.conversation_id.clone() else { continue };
                if !wants(&conversation_id) || !matches!(message.kind, EventKind::NewMessage | EventKind::MessageUpdate) {
                    continue;
                }
                let channel = target::resolve_cached(engine.store(), &conversation_id)
                    .map(|target| target.is_channel())
                    .unwrap_or(false);
                match engine.fetch_newer(&conversation_id).await {
                    Ok(delta) => {
                        for (kind, records) in [("new_message", &delta.added), ("message_changed", &delta.updated)] {
                            for record in records {
                                sink(json!({
                                    "event": kind,
                                    "conversation_id": conversation_id,
                                    "message": view::message(record, me.as_deref(), channel),
                                }));
                            }
                        }
                    }
                    Err(_) => sink(json!({
                        "event": "message",
                        "conversation_id": conversation_id,
                        "message_id": message.message_id,
                        "received_at": time(message.received_at),
                    })),
                }
                if first_message {
                    break;
                }
            }
            RealtimeEvent::Typing(typing) if wants(&typing.conversation_id) => sink(json!({
                "event": "typing",
                "conversation_id": typing.conversation_id,
                "user_id": typing.user_id,
                "name": typing.display_name,
                "active": typing.active,
            })),
            RealtimeEvent::Presence(updates) => {
                for update in updates {
                    sink(json!({"event": "presence", "user_id": update.user_id, "availability": update.availability, "activity": update.activity}));
                }
            }
            RealtimeEvent::Endpoint(endpoint) => {
                if !presence.is_empty() {
                    let _ = engine.presence_endpoint(endpoint).await;
                }
            }
            RealtimeEvent::Status(status) => {
                sink(json!({"event": "connection", "state": format!("{:?}", status.kind).to_lowercase(), "detail": status.detail}))
            }
            _ => {}
        }
    }
    realtime.stop().await;
    Ok(())
}
