//! `teams send`, `teams edit`, `teams react`: the engine's own writes (core `actions.rs`,
//! `message_actions.rs`, `scheduled.rs`), routed the way rusty-teams routes an agent's message
//! (app/src/agent_direct.rs `route`): in a channel a reply goes into the thread of the message,
//! in a chat it is a quoted reply.

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use graph::{HostedImage, MessageExtras};
use serde_json::{Value, json};
use teams_core::MentionInput;

use crate::cli::{Body, Edit, React, Send};
use crate::connect::{self, Engine};
use crate::home::Home;
use crate::out::{Failure, Outcome, time};
use crate::read::me;
use crate::target::{self, Target};
use crate::view;

const MAX_IMAGE_BYTES: u64 = 4 * 1024 * 1024;

/// `teams mcp` speaks on stdin, so nothing else may read it there.
static STDIN_FORBIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn forbid_stdin() {
    STDIN_FORBIDDEN.store(true, std::sync::atomic::Ordering::SeqCst);
}

pub struct Text {
    pub html: String,
    pub mentions: Vec<MentionInput>,
}

pub fn text(body: &Body) -> Result<Text, Failure> {
    let raw = match body.text.as_deref() {
        Some("-") | None if STDIN_FORBIDDEN.load(std::sync::atomic::Ordering::SeqCst) => {
            return Err(Failure::usage("give the message text as an argument"));
        }
        Some("-") | None => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            text
        }
        Some(text) => text.to_owned(),
    };
    if raw.trim().is_empty() {
        return Err(Failure::usage("the message is empty"));
    }
    let html = if body.html {
        raw
    } else {
        teams_core::markdown_to_html(raw.trim_end())
    };
    let mentions = body
        .mentions
        .iter()
        .map(|mention| {
            let (user_id, name) = mention
                .split_once('=')
                .filter(|(id, name)| !id.is_empty() && !name.is_empty())
                .ok_or_else(|| Failure::usage(format!("--mention {mention:?}: use USER_ID=Display Name")))?;
            let name = name.trim_start_matches('@');
            Ok(match user_id.split_once(':') {
                Some(("channel", id)) => MentionInput::channel(id, name),
                Some(("team", id)) => MentionInput::team(id, name),
                Some(("tag", id)) => MentionInput::tag(id, name),
                _ if user_id == "everyone" => MentionInput::everyone("", name),
                _ => MentionInput::user(user_id, name),
            })
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    Ok(Text { html, mentions })
}

impl Text {
    /// An @everyone mention names its chat, known once the conversation is.
    fn bind(mut self, conversation_id: &str) -> Text {
        for mention in &mut self.mentions {
            if let graph::MentionTarget::Everyone { chat_id } = &mut mention.target {
                *chat_id = conversation_id.to_owned();
            }
        }
        self
    }
}

pub fn parse_time(text: &str, flag: &str) -> Result<DateTime<Utc>, Failure> {
    DateTime::parse_from_rfc3339(text)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|_| Failure::usage(format!("{flag} {text:?}: use RFC 3339, e.g. 2026-12-15T09:00:00+01:00")))
}

/// png, jpeg, gif or webp, read from the bytes like rusty-teams' MCP `sniff_image`.
fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn importance(value: Option<&str>) -> Result<Option<&'static str>, Failure> {
    match value {
        None | Some("normal") => Ok(None),
        Some("high") => Ok(Some("high")),
        Some("urgent") => Ok(Some("urgent")),
        Some(other) => Err(Failure::usage(format!("--importance {other:?}: use high or urgent"))),
    }
}

async fn extras(
    engine: &Engine,
    conversation_id: &str,
    files: &[PathBuf],
    images: &[PathBuf],
    importance: Option<&'static str>,
) -> Result<MessageExtras, Failure> {
    let mut extras = MessageExtras {
        importance,
        ..MessageExtras::default()
    };
    for path in images {
        let size = std::fs::metadata(path)?.len();
        if size > MAX_IMAGE_BYTES {
            return Err(Failure::usage(format!(
                "{} is larger than 4 MB: send it with --file",
                path.display()
            )));
        }
        let bytes = std::fs::read(path)?;
        let content_type = image_type(&bytes)
            .ok_or_else(|| Failure::usage(format!("{} is not a png, jpeg, gif or webp", path.display())))?;
        extras.images.push(HostedImage {
            content_type: content_type.to_owned(),
            bytes: Arc::new(bytes),
        });
    }
    for path in files {
        let bytes = std::fs::read(path)?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Failure::usage(format!("{} names no file", path.display())))?;
        extras.files.push(engine.upload_attachment(conversation_id, name, &bytes, |_| {}).await?);
    }
    Ok(extras)
}

