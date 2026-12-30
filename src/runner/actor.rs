use tokio::sync::{mpsc, oneshot};

use crate::core::{GameMode, Seat, SeatMap};
use crate::engine::{Engine, GameChange, GameMessage, NextStep, StepResult};
use crate::rules::GameConfig;
use crate::trace::{
    decode_and_replay, encode_line, encode_line_into, project_state, try_project_changes, LogEntry,
    LogLine, MessageId, SeatCursor, SeatHistoryUpdate, SeatRoundEnd, SeatVisibleChange,
};

use super::durability::{conflict, inspect_append, read, Journal, Tail};
use super::types::Subscriber;
use super::{
    LogStore, LogWriter, RunnerConfig, RunnerError, SeatPrompt, SeatUpdate, SeatWatch,
    ServerRequestView, StoreError, SubmitReceipt,
};

type Reply<T> = oneshot::Sender<Result<T, RunnerError>>;

#[derive(Debug)]
pub(super) enum Command {
    Submit {
        message: GameMessage,
        reply: Reply<SubmitReceipt>,
    },
    Current(Reply<ServerRequestView>),
    Watch {
        seat: Seat,
        reply: Reply<SeatWatch>,
    },
    Shutdown,
}

impl Command {
    fn close(self) {
        match self {
            Self::Submit { reply, .. } => {
                let _ = reply.send(Err(RunnerError::Closed));
            }
            Self::Current(reply) => {
                let _ = reply.send(Err(RunnerError::Closed));
            }
            Self::Watch { reply, .. } => {
                let _ = reply.send(Err(RunnerError::Closed));
            }
            Self::Shutdown => {}
        }
    }
}

struct Published {
    cursors: SeatMap<SeatCursor>,
    last_settlement: Option<SeatRoundEnd>,
    current_round_history: SeatMap<Vec<SeatHistoryUpdate>>,
}

impl Published {
    fn new(mode: GameMode) -> Self {
        Self {
            cursors: SeatMap::filled(mode, SeatCursor::default()),
            last_settlement: None,
            current_round_history: SeatMap::from_fn(mode, |_| Vec::new()),
        }
    }

    fn advance_cursor(&mut self, seat: Seat) -> SeatCursor {
        let cursor = &mut self.cursors[seat];
        *cursor = cursor
            .next()
            .expect("visible batch count is bounded by MessageId");
        *cursor
    }

    // Completed rounds only contribute to the cursors. A private response
    // or furiten update can advance one seat without advancing the others.
    fn count_batch(&mut self, changes: &[GameChange]) {
        for &seat in self.cursors.seats() {
            if changes.iter().any(|c| c.is_visible_to(seat)) {
                self.advance_cursor(seat);
            }
        }
    }

    fn settlement(changes: &[GameChange]) -> Option<SeatRoundEnd> {
        changes.iter().rev().find_map(|c| match c {
            GameChange::RoundEnded { reason, result } => Some(SeatRoundEnd {
                reason: reason.clone(),
                result: result.clone(),
            }),
            _ => None,
        })
    }

    /// Use the same batch boundaries as EngineLog::seat_history. A settlement
    /// is visible to every seat but clears the history. A live subscriber
    /// can project it on demand when no retained batch is passed to deliver.
    fn apply(
        &mut self,
        changes: &[GameChange],
        mut deliver: impl FnMut(Seat, SeatCursor, Option<&[SeatVisibleChange]>),
    ) {
        let ended = Self::settlement(changes);
        if ended.is_some()
            || changes
                .iter()
                .any(|c| matches!(c, GameChange::RoundStarted { .. }))
        {
            for history in self.current_round_history.values_mut() {
                history.clear();
            }
        }
        if let Some(end) = ended {
            self.last_settlement = Some(end);
            for &seat in self.cursors.seats() {
                let cursor = self.advance_cursor(seat);
                deliver(seat, cursor, None);
            }
            return;
        }
        for &seat in self.cursors.seats() {
            let visible = try_project_changes(changes, seat, self.cursors.mode())
                .expect("engine batches and active cursors share the match mode");
            if !visible.is_empty() {
                let cursor = self.advance_cursor(seat);
                deliver(seat, cursor, Some(&visible));
                self.current_round_history[seat].push(SeatHistoryUpdate {
                    cursor,
                    changes: visible,
                });
            }
        }
    }
}

// Move the batch through the canonical wire type, then give it back for
// confirmation and publication. Cloning it would also copy settlement data.
fn encode_processed(
    id: MessageId,
    result: StepResult,
    bytes: &mut Vec<u8>,
) -> Result<StepResult, RunnerError> {
    let line = LogLine::Event(LogEntry::MessageProcessed {
        message_id: id,
        status: result.status,
        changes: result.changes,
        next: result.next,
    });
    encode_line_into(&line, bytes)?;
    let LogLine::Event(LogEntry::MessageProcessed {
        status,
        changes,
        next,
        ..
    }) = line
    else {
        unreachable!("constructed a processed event")
    };
    Ok(StepResult {
        status,
        changes,
        next,
    })
}

