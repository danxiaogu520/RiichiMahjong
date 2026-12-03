use crate::core::{Action, GameMode, Seat};
use crate::engine::{
    Choice, Engine, GameChange, GameMessage, NextStep, RejectReason, SubmitStatus, WindowId,
};
use crate::mjai::{Event, Metadata};
use crate::record::{project_changes, GameRecord, SeatStage, SeatVisibleChange};
use crate::rules::{AkaDora, GameConfig};
use crate::runner::{RunnerHandle, SeatOptions, SeatPrompt};

use super::choice::{
    choice_from_mjai_action, choice_from_mjai_response, choice_from_mjai_riichi_discard,
};
use super::process::{MortalBackend, MortalReply};
use super::view::View;
use super::MortalError;

/// A validated decision produced by Mortal for the current prompt window.
#[derive(Debug, Clone, PartialEq)]
pub struct MortalDecision {
    pub window_id: WindowId,
    pub choice: Choice,
    /// Final MJAI event returned by Mortal (for riichi, the second-step `dahai` event).
    pub event: Event,
    pub meta: Option<Metadata>,
}

/// Mortal adapter bound to a single 4-player seat.
///
/// Translates seat-projected changes from `Engine` or `Runner` into MJAI events (handling delayed
/// kan-dora ordering, riichi-stick conversion, two-step riichi prompts, and deduplication), and
/// maps Mortal's replies strictly onto legal window options.
pub struct MortalSeat<B> {
    seat: Seat,
    aka_dora: AkaDora,
    view: View,
    backend: B,
    last_meta: Option<Metadata>,
}

impl<B: MortalBackend> MortalSeat<B> {
    /// Initializes the 4-player seat adapter and sends `start_game` to Mortal.
    pub async fn new(seat: Seat, config: &GameConfig, backend: B) -> Result<Self, MortalError> {
        Self::init(seat, config, Vec::new(), backend).await
    }

    /// Initializes the adapter with four player names and sends `start_game`.
    pub async fn with_names(
        seat: Seat,
        config: &GameConfig,
        names: [String; 4],
        backend: B,
    ) -> Result<Self, MortalError> {
        Self::init(seat, config, names.to_vec(), backend).await
    }

    async fn init(
        seat: Seat,
        config: &GameConfig,
        names: Vec<String>,
        mut backend: B,
    ) -> Result<Self, MortalError> {
        if config.mode != GameMode::FourPlayer {
            return Err(MortalError::UnsupportedMode(config.mode));
        }
        backend.send(&Event::StartGame { names }, false).await?;
        Ok(Self {
            seat,
            aka_dora: config.agari.aka_dora,
            view: View::new(seat, config.agari.aka_dora),
            backend,
            last_meta: None,
        })
    }

