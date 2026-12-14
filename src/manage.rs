//! `teams mark`, `teams manage` and `teams status`: read state, chat and channel changes, and
//! your own presence, each one engine call (core `actions.rs`, `message_actions.rs`,
//! `team_admin.rs`, `presence.rs`, `activity_sync.rs`).

use chatsvc::{ChannelPrivacy, ChatNotificationMode, DesktopNotifications, ForcedAvailability, ForcedKind, HistoryShare, StatusNote, WorkLocationKind};
use chrono::Utc;
use serde_json::json;
use store::{ChannelNotificationLevel, ChannelNotifications, MemberRecord};

use crate::cli::{Manage, Mark, Status};
use crate::connect::{self, Engine};
use crate::home::Home;
use crate::out::{Failure, Outcome};
use crate::send::parse_time;
use crate::target::{self, Kind, Target};

async fn chat(engine: &Engine, needle: &str) -> Result<Target, Failure> {
    let target = target::resolve(engine, needle).await?;
    if target.is_channel() {
        return Err(Failure::usage(format!("{} is a channel; this works on chats", target.id)));
    }
    Ok(target)
}

async fn channel(engine: &Engine, needle: &str) -> Result<Target, Failure> {
    let target = target::resolve(engine, needle).await?;
    if !target.is_channel() {
        return Err(Failure::usage(format!("{} is a chat; this works on channels", target.id)));
    }
    Ok(target)
}

fn cached_message(engine: &Engine, conversation_id: &str, message_id: &str) -> Result<Option<store::MessageRecord>, Failure> {
    Ok(engine
        .store()
        .messages_by_id(conversation_id, &[message_id.to_owned()])?
        .remove(message_id))
}

pub async fn mark(command: Mark, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    match command {
        Mark::Read { conversation } => {
            let target = target::resolve(&engine, &conversation).await?;
            engine.mark_read(&target.id).await?;
            Ok(json!({"read": target.json()}))
        }
        Mark::Unread { chat: needle, from } => {
            let target = chat(&engine, &needle).await?;
            match from {
                Some(message_id) => {
                    let record = match cached_message(&engine, &target.id, &message_id)? {
                        Some(record) => record,
                        None => engine
                            .refresh_message(&target.id, &message_id)
                            .await?
                            .ok_or_else(|| Failure::failed(format!("no message {message_id}")))?,
                    };
                    engine.mark_unread_from(&target.id, record.created_at).await?
                }
                None => engine.mark_unread(&target.id).await?,
            }
            Ok(json!({"unread": target.json()}))
        }
        Mark::AllChannelsRead => {
            engine.mark_all_channels_read().await?;
            Ok(json!({"read": "all channels"}))
        }
        Mark::Ack { chat: needle, message_id } => {
            let target = chat(&engine, &needle).await?;
            engine.ack_urgent_message(&target.id, &message_id).await?;
            Ok(json!({"acknowledged": message_id, "chat": target.json()}))
        }
        Mark::ActivityRead { message_id, all } => match (message_id, all) {
            (_, true) => {
                engine.mark_all_activity_read().await?;
                Ok(json!({"activity_read": "all"}))
            }
            (Some(message_id), false) => {
                engine.mark_activity_read(&message_id).await?;
                Ok(json!({"activity_read": message_id}))
            }
            (None, false) => Err(Failure::usage("name an activity message id, or pass --all")),
        },
        Mark::Mute { chat: needle } => {
            let target = chat(&engine, &needle).await?;
            engine.set_chat_muted(&target.id, true).await?;
            Ok(json!({"muted": true, "chat": target.json()}))
        }
        Mark::Unmute { chat: needle } => {
            let target = chat(&engine, &needle).await?;
            engine.set_chat_muted(&target.id, false).await?;
            Ok(json!({"muted": false, "chat": target.json()}))
        }
        Mark::Hide { chat: needle } => {
            let target = chat(&engine, &needle).await?;
            engine.hide_chat(&target.id).await?;
            Ok(json!({"hidden": true, "chat": target.json()}))
        }
        Mark::Unhide { chat: needle } => {
            let target = chat(&engine, &needle).await?;
            engine.unhide_chat(&target.id).await?;
            Ok(json!({"hidden": false, "chat": target.json()}))
        }
        Mark::Pin {
            conversation,
            message_id,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            engine.pin_message(&target.id, &message_id).await?;
            Ok(json!({"pinned": message_id, "conversation": target.json()}))
        }
        Mark::Unpin {
            conversation,
            message_id,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            let parent = cached_message(&engine, &target.id, &message_id)?.and_then(|record| record.reply_to_id);
            engine.unpin_message(&target.id, &message_id, parent.as_deref()).await?;
            Ok(json!({"unpinned": message_id, "conversation": target.json()}))
        }
        Mark::Save {
            conversation,
            message_id,
        } => save(&engine, &conversation, &message_id, true).await,
        Mark::Unsave {
            conversation,
            message_id,
        } => save(&engine, &conversation, &message_id, false).await,
        Mark::Follow {
            channel: needle,
            root_message_id,
        } => follow(&engine, &needle, &root_message_id, true).await,
        Mark::Unfollow {
            channel: needle,
            root_message_id,
        } => follow(&engine, &needle, &root_message_id, false).await,
    }
}