pub(super) struct Actor<W> {
    journal: Journal<W>,
    // 仅在确认失败并准备重建时取走。此期间单场队列保持暂停。
    engine: Option<Engine>,
    last_id: MessageId,
    published: Published,
    subscribers: SeatMap<Vec<Subscriber>>,
    config: RunnerConfig,
}

impl<W: LogWriter> Actor<W> {
    pub async fn start<S: LogStore<Writer = W>>(
        game_config: GameConfig,
        store: &S,
        config: RunnerConfig,
    ) -> Result<Self, RunnerError> {
        // 在产生存储副作用前验证完整配置。
        let mode = game_config.mode;
        let engine = Engine::new(game_config.clone()).map_err(RunnerError::InvalidRules)?;
        let header = encode_line(&LogLine::Header {
            config: game_config,
        })?;
        let (writer, position) = store.create_exclusive(header.as_bytes()).await?;
        if position.byte_len() != header.len() {
            return Err(conflict("created position differs from header length").into());
        }
        Ok(Self {
            journal: Journal {
                writer,
                position,
                attempts: config.storage_attempts,
            },
            engine: Some(engine),
            last_id: MessageId::new(0),
            published: Published::new(mode),
            subscribers: SeatMap::from_fn(mode, |_| Vec::new()),
            config,
        })
    }

    pub async fn recover<S: LogStore<Writer = W>>(
        store: &S,
        config: RunnerConfig,
    ) -> Result<Self, RunnerError> {
        let writer = store.takeover().await?;
        let snapshot = read(&writer, config.storage_attempts).await?;
        let (decoded, mut replay) = decode_and_replay(&snapshot.bytes, true)?;
        let record = decoded.log;
        let mode = record.config.mode;
        let mut journal = Journal {
            writer,
            position: snapshot.position,
            attempts: config.storage_attempts,
        };
        journal.repair_tail(&snapshot, decoded.valid_bytes).await?;

        let mut published = Published::new(mode);
        let mut last_id = MessageId::new(0);
        // Replay the last settlement and active round normally. Earlier
        // history would be cleared before any subscriber could observe it.
        let last_settlement = record.events.iter().rposition(|e| {
            matches!(e, LogEntry::MessageProcessed { changes, .. }
                if changes.iter().any(|c| matches!(c, GameChange::RoundEnded { .. })))
        });
        for (index, event) in record.events.iter().enumerate() {
            if let LogEntry::MessageProcessed {
                message_id,
                changes,
                ..
            } = event
            {
                last_id = *message_id;
                if last_settlement.is_some_and(|end| index < end) {
                    published.count_batch(changes);
                } else {
                    published.apply(changes, |_, _, _| {});
                }
            }
        }
        if let Some((id, message)) = replay.trailing_received {
            let mut encoded = Vec::new();
            let result = encode_processed(id, replay.engine.submit(message), &mut encoded)?;
            journal
                .append(&encoded)
                .await
                .map_err(|e| Self::unconfirmed(id, e.into()))?;
            published.apply(&result.changes, |_, _, _| {});
            last_id = id;
        }

        Ok(Self {
            journal,
            engine: Some(replay.engine),
            last_id,
            published,
            subscribers: SeatMap::from_fn(mode, |_| Vec::new()),
            config,
        })
    }

    fn engine(&self) -> &Engine {
        self.engine
            .as_ref()
            .expect("engine present at a request boundary")
    }

    fn unconfirmed(id: MessageId, cause: RunnerError) -> RunnerError {
        RunnerError::Unconfirmed {
            message_id: id,
            cause: Box::new(cause),
        }
    }

    async fn submit_one(
        &mut self,
        id: MessageId,
        message: GameMessage,
        encoded: &mut Vec<u8>,
        changes: &mut Vec<GameChange>,
    ) -> Result<SubmitReceipt, RunnerError> {
        encode_line_into(
            &LogLine::Event(LogEntry::MessageReceived {
                message_id: id,
                message: message.clone(),
            }),
            encoded,
        )?;
        self.journal.append(encoded).await?;

        let engine = self.engine.as_mut().expect("active engine");
        let status = engine.submit_into(message.clone(), changes);
        let result = StepResult {
            status,
            changes: std::mem::take(changes),
            next: engine.next(),
        };
        let result = encode_processed(id, result, encoded)?;
        match self.journal.append(encoded).await {
            Ok(()) => {}
            Err(StoreError::Unavailable(_)) => {
                self.rebuild_after_uncertain_result(id, &message, &result, encoded)
                    .await?;
            }
            Err(error) => return Err(error.into()),
        }
        self.last_id = id;
        *changes = result.changes;
        Ok(SubmitReceipt {
            message_id: id,
            status: result.status,
            next: result.next,
        })
    }