    pub const fn seat(&self) -> Seat {
        self.seat
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn into_backend(self) -> B {
        self.backend
    }

    pub fn last_meta(&self) -> Option<&Metadata> {
        self.last_meta.as_ref()
    }

    /// Feeds the latest batch of seat-visible changes; if `prompt` is present, queries Mortal
    /// and validates the returned choice against legal options.
    pub async fn handle_update(
        &mut self,
        changes: &[SeatVisibleChange],
        prompt: Option<&SeatPrompt>,
    ) -> Result<Option<MortalDecision>, MortalError> {
        let events = self
            .view
            .events(changes)
            .ok_or_else(|| MortalError::Protocol("unsupported engine change for Mortal".into()))?;

        let Some(prompt) = prompt else {
            for event in &events {
                self.backend.send(event, false).await?;
            }
            return Ok(None);
        };

        let Some((trigger, prefix)) = events.split_last() else {
            return Err(MortalError::MissingTriggerEvent);
        };
        for event in prefix {
            self.backend.send(event, false).await?;
        }
        let reply = self
            .backend
            .send(trigger, true)
            .await?
            .ok_or_else(|| MortalError::Protocol("backend returned no reply for prompt".into()))?;

        let decision = self.resolve_prompt(prompt, reply).await?;
        self.last_meta.clone_from(&decision.meta);
        Ok(Some(decision))
    }

    async fn resolve_prompt(
        &mut self,
        prompt: &SeatPrompt,
        reply: MortalReply,
    ) -> Result<MortalDecision, MortalError> {
        match &prompt.options {
            SeatOptions::Actions(actions) => {
                if let Event::Reach { actor } = reply.event {
                    if usize::from(actor) != self.seat.index()
                        || !actions.iter().any(|a| matches!(a, Action::Riichi(_)))
                    {
                        return Err(MortalError::IllegalBotAction { event: Box::new(reply.event) });
                    }
                    let reach_meta = reply.meta;
                    self.view.mark_self_reach_sent();
                    let discard_reply = self
                        .backend
                        .send(&Event::Reach { actor }, true)
                        .await?
                        .ok_or_else(|| {
                            MortalError::Protocol("backend returned no dahai after reach".into())
                        })?;
                    let action = choice_from_mjai_riichi_discard(
                        &discard_reply.event,
                        self.seat,
                        self.aka_dora,
                        self.view.draw,
                        actions,
                    )?;
                    return Ok(MortalDecision {
                        window_id: prompt.window_id,
                        choice: Choice::Action(action),
                        event: discard_reply.event,
                        meta: discard_reply.meta.or(reach_meta),
                    });
                }

                let action = choice_from_mjai_action(
                    &reply.event,
                    self.seat,
                    self.aka_dora,
                    self.view.draw,
                    actions,
                )?;
                Ok(MortalDecision {
                    window_id: prompt.window_id,
                    choice: Choice::Action(action),
                    event: reply.event,
                    meta: reply.meta,
                })
            }
            SeatOptions::Responses(responses) => {
                let response =
                    choice_from_mjai_response(&reply.event, self.seat, self.aka_dora, responses)?;
                Ok(MortalDecision {
                    window_id: prompt.window_id,
                    choice: Choice::Response(response),
                    event: reply.event,
                    meta: reply.meta,
                })
            }
        }
    }

    /// Direct local helper for stepping against [`crate::engine::Engine`]: projects omniscient
    /// changes and queries Mortal when a decision is needed.
    pub async fn step_engine(
        &mut self,
        engine: &Engine,
        changes: &[GameChange],
    ) -> Result<Option<MortalDecision>, MortalError> {
        let visible = project_changes(changes, self.seat);
        let prompt = match engine.next() {
            NextStep::Choose { window_id, .. } => engine
                .options(window_id, self.seat)
                .map(|options| SeatPrompt { window_id, options: options.into() }),
            _ => None,
        };
        if visible.is_empty() && prompt.is_none() {
            return Ok(None);
        }
        self.handle_update(&visible, prompt.as_ref()).await
    }

    /// Subscribes to `RunnerHandle` and drives this seat until match end or stream closure.
    ///
    /// Supports attaching both before round start (`AwaitWall`) and mid-round (`Playing`) or on
    /// reconnect: mid-round attachment replays `watch.round_history` before entering the live loop.
    pub async fn drive_runner(mut self, handle: RunnerHandle) -> Result<B, MortalError> {
        let mut watch = handle.watch(self.seat).await?;
        if watch.observation.config.mode != GameMode::FourPlayer {
            return Err(MortalError::UnsupportedMode(watch.observation.config.mode));
        }
        match watch.observation.stage {
            SeatStage::AwaitWall { .. } => {}
            SeatStage::Playing(_) => {
                if watch.round_history.is_empty() {
                    return Err(MortalError::MidRoundAttach);
                }
                let catchup: Vec<SeatVisibleChange> = watch
                    .round_history
                    .iter()
                    .flat_map(|batch| batch.changes.iter().cloned())
                    .collect();
                if let Some(decision) =
                    self.handle_update(&catchup, watch.prompt.as_ref()).await?
                {
                    let receipt = handle
                        .submit(GameMessage::Choose {
                            window_id: decision.window_id,
                            seat: self.seat,
                            choice: decision.choice,
                        })
                        .await?;
                    match receipt.status {
                        SubmitStatus::Accepted | SubmitStatus::Locked => {}
                        SubmitStatus::Rejected(
                            RejectReason::WrongWindow { .. } | RejectReason::Finished,
                        ) => {}
                        SubmitStatus::Rejected(reason) => {
                            return Err(MortalError::SubmitRejected(reason));
                        }
                    }
                }
            }
            SeatStage::Finished(_) => {
                self.backend.send(&Event::EndGame, false).await?;
                return Ok(self.backend);
            }
        }

        while let Some(update) = watch.updates.recv().await? {
            let ended = update
                .changes
                .iter()
                .any(|change| matches!(change, SeatVisibleChange::GameEnded { .. }));
            if let Some(decision) =
                self.handle_update(&update.changes, update.prompt.as_ref()).await?
            {
                let receipt = handle
                    .submit(GameMessage::Choose {
                        window_id: decision.window_id,
                        seat: self.seat,
                        choice: decision.choice,
                    })
                    .await?;
                match receipt.status {
                    SubmitStatus::Accepted | SubmitStatus::Locked => {}
                    SubmitStatus::Rejected(RejectReason::WrongWindow { .. } | RejectReason::Finished) => {
                        // 并发多座响应窗口中，高优先级座位可能先关窗或终局；继续消费后续更新。
                    }
                    SubmitStatus::Rejected(reason) => {
                        return Err(MortalError::SubmitRejected(reason));
                    }
                }
            }
            if ended {
                break;
            }
        }
        Ok(self.backend)
    }
}

/// Feeds a seat-filtered MJAI event stream (such as from an imported replay) into Mortal for review,
/// collecting every reply and [`crate::mjai::Metadata`] (`ReplyMode::EveryEvent` / `MORTAL_REVIEW_MODE=1`).
pub async fn review_mjai_events<B: MortalBackend>(
    backend: &mut B,
    events: &[Event],
) -> Result<Vec<MortalReply>, MortalError> {
    let mut replies = Vec::new();
    for event in events {
        let can_act = !matches!(
            event,
            Event::StartGame { .. } | Event::StartKyoku { .. } | Event::EndKyoku | Event::EndGame
        );
        if let Some(reply) = backend.send(event, can_act).await? {
            replies.push(reply);
        }
    }
    Ok(replies)
}

/// Exports a single-seat 4-player MJAI event stream from a native [`crate::record::GameRecord`] ready for Mortal.
pub fn record_seat_to_mjai(
    record: &GameRecord,
    observer: Seat,
    names: Vec<String>,
) -> Result<Vec<Event>, MortalError> {
    if record.config.mode != GameMode::FourPlayer {
        return Err(MortalError::UnsupportedMode(record.config.mode));
    }
    let updates = record
        .seat_history(observer)
        .map_err(|e| MortalError::Protocol(format!("invalid game record: {e}")))?;
    let mut view = View::new(observer, record.config.agari.aka_dora);
    let mut events = vec![Event::StartGame { names }];
    for update in &updates {
        let batch = view
            .events(&update.changes)
            .ok_or_else(|| MortalError::Protocol("unsupported record change for MJAI".into()))?;
        events.extend(batch);
    }
    Ok(events)
}