fn sent(record: &store::MessageRecord, target: &Target, me: Option<&str>) -> Value {
    json!({
        "sent": true,
        "conversation": target.json(),
        "message": view::message(record, me, target.is_channel()),
    })
}

/// A user id, or an email address looked up in the directory.
async fn person_id(engine: &Engine, person: &str) -> Result<String, Failure> {
    if !person.contains('@') {
        return Ok(person.to_owned());
    }
    engine
        .search_people(person)
        .await?
        .into_iter()
        .find(|user| {
            [user.mail.as_deref(), user.user_principal_name.as_deref()]
                .into_iter()
                .flatten()
                .any(|address| address.eq_ignore_ascii_case(person))
        })
        .map(|user| user.id)
        .ok_or_else(|| Failure::failed(format!("nobody in the directory has the address {person}")))
}

pub async fn send(command: Send, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    match command {
        Send::Message {
            conversation,
            body,
            reply_to,
            subject,
            files,
            images,
            importance: level,
        } => {
            let text = text(&body)?;
            let target = target::resolve(&engine, &conversation).await?;
            let text = text.bind(&target.id);
            let extras = extras(&engine, &target.id, &files, &images, importance(level.as_deref())?).await?;
            let quoted = match &reply_to {
                Some(message_id) => engine
                    .store()
                    .messages_by_id(&target.id, std::slice::from_ref(message_id))?
                    .remove(message_id),
                None => None,
            };
            let record = match (target.is_channel(), reply_to) {
                (true, Some(message_id)) => {
                    if subject.is_some() {
                        return Err(Failure::usage("--subject is for a new channel post, not a reply"));
                    }
                    let root = quoted
                        .as_ref()
                        .and_then(|record| record.reply_to_id.clone())
                        .unwrap_or(message_id);
                    engine
                        .send_message_with_extras(&target.id, &text.html, Some(&root), &text.mentions, &extras)
                        .await?
                }
                (true, None) => {
                    engine
                        .post_to_channel_with_extras(&target.id, &text.html, subject.as_deref(), &text.mentions, &extras)
                        .await?
                }
                (false, reply_to) => {
                    if subject.is_some() {
                        return Err(Failure::usage("--subject is for a channel post"));
                    }
                    match reply_to {
                        Some(message_id) => {
                            engine
                                .reply_to_with_extras(&target.id, &message_id, &text.html, &text.mentions, &extras)
                                .await?
                        }
                        None => {
                            engine
                                .send_message_with_extras(&target.id, &text.html, None, &text.mentions, &extras)
                                .await?
                        }
                    }
                }
            };
            Ok(sent(&record, &target, me(&engine).as_deref()))
        }
        Send::Direct { person, body } => {
            let text = text(&body)?;
            let user_id = person_id(&engine, &person).await?;
            let chat_id = engine.create_one_on_one(&user_id).await?;
            let text = text.bind(&chat_id);
            let record = engine
                .send_message_with_extras(&chat_id, &text.html, None, &text.mentions, &MessageExtras::default())
                .await?;
            let target = target::resolve_cached(engine.store(), &chat_id)?;
            Ok(sent(&record, &target, me(&engine).as_deref()))
        }
        Send::Forward {
            from,
            message_ids,
            to,
            comment,
        } => {
            let from = target::resolve(&engine, &from).await?;
            let to = target::resolve(&engine, &to).await?;
            let result = engine.forward_messages(&from.id, &to.id, &message_ids, &comment).await?;
            Ok(json!({"forwarded": message_ids, "to": to.json(), "conversation_id": result.thread_id, "message_id": result.message_id}))
        }
        Send::Schedule {
            conversation,
            at,
            body,
            thread,
        } => {
            let text = text(&body)?;
            let send_at = parse_time(&at, "--at")?;
            if send_at <= Utc::now() {
                return Err(Failure::usage("--at is in the past"));
            }
            let target = target::resolve(&engine, &conversation).await?;
            let draft = engine
                .schedule_message(&target.id, thread.as_deref(), &text.html, send_at)
                .await?;
            Ok(json!({"scheduled": draft.id, "conversation": target.json(), "send_at": time(draft.send_at)}))
        }
        Send::Unschedule { id } => {
            engine.cancel_scheduled(&id).await?;
            Ok(json!({"cancelled": id}))
        }
        Send::Typing { conversation, stop } => {
            let target = target::resolve(&engine, &conversation).await?;
            engine.send_typing(&target.id, None, !stop).await?;
            Ok(json!({"typing": !stop, "conversation": target.json()}))
        }
    }
}