async fn save(engine: &Engine, conversation: &str, message_id: &str, saved: bool) -> Outcome {
    let target = target::resolve(engine, conversation).await?;
    let root = cached_message(engine, &target.id, message_id)?.and_then(|record| record.reply_to_id);
    engine.set_saved(&target.id, message_id, root.as_deref(), saved).await?;
    Ok(json!({"saved": saved, "message_id": message_id, "conversation": target.json()}))
}

async fn follow(engine: &Engine, needle: &str, root: &str, followed: bool) -> Outcome {
    let target = channel(engine, needle).await?;
    engine.set_post_followed(&target.id, root, followed).await?;
    Ok(json!({"following": followed, "root_message_id": root, "channel": target.json()}))
}

async fn names(engine: &Engine, user_ids: &[String]) -> Vec<MemberRecord> {
    let mut members = Vec::with_capacity(user_ids.len());
    for user_id in user_ids {
        let name = engine
            .person_profile(user_id)
            .await
            .ok()
            .and_then(|profile| profile.display_name)
            .unwrap_or_else(|| user_id.clone());
        members.push(MemberRecord {
            user_id: Some(user_id.clone()),
            display_name: name,
        });
    }
    members
}

fn history(value: &str) -> Result<HistoryShare, Failure> {
    match value {
        "none" => Ok(HistoryShare::None),
        "all" => Ok(HistoryShare::All),
        days => days
            .parse::<u32>()
            .map(HistoryShare::Days)
            .map_err(|_| Failure::usage(format!("--history {days:?}: use none, all or a number of days"))),
    }
}