    /// Continues using the current writer generation; a fenced instance cannot reclaim ownership via self-takeover.
    async fn rebuild_after_uncertain_result(
        &mut self,
        id: MessageId,
        message: &GameMessage,
        original: &StepResult,
        encoded: &[u8],
    ) -> Result<(), RunnerError> {
        drop(self.engine.take());
        let snapshot = read(&self.journal.writer, self.journal.attempts).await?;
        let tail = inspect_append(&snapshot, self.journal.position, encoded)?;
        let (decoded, replay) = decode_and_replay(&snapshot.bytes, false)?;
        let record = decoded.log;
        let mut engine = replay.engine;

        match (tail, replay.trailing_received) {
            (Tail::Missing, Some((pending_id, pending)))
                if pending_id == id && &pending == message =>
            {
                let rebuilt = engine.submit(pending);
                if &rebuilt != original {
                    return Err(
                        conflict("reconstructed result differs from the pending batch").into(),
                    );
                }
                self.journal.append(encoded).await?;
            }
            (Tail::Present, None) => {
                let mut end = record.events.iter().rev();
                let matching = matches!(end.next(),
                    Some(LogEntry::MessageProcessed { message_id, .. }) if *message_id == id)
                    && matches!(end.next(), Some(LogEntry::MessageReceived {
                        message_id, message: stored,
                    }) if *message_id == id && stored == message);
                if !matching {
                    return Err(conflict("recovered tail belongs to another input").into());
                }
                self.journal.position = snapshot.position;
            }
            _ => return Err(conflict("committed tail does not match the pending receipt").into()),
        }
        self.engine = Some(engine);
        Ok(())
    }

    fn watch(&mut self, seat: Seat) -> Result<SeatWatch, RunnerError> {
        let engine = self.engine();
        if !engine.state().config.mode.contains_seat(seat) {
            return Err(RunnerError::InvalidSeat(seat));
        }
        let mut observation = project_state(engine.state(), seat)?;
        observation
            .last_settlement
            .clone_from(&self.published.last_settlement);
        let prompt = SeatPrompt::current(engine, seat, &engine.next());
        let cursor = self.published.cursors[seat];
        let round_history = self.published.current_round_history[seat].clone();
        let (subscriber, updates) = Subscriber::channel(self.config.subscriber_capacity);
        let subscribers = &mut self.subscribers[seat];
        subscribers.retain(Subscriber::is_open);
        subscribers.push(subscriber);
        Ok(SeatWatch {
            observation,
            prompt,
            cursor,
            round_history,
            updates,
        })
    }

    fn publish(&mut self, changes: &[GameChange], next: &NextStep) {
        let engine = self.engine.as_ref().expect("confirmed engine");
        let subscribers = &mut self.subscribers;
        self.published.apply(changes, |seat, cursor, retained| {
            subscribers[seat].retain(|subscriber| {
                subscriber.deliver(|| SeatUpdate {
                    cursor,
                    changes: retained.map_or_else(
                        || {
                            try_project_changes(changes, seat, engine.state().config.mode)
                                .expect("engine batches and subscribers share the match mode")
                        },
                        <[_]>::to_vec,
                    ),
                    prompt: SeatPrompt::current(engine, seat, next),
                })
            });
        });
    }

    pub async fn run(mut self, mut rx: mpsc::Receiver<Command>) -> Result<(), RunnerError> {
        // Submissions are serialized. Reuse storage only after append retries
        // and publication of the previous batch have both completed.
        let mut encoded = Vec::new();
        let mut changes = Vec::new();
        let outcome = loop {
            match rx.recv().await {
                None | Some(Command::Shutdown) => break Ok(()),
                Some(Command::Current(reply)) => {
                    let _ = reply.send(Ok(ServerRequestView::current(self.engine())));
                }
                Some(Command::Watch { seat, reply }) => {
                    let _ = reply.send(self.watch(seat));
                }
                Some(Command::Submit { message, reply }) => {
                    let Some(id) = self.last_id.next() else {
                        let _ = reply.send(Err(RunnerError::MessageIdsExhausted));
                        break Err(RunnerError::MessageIdsExhausted);
                    };
                    match self
                        .submit_one(id, message, &mut encoded, &mut changes)
                        .await
                    {
                        Ok(receipt) => {
                            self.publish(&changes, &receipt.next);
                            let _ = reply.send(Ok(receipt));
                        }
                        Err(cause) => {
                            let error = Self::unconfirmed(id, cause);
                            let _ = reply.send(Err(error.clone()));
                            break Err(error);
                        }
                    }
                }
            }
        };
        rx.close();
        drop(self);
        while let Some(command) = rx.recv().await {
            command.close();
        }
        outcome
    }
}