pub async fn edit(command: Edit, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    match command {
        Edit::Message {
            conversation,
            message_id,
            body,
            subject,
        } => {
            let text = text(&body)?;
            let target = target::resolve(&engine, &conversation).await?;
            let text = text.bind(&target.id);
            match subject {
                Some(subject) => {
                    engine
                        .edit_post_html(&target.id, &message_id, &text.html, &text.mentions, Some(&subject))
                        .await?
                }
                None => engine.edit_message_html(&target.id, &message_id, &text.html, &text.mentions).await?,
            }
            Ok(json!({"edited": message_id, "conversation": target.json()}))
        }
        Edit::Delete {
            conversation,
            message_id,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            engine.soft_delete_message(&target.id, &message_id).await?;
            Ok(json!({"deleted": message_id, "conversation": target.json()}))
        }
        Edit::Undelete {
            conversation,
            message_id,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            engine.undo_soft_delete_message(&target.id, &message_id).await?;
            Ok(json!({"restored": message_id, "conversation": target.json()}))
        }
    }
}

/// The glyph Teams takes: an emoji, or one of its reaction names (`like`, `heart`, …). A bare
/// heart gets its variation selector, as rusty-teams' `api_reaction` adds it.
pub fn reaction_glyph(input: &str) -> Result<String, Failure> {
    let glyph = match chatsvc::emotion_glyph(&input.to_lowercase()) {
        Some(glyph) if !input.chars().any(|character| !character.is_ascii()) => glyph.to_owned(),
        _ => input.to_owned(),
    };
    if chatsvc::emotion_key(&glyph).is_none() && chatsvc::reaction_key(&glyph).is_none() {
        return Err(Failure::usage(format!("{input:?} is not a Teams reaction")));
    }
    Ok(match glyph.as_str() {
        "\u{2764}" => "\u{2764}\u{FE0F}".to_owned(),
        _ => glyph,
    })
}

pub async fn react(command: React, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    let (conversation, message_id, emoji, add) = match command {
        React::Add {
            conversation,
            message_id,
            emoji,
        } => (conversation, message_id, emoji, true),
        React::Remove {
            conversation,
            message_id,
            emoji,
        } => (conversation, message_id, emoji, false),
    };
    let glyph = reaction_glyph(&emoji)?;
    let target = target::resolve(&engine, &conversation).await?;
    if add {
        engine.set_reaction(&target.id, &message_id, &glyph).await?;
    } else {
        engine.unset_reaction(&target.id, &message_id, &glyph).await?;
    }
    Ok(json!({"reaction": glyph, "added": add, "message_id": message_id, "conversation": target.json()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaction_names_and_emoji_both_become_glyphs() {
        assert_eq!(reaction_glyph("\u{1F44D}").unwrap(), "\u{1F44D}");
        assert_eq!(reaction_glyph("like").unwrap(), "\u{1F44D}");
        assert_eq!(reaction_glyph("heart").unwrap(), "\u{2764}\u{FE0F}");
        assert!(reaction_glyph("not-a-reaction").is_err());
    }

    #[test]
    fn images_are_told_apart_by_their_bytes() {
        assert_eq!(image_type(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(image_type(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(image_type(b"GIF89a.."), Some("image/gif"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"%PDF-1.7"), None);
    }

    #[test]
    fn a_mention_is_an_id_and_a_name() {
        let body = Body {
            text: Some("hi @Ada".into()),
            html: false,
            mentions: vec!["u-1=Ada".into()],
        };
        let text = text(&body).unwrap();
        assert_eq!(text.mentions, vec![MentionInput::user("u-1", "Ada")]);
        assert!(text.html.contains("hi @Ada"));
        let bad = Body { text: Some("x".into()), html: false, mentions: vec!["Ada".into()] };
        assert!(super::text(&bad).is_err());
    }

    #[test]
    fn times_are_rfc_3339() {
        assert!(parse_time("2026-12-15T09:00:00+01:00", "--at").is_ok());
        assert!(parse_time("tomorrow", "--at").is_err());
    }
}