pub async fn manage(command: Manage, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    match command {
        Manage::ChatCreate { user_ids, topic } => {
            let chat_id = match user_ids.as_slice() {
                [one] if topic.is_none() => engine.create_one_on_one(one).await?,
                _ => engine.create_group(&user_ids, topic.as_deref()).await?,
            };
            Ok(json!({"created": chat_id}))
        }
        Manage::Rename { chat: needle, topic } => {
            let target = chat(&engine, &needle).await?;
            engine.rename_chat(&target.id, &topic).await?;
            Ok(json!({"renamed": target.id, "topic": topic}))
        }
        Manage::Add {
            chat: needle,
            user_ids,
            history: share,
        } => {
            let target = chat(&engine, &needle).await?;
            let share = history(&share)?;
            let members = names(&engine, &user_ids).await;
            engine.add_chat_members(&target.id, &members, share).await?;
            Ok(json!({"added": user_ids, "chat": target.json()}))
        }
        Manage::Remove { chat: needle, user_id } => {
            let target = chat(&engine, &needle).await?;
            engine.remove_chat_member(&target.id, &user_id).await?;
            Ok(json!({"removed": user_id, "chat": target.json()}))
        }
        Manage::Leave { chat: needle } => {
            let target = chat(&engine, &needle).await?;
            engine.leave_chat(&target.id).await?;
            Ok(json!({"left": target.json()}))
        }
        Manage::ChannelCreate {
            team,
            name,
            description,
            private,
        } => {
            if engine.sidebar()?.teams.is_empty() {
                engine.refresh_sidebar().await?;
            }
            let (team_id, team_name) = target::team(engine.store(), &team)?;
            let privacy = if private { ChannelPrivacy::Private } else { ChannelPrivacy::Standard };
            engine.create_channel(&team_id, &name, &description, privacy).await?;
            Ok(json!({"created": name, "team_id": team_id, "team": team_name, "private": private}))
        }
        Manage::ChannelEdit {
            channel: needle,
            name,
            description,
        } => {
            let target = channel(&engine, &needle).await?;
            let current = engine.store().channel(&target.id)?.map(|record| record.name);
            let name = name
                .or(current)
                .ok_or_else(|| Failure::usage("--name: the channel's name is not cached"))?;
            engine.edit_channel(&target.id, &name, description.as_deref()).await?;
            Ok(json!({"edited": target.id, "name": name, "description": description}))
        }
        Manage::ChannelDelete { channel: needle } => {
            let target = channel(&engine, &needle).await?;
            engine.delete_channel(&target.id).await?;
            Ok(json!({"deleted": target.json()}))
        }
        Manage::FolderAdd { conversation, folder_id } => {
            let target = target::resolve(&engine, &conversation).await?;
            engine.move_to_folder(&target.id, &folder_id, None).await?;
            Ok(json!({"folder": folder_id, "added": target.json()}))
        }
        Manage::FolderRemove { conversation, folder_id } => {
            let target = target::resolve(&engine, &conversation).await?;
            engine.remove_from_folder(&target.id, &folder_id).await?;
            Ok(json!({"folder": folder_id, "removed": target.json()}))
        }
        Manage::ChannelPin { channel: needle } => {
            let target = channel(&engine, &needle).await?;
            engine.set_channel_pinned(&target.id, true).await?;
            Ok(json!({"pinned": true, "channel": target.json()}))
        }
        Manage::ChannelUnpin { channel: needle } => {
            let target = channel(&engine, &needle).await?;
            engine.set_channel_pinned(&target.id, false).await?;
            Ok(json!({"pinned": false, "channel": target.json()}))
        }
        Manage::ChannelShow { channel: needle } => {
            let target = channel(&engine, &needle).await?;
            engine.set_channel_shown(&target.id, true).await?;
            Ok(json!({"shown": true, "channel": target.json()}))
        }
        Manage::ChannelHide { channel: needle } => {
            let target = channel(&engine, &needle).await?;
            engine.set_channel_shown(&target.id, false).await?;
            Ok(json!({"shown": false, "channel": target.json()}))
        }
        Manage::TeamShow { team } => team_shown(&engine, &team, true).await,
        Manage::TeamHide { team } => team_shown(&engine, &team, false).await,
        Manage::ClearHistory { chat: needle } => {
            let target = chat(&engine, &needle).await?;
            engine.remove_chat_history(&target.id).await?;
            Ok(json!({"history_removed": target.json()}))
        }
        Manage::Picture { chat: needle, path } => {
            let target = chat(&engine, &needle).await?;
            let picture = teams_core::prepare_group_picture(&std::fs::read(&path)?)?;
            engine.set_chat_picture(&target.id, picture).await?;
            Ok(json!({"picture": path.display().to_string(), "chat": target.json()}))
        }
        Manage::Notify {
            conversation,
            level,
            replies,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            if let Kind::Chat { .. } | Kind::Unknown = target.kind
                && !target.is_channel()
            {
                let mode = match level.as_str() {
                    "all" => ChatNotificationMode::AllNewMessages,
                    "mute" | "off" => ChatNotificationMode::Mute,
                    other => return Err(Failure::usage(format!("a chat's level is all or mute, not {other:?}"))),
                };
                engine
                    .set_chat_notifications(&target.id, mode, DesktopNotifications::MatchAllChats)
                    .await?;
            } else {
                let level_value = match level.as_str() {
                    "all" | "banner" => ChannelNotificationLevel::BannerAndFeed,
                    "feed" | "mentions" => ChannelNotificationLevel::Feed,
                    "off" => ChannelNotificationLevel::Off,
                    other => {
                        return Err(Failure::usage(format!("a channel's level is all, feed or off, not {other:?}")));
                    }
                };
                engine
                    .set_channel_notifications(
                        &target.id,
                        ChannelNotifications {
                            level: level_value,
                            include_replies: replies,
                        },
                    )
                    .await?;
            }
            Ok(json!({"notifications": level, "replies": replies, "conversation": target.json()}))
        }
    }
}

