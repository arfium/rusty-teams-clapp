//! How a cached record reads as JSON. Text, files, images, reactions, mentions, quotes,
//! forwards and cards come from rusty-teams' own readers (teams-core `stored.rs`), the same
//! ones its window and its MCP server render from.

use serde_json::{Value, json};
use store::{ChatRecord, MessageRecord};
use teams_core::ImageKind;

use crate::out::{time, time_opt};

fn image_kind(kind: ImageKind) -> &'static str {
    match kind {
        ImageKind::Inline => "inline",
        ImageKind::Gif => "gif",
        ImageKind::Sticker => "sticker",
    }
}

pub fn message(record: &MessageRecord, me: Option<&str>, in_channel: bool) -> Value {
    let mut view = json!({
        "message_id": record.message_id,
        "sender": record.sender_name,
        "sender_id": record.sender_id,
        "time": time(record.created_at),
        "text": teams_core::readable_text(record),
    });
    let object = view.as_object_mut().expect("a json object");
    let mut put = |key: &str, value: Value| {
        let empty = value.is_null() || value.as_array().is_some_and(Vec::is_empty);
        if !empty {
            object.insert(key.to_owned(), value);
        }
    };
    put("edited_at", time_opt(record.edited_at));
    if record.deleted {
        put("deleted", Value::Bool(true));
    }
    put("subject", json!(record.subject));
    put("reply_to", json!(record.reply_to_id));
    if in_channel {
        put(
            "thread_root_id",
            json!(record.reply_to_id.clone().unwrap_or_else(|| record.message_id.clone())),
        );
    }
    if record.importance.is_marked() {
        put("importance", json!(record.importance.graph_value()));
    }
    put(
        "reactions",
        Value::Array(
            teams_core::reaction_summaries(record, me)
                .into_iter()
                .map(|reaction| json!({"emoji": reaction.emoji, "count": reaction.count, "mine": reaction.mine}))
                .collect(),
        ),
    );
    put(
        "mentions",
        Value::Array(
            teams_core::mentions(record)
                .into_iter()
                .map(|mention| json!({"name": mention.name, "user_id": mention.user_id, "group": mention.group}))
                .collect(),
        ),
    );
    put(
        "files",
        Value::Array(
            teams_core::files(record)
                .into_iter()
                .map(|file| {
                    json!({
                        "name": file.name,
                        "kind": format!("{:?}", file.kind).to_lowercase(),
                        "type": file.content_type,
                        "size": file.size,
                        "url": file.open_url,
                    })
                })
                .collect(),
        ),
    );
    put(
        "images",
        Value::Array(
            teams_core::images(record)
                .into_iter()
                .map(|image| {
                    json!({
                        "image_id": image.id,
                        "kind": image_kind(image.kind()),
                        "alt": image.alt,
                        "width": image.width,
                        "height": image.height,
                    })
                })
                .collect(),
        ),
    );
    if let Some(quote) = teams_core::message_quote(record) {
        put(
            "quote",
            json!({"message_id": quote.message_id, "sender": quote.sender_name, "text": quote.preview}),
        );
    }
    put(
        "forwarded",
        Value::Array(
            teams_core::forwards(record)
                .into_iter()
                .map(|forward| {
                    json!({
                        "message_id": forward.message_id,
                        "conversation_id": forward.conversation_id,
                        "sender": forward.sender_name,
                        "sender_id": forward.sender_id,
                        "time": time_opt(forward.sent_at),
                        "text": forward.text(),
                    })
                })
                .collect(),
        ),
    );
    put("cards", json!(teams_core::card_texts(record)));
    put(
        "links",
        serde_json::from_str::<Value>(&record.links_json)
            .ok()
            .and_then(|links| links.as_array().cloned())
            .map(|links| {
                Value::Array(
                    links
                        .into_iter()
                        .map(|link| json!({"url": link.get("url"), "title": link.get("title")}))
                        .collect(),
                )
            })
            .unwrap_or(Value::Null),
    );
    if let Some(event) = teams_core::call_event(record) {
        put("call", json!(event.plain_text()));
    }
    view
}

pub fn chat(chat: &ChatRecord, members: bool) -> Value {
    let mut view = json!({
        "id": chat.id,
        "title": chat.display_title(),
        "kind": chat.kind,
        "last_message_at": time_opt(chat.last_message_at),
        "unread": chat.unread,
        "muted": chat.muted,
        "last_message": chat.last_message_preview,
        "last_sender": chat.last_message_sender_name,
    });
    if members {
        view["members"] = Value::Array(
            chat.members
                .iter()
                .map(|member| json!({"user_id": member.user_id, "name": member.display_name, "bot": member.is_bot()}))
                .collect(),
        );
    } else {
        view["member_count"] = json!(chat.members.len());
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(body: &str) -> MessageRecord {
        MessageRecord {
            conversation_id: "19:c@thread.tacv2".into(),
            message_id: "2".into(),
            reply_to_id: Some("1".into()),
            sender_id: Some("u1".into()),
            sender_name: Some("Ada".into()),
            created_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            body_html: body.into(),
            ..MessageRecord::default()
        }
    }

    #[test]
    fn a_channel_reply_names_its_thread_and_reads_as_plain_text() {
        let view = message(&record("<p>Hello <b>team</b></p>"), None, true);
        assert_eq!(view["text"], "Hello team");
        assert_eq!(view["thread_root_id"], "1");
        assert_eq!(view["reply_to"], "1");
        assert_eq!(view["time"], "2023-11-14T22:13:20Z");
        assert!(view.get("files").is_none(), "empty lists are left out");
    }

    #[test]
    fn a_chat_message_has_no_thread() {
        let view = message(&record("<p>hi</p>"), None, false);
        assert!(view.get("thread_root_id").is_none());
    }
}
