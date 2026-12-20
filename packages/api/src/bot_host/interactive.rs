//! A bot chat that answers the message it sent itself. The message carries `interactive` in its
//! body, so its turn is queued with a not-before ([`ledger::interactive_hold_until`]) and hosts
//! leave it alone. The chat refreshes that hold while it streams and ends the turn by storing its
//! reply under the same `re-` id a host would use, so a host that took over after the chat died
//! and a chat that finished late can not both answer: the completion is a compare-and-set on the
//! queued row and the message id repeats.

use super::ledger;
use crate::{
    entity::bot_turn,
    error::ApiError,
    routes::inbox::{
        BOT_TURN_NOT_CLAIMED,
        entries::{Sent, validate_send},
        model::{SendEntryRequest, TurnClaim},
        now_millis,
        turns::reply_interactive_as_bot,
        wake,
    },
    state::AppState,
};
use flow_like::flow::copilot::{ReplyFiles, ToolTrail};
use flow_like_types::{
    bot_message::{AttachmentPart, MessageBody},
    bot_tool_trail::LastTurn,
    bot_turn::{INTERACTIVE_HOST_PREFIX, TurnAudience, reply_message_id, turn_id},
    inbox::{ConversationKind, InboxEntryKind, plain_envelope},
    tokio::{self, task::JoinHandle},
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::Deserialize;
use serde_json::json;
use std::{sync::Arc, time::Duration};
use utoipa::ToSchema;

const HOLD_EVERY: Duration = Duration::from_secs(30);

/// Which message an interactive request answers: the one the chat just wrote to the bot's inbox.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct InteractiveRef {
    pub conversation_id: String,
    pub trigger_message_id: String,
    pub client_run_id: String,
}

/// The queued turn an interactive chat answers, once checked against the caller and the bot.
#[derive(Debug, Clone)]
pub(crate) struct InteractiveTurn {
    pub usage: flow_like::flow::copilot::bot_usage::BotUsage,
    pub turn: bot_turn::Model,
    pub host_id: String,
    /// Set once [`Self::read_trail`] found the owner's direct conversation.
    pub trail: Option<ToolTrail>,
    /// The files the run attaches to its reply.
    pub reply_files: ReplyFiles,
}

/// What the cheap decision before a short 1:1 message chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QuickOutcome {
    Answer,
    /// The reaction is stored and the turn is done; no model ran.
    Reacted(String),
    /// The turn is done without a reply or a reaction.
    Silent,
}

/// Facts of the stored trigger entry an interactive run acts on, never taken from the client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TriggerFacts {
    pub ephemeral_user_context: bool,
    /// The trigger is a spoken `transcript`: the run is a turn of a live call.
    pub live_call: bool,
}

impl InteractiveTurn {
    /// The turn's tool trail when it answers the owner in their direct conversation: the bot's
    /// earlier calls for the prompt, this turn's calls for the reply.
    pub(crate) async fn read_trail(
        &self,
        state: &AppState,
    ) -> (Option<ToolTrail>, Option<LastTurn>) {
        let turn = &self.turn;
        if TurnAudience::parse(&turn.audience) != Some(TurnAudience::Owner)
            || turn
                .requester_id
                .as_deref()
                .is_some_and(|requester| requester != turn.owner_id)
        {
            return (None, None);
        }
        let transcript = super::history::transcript(
            &state.db,
            &turn.bot_id,
            &turn.conversation_id,
            &turn.trigger_message_id,
            ConversationKind::Direct,
            &turn.owner_id,
        )
        .await
        .ok();
        let last_turn = transcript
            .as_ref()
            .and_then(|transcript| transcript.last_turn.clone());
        let section = transcript.and_then(|transcript| transcript.trail);
        (Some(ToolTrail::new(section)), last_turn)
    }

    /// Fails unless the turn belongs to `owner`: the check that guards the reads started next.
    pub(crate) fn ensure_owner(&self, owner: &str) -> Result<(), ApiError> {
        if self.turn.owner_id == owner {
            Ok(())
        } else {
            Err(ApiError::not_found(
                "The bot conversation turn is unavailable",
            ))
        }
    }