async fn team_shown(engine: &Engine, team: &str, shown: bool) -> Outcome {
    if engine.sidebar()?.teams.is_empty() {
        engine.refresh_sidebar().await?;
    }
    let (team_id, name) = target::team(engine.store(), team)?;
    engine.set_team_shown(&team_id, shown).await?;
    Ok(json!({"shown": shown, "team_id": team_id, "team": name}))
}

fn forced(name: &str) -> Result<Option<ForcedKind>, Failure> {
    Ok(Some(match name {
        "available" => ForcedKind::Available,
        "busy" => ForcedKind::Busy,
        "dnd" | "do-not-disturb" => ForcedKind::DoNotDisturb,
        "brb" | "be-right-back" => ForcedKind::BeRightBack,
        "away" => ForcedKind::Away,
        "offline" | "appear-offline" => ForcedKind::Offline,
        "reset" | "auto" => return Ok(None),
        other => {
            return Err(Failure::usage(format!(
                "{other:?}: use available, busy, dnd, brb, away, offline or reset"
            )));
        }
    }))
}

pub async fn status(command: Status, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    match command {
        Status::Show => {}
        Status::Set { availability, until } => {
            let expires_at = until.as_deref().map(|until| parse_time(until, "--until")).transpose()?;
            let forced = forced(&availability)?.map(|kind| ForcedAvailability { kind, expires_at });
            engine.set_own_availability(forced).await?;
        }
        Status::Note {
            text,
            clear,
            show_when_messaged,
            until,
        } => {
            let note = match (text, clear) {
                (_, true) => None,
                (Some(text), false) => Some(StatusNote {
                    text,
                    show_when_messaged,
                    expires_at: until.as_deref().map(|until| parse_time(until, "--until")).transpose()?,
                }),
                (None, false) => return Err(Failure::usage("give the status message, or --clear")),
            };
            engine.set_own_status_note(note).await?;
        }
        Status::Location { location } => {
            // Teams sets a work location for the rest of the day.
            let end_of_day = (Utc::now().date_naive() + chrono::Days::new(1))
                .and_hms_opt(0, 0, 0)
                .map(|time| time.and_utc())
                .unwrap_or_else(Utc::now);
            let value = match location.as_str() {
                "office" => Some((WorkLocationKind::Office, end_of_day)),
                "remote" => Some((WorkLocationKind::Remote, end_of_day)),
                "clear" => None,
                other => return Err(Failure::usage(format!("{other:?}: use office, remote or clear"))),
            };
            engine.set_own_work_location(value).await?;
        }
    }
    let status = engine.refresh_own_status().await?;
    Ok(json!({
        "availability": status.availability,
        "activity": status.activity,
        "forced": status.forced.map(|forced| json!({
            "availability": format!("{:?}", forced.kind),
            "until": crate::out::time_opt(forced.expires_at),
        })),
        "note": status.note.map(|note| json!({
            "text": note.text,
            "show_when_messaged": note.show_when_messaged,
            "until": crate::out::time_opt(note.expires_at),
        })),
        "out_of_office": status.out_of_office,
        "out_of_office_note": status.out_of_office_note,
        "work_location": status.work_location.map(|location| format!("{location:?}")),
    }))
}
