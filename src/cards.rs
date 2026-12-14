//! `teams cards`: the adaptive cards in a message, and pressing their buttons the way
//! rusty-teams' window does (app-state `card_task`): the card's fields are collected with
//! their defaults or the given values, merged into the action, and sent with the engine's
//! `card_action`.

use serde_json::{Map, Value, json};
use teams_core::{AdaptiveCard, CardAction, CardActionKind, CardActionOutcome, TaskDialogKind};

use crate::cli::Cards;
use crate::connect::{self, Engine};
use crate::home::Home;
use crate::out::{Failure, Outcome};
use crate::target::{self, Target};

fn kind(action: &CardAction) -> Value {
    match &action.kind {
        CardActionKind::OpenUrl(url) => json!({"type": "open_url", "url": url}),
        CardActionKind::Submit(_) => json!({"type": "submit"}),
        CardActionKind::Execute(execute) => json!({"type": "execute", "verb": execute.verb}),
        CardActionKind::ShowCard(_) => json!({"type": "show_card"}),
        CardActionKind::ToggleVisibility(_) => json!({"type": "toggle"}),
        CardActionKind::Unavailable(why) => json!({"type": "unavailable", "why": why}),
        CardActionKind::Unsupported => json!({"type": "unsupported"}),
    }
}

/// Every button, numbered: `2` on the card, `2.1` inside the card that button 2 shows.
fn buttons(card: &AdaptiveCard) -> Vec<(String, CardAction, Vec<teams_core::CardInput>)> {
    let mut out = Vec::new();
    for (index, action) in card.actions.iter().enumerate() {
        let number = (index + 1).to_string();
        out.push((number.clone(), action.clone(), card.own_inputs()));
        if let CardActionKind::ShowCard(inner) = &action.kind {
            for (inner_index, inner_action) in inner.actions.iter().enumerate() {
                let mut inputs = card.own_inputs();
                inputs.extend(inner.own_inputs());
                out.push((format!("{number}.{}", inner_index + 1), inner_action.clone(), inputs));
            }
        }
    }
    out
}

async fn record(engine: &Engine, target: &Target, message_id: &str) -> Result<store::MessageRecord, Failure> {
    if let Ok(Some(record)) = engine.refresh_message(&target.id, message_id).await {
        return Ok(record);
    }
    engine
        .store()
        .messages_by_id(&target.id, &[message_id.to_owned()])?
        .remove(message_id)
        .ok_or_else(|| Failure::failed(format!("no message {message_id} in {}", target.id)))
}

pub async fn run(command: Cards, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    match command {
        Cards::List {
            conversation,
            message_id,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            let record = record(&engine, &target, &message_id).await?;
            let cards: Vec<Value> = teams_core::adaptive_cards(&record)
                .iter()
                .enumerate()
                .map(|(index, card)| {
                    json!({
                        "card": index + 1,
                        "text": card.plain_text(),
                        "fields": card.all_inputs().iter().map(|input| json!({
                            "id": input.id,
                            "label": input.label,
                            "required": input.required,
                            "default": input.initial_value(),
                        })).collect::<Vec<_>>(),
                        "buttons": buttons(card).iter().map(|(number, action, _)| json!({
                            "button": number,
                            "title": action.title,
                            "action": kind(action),
                            "enabled": action.is_clickable(),
                            "sends_fields": action.collects_inputs,
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            Ok(json!({"conversation": target.json(), "message_id": message_id, "cards": cards}))
        }
        Cards::Press {
            conversation,
            message_id,
            action,
            inputs,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            let record = record(&engine, &target, &message_id).await?;
            let given: Map<String, Value> = inputs
                .iter()
                .map(|input| {
                    input
                        .split_once('=')
                        .map(|(id, value)| (id.to_owned(), Value::String(value.to_owned())))
                        .ok_or_else(|| Failure::usage(format!("--input {input:?}: use ID=VALUE")))
                })
                .collect::<Result<_, _>>()?;
            // `1/2` names button 2 of card 1; a bare number is a button of the first card.
            let (card_number, button) = match action.split_once('/') {
                Some((card, button)) => (card.parse::<usize>().unwrap_or(0), button.to_owned()),
                None => (1, action.clone()),
            };
            let cards = teams_core::adaptive_cards(&record);
            let card = cards
                .get(card_number.wrapping_sub(1))
                .ok_or_else(|| Failure::usage(format!("message {message_id} has no card {card_number}")))?;
            let (_, chosen, fields) = buttons(card)
                .into_iter()
                .find(|(number, _, _)| *number == button)
                .ok_or_else(|| Failure::usage(format!("card {card_number} has no button {button}: see `teams cards list`")))?;
            if !chosen.is_clickable() {
                return Err(Failure::usage(format!("button {button} ({}) cannot be pressed", chosen.title)));
            }
            if let CardActionKind::OpenUrl(url) = &chosen.kind {
                return Ok(json!({"button": button, "open_url": url}));
            }
            let values = if chosen.collects_inputs {
                teams_core::collect_input_values(&fields, |input| match given.get(&input.id) {
                    Some(Value::String(value)) => value.clone(),
                    _ => input.initial_value(),
                })
                .map_err(|errors| {
                    Failure::usage(
                        errors
                            .iter()
                            .map(|error| format!("{}: {}", error.id, error.message))
                            .collect::<Vec<_>>()
                            .join("; "),
                    )
                })?
            } else {
                Map::new()
            };
            let outcome = engine
                .card_action(&target.id, &message_id, &chosen.with_inputs(&values))
                .await?;
            let result = match outcome {
                CardActionOutcome::Sent => json!({"result": "sent"}),
                CardActionOutcome::ReplaceCard(card) => json!({"result": "card_replaced", "card": card}),
                CardActionOutcome::Message(text) => json!({"result": "message", "text": text}),
                CardActionOutcome::Failed(reason) => return Err(Failure::failed(reason)),
                CardActionOutcome::Dialog(dialog) => json!({
                    "result": "dialog",
                    "title": dialog.title,
                    "url": match &dialog.kind { TaskDialogKind::Url { url, .. } => Some(url.clone()), TaskDialogKind::Card(_) => None },
                    "card": match dialog.kind { TaskDialogKind::Card(card) => Some(card), TaskDialogKind::Url { .. } => None },
                }),
            };
            Ok(json!({"button": button, "title": chosen.title, "outcome": result, "conversation": target.json()}))
        }
    }
}