    pub(crate) async fn trigger_entry(
        &self,
        state: &AppState,
    ) -> Result<Option<crate::entity::inbox_entry::Model>, ApiError> {
        use crate::entity::inbox_entry;
        Ok(inbox_entry::Entity::find()
            .filter(inbox_entry::Column::InboxId.eq(&self.turn.bot_id))
            .filter(inbox_entry::Column::ConversationId.eq(&self.turn.conversation_id))
            .filter(inbox_entry::Column::MessageId.eq(&self.turn.trigger_message_id))
            .one(&state.db)
            .await?)
    }

    /// The files the stored trigger carries that were uploaded to the turn's conversation.
    pub(crate) fn files_of(
        &self,
        trigger: Option<&crate::entity::inbox_entry::Model>,
    ) -> Vec<AttachmentPart> {
        trigger
            .and_then(|entry| super::history::plain_body(&entry.envelope))
            .and_then(|body| MessageBody::parse(body).ok())
            .map(|body| {
                body.conversation_attachments(&self.turn.conversation_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// What the turn's stored trigger entry says about the run answering it.
    pub(crate) fn facts_of(
        &self,
        trigger: Option<&crate::entity::inbox_entry::Model>,
    ) -> TriggerFacts {
        trigger.map_or_else(TriggerFacts::default, |entry| TriggerFacts {
            ephemeral_user_context: entry.envelope.get("body").is_some_and(|body| {
                flow_like_types::bot_user_context::response_for(
                    body,
                    &entry.sender_id,
                    &self.turn.bot_id,
                )
            }),
            live_call: InboxEntryKind::parse(&entry.kind) == Some(InboxEntryKind::Transcript),
        })
    }

    pub(crate) async fn find(
        state: &AppState,
        owner_id: &str,
        bot_id: &str,
        reference: &InteractiveRef,
    ) -> Result<Option<Self>, ApiError> {
        let id = turn_id(bot_id, &reference.trigger_message_id);
        let turn = bot_turn::Entity::find_by_id(&id)
            .one(&state.db)
            .await?
            .filter(|turn| {
                turn.owner_id == owner_id
                    && turn.bot_id == bot_id
                    && turn.conversation_id == reference.conversation_id
            });
        Ok(turn.map(|turn| Self {
            usage: Default::default(),
            turn,
            host_id: format!("{INTERACTIVE_HOST_PREFIX}{}", reference.client_run_id),
            trail: None,
            reply_files: ReplyFiles::new(),
        }))
    }

    /// Keeps hosts away until the returned task is aborted or the hold is lost.
    pub(crate) fn hold(&self, state: &AppState) -> JoinHandle<()> {
        let (state, id, owner) = (
            state.clone(),
            self.turn.id.clone(),
            self.turn.owner_id.clone(),
        );
        tokio::spawn(async move {
            loop {
                match ledger::hold_in(&state.db, &id, &owner, now_millis()).await {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(error) => {
                        tracing::warn!(%error, turn_id = %id, "Interactive chat: hold failed")
                    }
                }
                tokio::time::sleep(HOLD_EVERY).await;
            }
        })
    }

    /// Gives the turn back to the bot's own host, which claims it at once.
    pub(crate) async fn hand_to_host(&self, state: &AppState) {
        let handed =
            ledger::hand_to_host_in(&state.db, &self.turn.id, &self.turn.owner_id, now_millis())
                .await;
        if let Err(error) = handed {
            tracing::warn!(
                %error,
                turn_id = %self.turn.id,
                "Interactive chat: the turn stays held until its grace ends"
            );
        }
    }

    pub(crate) fn request(&self, text: &str, error_code: Option<&str>) -> SendEntryRequest {
        let mut body = json!({
            "text": text,
            "reply_to": self.turn.trigger_message_id,
            "hops": u32::try_from(self.turn.hops).unwrap_or(0).saturating_add(1),
        });
        if let Some(code) = error_code {
            body["error"] = json!({ "code": code });
        } else {
            self.reply_files.attach(&mut body);
            if let Some(trail) = &self.trail {
                trail.attach(&mut body);
            }
        }
        self.usage.attach(&mut body);
        SendEntryRequest {
            message_id: reply_message_id(&self.turn.bot_id, &self.turn.trigger_message_id),
            kind: InboxEntryKind::Message,
            envelope: Some(plain_envelope(body)),
            envelopes: None,
            interactive: None,
            turn: None,
        }
    }

    /// The newest earlier message of the conversation, as its sender and text.
    async fn previous_message(
        &self,
        state: &AppState,
        trigger: &crate::entity::inbox_entry::Model,
    ) -> Option<(String, String)> {
        use crate::entity::inbox_entry;
        use sea_orm::{QueryOrder, QuerySelect};
        let before = trigger.seq?;
        let recent = inbox_entry::Entity::find()
            .filter(inbox_entry::Column::InboxId.eq(&self.turn.bot_id))
            .filter(inbox_entry::Column::ConversationId.eq(&self.turn.conversation_id))
            .filter(inbox_entry::Column::Seq.lt(before))
            .order_by_desc(inbox_entry::Column::Seq)
            .limit(8)
            .all(&state.db)
            .await
            .ok()?;
        let entry = recent.into_iter().find(|entry| {
            InboxEntryKind::parse(&entry.kind) == Some(InboxEntryKind::Message)
                && !flow_like_types::inbox::is_tombstone(&entry.envelope)
        })?;
        let text = super::history::plain_body(&entry.envelope)
            .and_then(|body| MessageBody::parse(body).ok())?
            .text;
        Some((entry.sender_id, text))
    }

    /// The cheap decision before a short 1:1 message reaches the main model. A reaction or a
    /// silence ends the turn here; anything else, a timeout and an error included, answers.
    pub(crate) async fn quick_reply(
        &self,
        state: &AppState,
        trigger: Option<&crate::entity::inbox_entry::Model>,
        bot: &crate::routes::bots::runtime::ChatBot,
        extra_attachments: bool,
    ) -> QuickOutcome {
        use flow_like::flow::copilot::decision::{
            self, QUICK_TIMEOUT_MS, QuickReply, parse_quick, quick_reply_candidate,
        };
        let (Some(trigger), Some(bit_id)) = (trigger, bot.model.decision.as_deref()) else {
            return QuickOutcome::Answer;
        };
        let Some(body) = super::history::plain_body(&trigger.envelope)
            .and_then(|body| MessageBody::parse(body).ok())
        else {
            return QuickOutcome::Answer;
        };
        let attachments =
            extra_attachments || !body.parts.is_empty() || !self.files_of(Some(trigger)).is_empty();
        if !quick_reply_candidate(&body.text, attachments) {
            return QuickOutcome::Answer;
        }
        let Some((sender, last)) = self.previous_message(state, trigger).await else {
            return QuickOutcome::Answer;
        };
        if sender != self.turn.bot_id || decision::bot_awaits_answer(&last) {
            return QuickOutcome::Answer;
        }
        let started = std::time::Instant::now();
        let asked = decision::quick_request(json!({
            "bot_name": bot.context.name,
            "instructions": decision::excerpt(bot.context.instructions.as_deref().unwrap_or_default(), 2_000),
            "bot_last_message": decision::excerpt(&last, 1_000),
            "message": decision::excerpt(body.text.trim(), 200),
        }));
        let reply = match asked {
            Ok(request) => {
                let invoked = tokio::time::timeout(
                    Duration::from_millis(QUICK_TIMEOUT_MS),
                    super::decision::invoke(state, &self.turn, bit_id, &request),
                )
                .await;
                match invoked {
                    Ok(Ok(response)) => {
                        parse_quick(&request, &response).map_err(|error| error.to_string())
                    }
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(_) => Err("timeout".to_owned()),
                }
            }
            Err(error) => Err(error.to_string()),
        };
        let (label, outcome) = match reply {
            Ok(QuickReply::React(emoji)) => match self.store_reaction(state, &emoji).await {
                Ok(true) => ("react", QuickOutcome::Reacted(emoji)),
                Ok(false) => ("answer", QuickOutcome::Answer),
                Err(error) => {
                    tracing::warn!(%error, turn_id = %self.turn.id, "Interactive chat: the reaction was refused; the bot answers instead");
                    ("answer", QuickOutcome::Answer)
                }
            },
            Ok(QuickReply::NoResponse) => match self.complete_silent(state).await {
                true => ("no_response", QuickOutcome::Silent),
                false => ("answer", QuickOutcome::Answer),
            },
            Ok(QuickReply::Answer) => ("answer", QuickOutcome::Answer),
            Err(reason) if reason == "timeout" => ("timeout", QuickOutcome::Answer),
            Err(error) => {
                tracing::warn!(%error, turn_id = %self.turn.id, "Interactive chat: the quick reply decision failed; the bot answers");
                ("error", QuickOutcome::Answer)
            }
        };
        tracing::info!(
            target: "bot_quick_reply",
            turn_id = %self.turn.id,
            bot_id = %self.turn.bot_id,
            outcome = label,
            decision_ms = started.elapsed().as_millis() as u64,
            "gated 1:1 message"
        );
        outcome
    }

    async fn complete_silent(&self, state: &AppState) -> bool {
        match ledger::complete_interactive_silent_in(
            &state.db,
            &self.turn.id,
            &self.host_id,
            now_millis(),
        )
        .await
        {
            Ok(done) => done,
            Err(error) => {
                tracing::warn!(%error, turn_id = %self.turn.id, "Interactive chat: the silent outcome was not recorded");
                false
            }
        }
    }

    /// Stores `emoji` as the bot's reaction on the trigger and ends the turn. `false`: a host
    /// answers the turn (or already did).
    async fn store_reaction(&self, state: &AppState, emoji: &str) -> Result<bool, ApiError> {
        let request = super::worker::reaction_request(
            &self.turn.bot_id,
            &self.turn.trigger_message_id,
            emoji,
        );
        let outgoing = Arc::new(validate_send(request)?);
        let claim = TurnClaim {
            id: self.turn.id.clone(),
            host_id: self.host_id.clone(),
        };
        let sent = state
            .transaction(|txn| {
                let (turn, claim, outgoing) = (self.turn.clone(), claim.clone(), outgoing.clone());
                Box::pin(async move {
                    reply_interactive_as_bot(
                        txn,
                        &turn.conversation_id,
                        &turn.bot_id,
                        &claim,
                        &outgoing,
                        now_millis(),
                    )
                    .await
                })
            })
            .await;
        match sent {
            Ok(sent) => {
                wake(state, sent.wake.clone()).await;
                crate::bot_host::dispatch(state, &sent.bots).await;
                Ok(true)
            }
            Err(error) if error.public_code() == BOT_TURN_NOT_CLAIMED => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Stores the chat's answer as the bot and ends the turn. `None`: a host answers the turn
    /// (or already did), so the chat stores nothing.
    pub(crate) async fn store_reply(
        &self,
        state: &AppState,
        text: &str,
        error_code: Option<&str>,
    ) -> Result<Option<Sent>, ApiError> {
        let mut request = self.request(text, error_code);
        crate::routes::inbox::reply_files::adopt(
            state,
            &self.turn.conversation_id,
            &self.turn.bot_id,
            &mut request,
        )
        .await;
        let outgoing = Arc::new(validate_send(request)?);
        let claim = TurnClaim {
            id: self.turn.id.clone(),
            host_id: self.host_id.clone(),
        };
        let sent = state
            .transaction(|txn| {
                let (turn, claim, outgoing) = (self.turn.clone(), claim.clone(), outgoing.clone());
                Box::pin(async move {
                    reply_interactive_as_bot(
                        txn,
                        &turn.conversation_id,
                        &turn.bot_id,
                        &claim,
                        &outgoing,
                        now_millis(),
                    )
                    .await
                })
            })
            .await;
        match sent {
            Ok(sent) => {
                wake(state, sent.wake.clone()).await;
                crate::bot_host::dispatch(state, &sent.bots).await;
                Ok(Some(sent))
            }
            Err(error) if error.public_code() == BOT_TURN_NOT_CLAIMED => Ok(None),
            Err(error) => Err(error),
        }
    }
}
