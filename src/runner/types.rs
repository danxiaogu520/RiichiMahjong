use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::core::{Action, Response, Seat, SeatMap};
use crate::engine::{ChoiceOptions, Engine, NextStep, SubmitStatus, WindowId};
use crate::rules::RulesError;
use crate::trace::{
    LogError, MessageId, SeatCursor, SeatHistoryUpdate, SeatObservation, SeatVisibleChange,
};

use super::store::StoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerConfig {
    pub command_capacity: usize,
    pub subscriber_capacity: usize,
    /// Maximum attempts (including the first) per append, truncate, or verification read phase.
    /// If `MessageProcessed` is still missing after recovery, a second append phase may run
    /// (up to `2 * storage_attempts` total); reads are counted independently.
    pub storage_attempts: usize,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            command_capacity: 64,
            subscriber_capacity: 32,
            storage_attempts: 3,
        }
    }
}

impl RunnerConfig {
    /// Checks queue capacities and storage attempts without a Tokio runtime or storage access.
    /// Startup and recovery repeat this check before opening the log.
    ///
    /// Returns [`RunnerError::InvalidConfig`] if either capacity is outside
    /// `1..=tokio::sync::Semaphore::MAX_PERMITS` or `storage_attempts` is zero.
    ///
    /// ```
    /// use riichi_mahjong::runner::{RunnerConfig, RunnerError};
    ///
    /// let config = RunnerConfig { command_capacity: 128, ..Default::default() };
    /// config.validate()?;
    /// # Ok::<(), RunnerError>(())
    /// ```
    pub fn validate(self) -> Result<(), RunnerError> {
        let max = tokio::sync::Semaphore::MAX_PERMITS;
        if !(1..=max).contains(&self.command_capacity) {
            return Err(RunnerError::InvalidConfig("invalid command capacity"));
        }
        if !(1..=max).contains(&self.subscriber_capacity) {
            return Err(RunnerError::InvalidConfig("invalid subscriber capacity"));
        }
        if self.storage_attempts == 0 {
            return Err(RunnerError::InvalidConfig(
                "storage_attempts must be positive",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunnerError {
    Closed,
    /// Command entered the runner queue, but the reply channel closed unexpectedly; query committed state.
    ReplyLost,
    NoRuntime,
    InvalidConfig(&'static str),
    InvalidRules(RulesError),
    InvalidSeat(Seat),
    Log(LogError),
    Store(StoreError),
    Unconfirmed {
        message_id: MessageId,
        cause: Box<RunnerError>,
    },
    MessageIdsExhausted,
    Task(String),
}

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("runner is closed"),
            Self::ReplyLost => f.write_str("runner stopped before returning the request outcome"),
            Self::NoRuntime => f.write_str("a Tokio runtime is required to start the runner"),
            Self::InvalidConfig(detail) => f.write_str(detail),
            Self::InvalidRules(e) => write!(f, "invalid game rules: {e}"),
            Self::InvalidSeat(seat) => write!(f, "seat {seat:?} is inactive in this game mode"),
            Self::Log(e) => write!(f, "record error: {e}"),
            Self::Store(e) => write!(f, "store error: {e}"),
            Self::Unconfirmed { message_id, cause } => {
                write!(
                    f,
                    "message {} has no confirmed receipt: {cause}",
                    message_id.raw()
                )
            }
            Self::MessageIdsExhausted => f.write_str("message id space exhausted"),
            Self::Task(detail) => write!(f, "runner task failed: {detail}"),
        }
    }
}

impl Error for RunnerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidRules(e) => Some(e),
            Self::Log(e) => Some(e),
            Self::Store(e) => Some(e),
            Self::Unconfirmed { cause, .. } => Some(cause.as_ref()),
            _ => None,
        }
    }
}

impl From<LogError> for RunnerError {
    fn from(e: LogError) -> Self {
        Self::Log(e)
    }
}

impl From<StoreError> for RunnerError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitReceipt {
    pub message_id: MessageId,
    pub status: SubmitStatus,
    pub next: NextStep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SeatOptions {
    Actions(Vec<Action>),
    Responses(Vec<Response>),
}

impl SeatOptions {
    pub fn deduplicated(
        &self,
        drawn: Option<crate::core::Tile>,
        aka: crate::rules::AkaDora,
    ) -> Self {
        match self {
            Self::Actions(actions) => {
                Self::Actions(crate::engine::deduplicate_actions(actions, drawn, aka))
            }
            Self::Responses(responses) => {
                Self::Responses(crate::engine::deduplicate_responses(responses, aka))
            }
        }
    }
}

impl From<ChoiceOptions<'_>> for SeatOptions {
    fn from(value: ChoiceOptions<'_>) -> Self {
        match value {
            ChoiceOptions::Actions(actions) => Self::Actions(actions.to_vec()),
            ChoiceOptions::Responses(responses) => Self::Responses(responses.to_vec()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatPrompt {
    pub window_id: WindowId,
    pub options: SeatOptions,
}

impl SeatPrompt {
    pub(super) fn current(engine: &Engine, seat: Seat, next: &NextStep) -> Option<Self> {
        let &NextStep::Choose {
            window_id,
            ref pending,
        } = next
        else {
            return None;
        };
        if !pending[seat] {
            return None;
        }
        engine.options(window_id, seat).map(|options| Self {
            window_id,
            options: options.into(),
        })
    }
}

/// Trusted server-only view ordered by fixed seat; locked seats have `None` pending options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerRequestView {
    pub next: NextStep,
    pub pending_options: SeatMap<Option<SeatOptions>>,
}

impl ServerRequestView {
    pub(super) fn current(engine: &Engine) -> Self {
        let mode = engine.state().config.mode;
        let next = engine.next();
        let pending_options = match &next {
            NextStep::Choose { window_id, .. } => SeatMap::from_fn(mode, |seat| {
                engine.options(*window_id, seat).map(SeatOptions::from)
            }),
            _ => SeatMap::from_fn(mode, |_| None),
        };
        Self {
            next,
            pending_options,
        }
    }

    pub fn options(&self, seat: Seat) -> Option<&SeatOptions> {
        self.pending_options.get(seat).and_then(Option::as_ref)
    }
}

#[derive(Debug)]
pub struct SeatWatch {
    pub observation: SeatObservation,
    pub prompt: Option<SeatPrompt>,
    pub cursor: SeatCursor,
    /// All visible delta batches for this seat from `RoundStarted` through `cursor` in the active round
    /// (empty while in `AwaitWall` or `Finished`).
    pub round_history: Vec<SeatHistoryUpdate>,
    pub updates: SeatUpdateStream,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatUpdate {
    pub cursor: SeatCursor,
    pub changes: Vec<SeatVisibleChange>,
    /// Complete current prompt for this seat after applying `changes` (`None` closes any prior prompt).
    #[serde(deserialize_with = "Option::<SeatPrompt>::deserialize")]
    pub prompt: Option<SeatPrompt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SeatStreamError {
    Lagged,
}

impl fmt::Display for SeatStreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("seat subscription fell behind; obtain a fresh watch")
    }
}

impl Error for SeatStreamError {}

#[derive(Debug)]
pub struct SeatUpdateStream {
    rx: mpsc::Receiver<SeatUpdate>,
    lagged: Arc<AtomicBool>,
    ended: bool,
}

impl SeatUpdateStream {
    /// Delivers all contiguous buffered updates first; reports `Lagged` once upon overflow, then ends the stream.
    pub async fn recv(&mut self) -> Result<Option<SeatUpdate>, SeatStreamError> {
        if self.ended {
            return Ok(None);
        }
        if let Some(update) = self.rx.recv().await {
            return Ok(Some(update));
        }
        self.ended = true;
        if self.lagged.load(Ordering::Acquire) {
            Err(SeatStreamError::Lagged)
        } else {
            Ok(None)
        }
    }
}

pub(super) struct Subscriber {
    tx: mpsc::Sender<SeatUpdate>,
    lagged: Arc<AtomicBool>,
}

impl Subscriber {
    pub(super) fn channel(capacity: usize) -> (Self, SeatUpdateStream) {
        let (tx, rx) = mpsc::channel(capacity);
        let lagged = Arc::new(AtomicBool::new(false));
        (
            Self {
                tx,
                lagged: Arc::clone(&lagged),
            },
            SeatUpdateStream {
                rx,
                lagged,
                ended: false,
            },
        )
    }

    pub(super) fn is_open(&self) -> bool {
        !self.tx.is_closed()
    }

    pub(super) fn deliver(&self, update: impl FnOnce() -> SeatUpdate) -> bool {
        match self.tx.try_reserve() {
            Ok(slot) => {
                slot.send(update());
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.lagged.store(true, Ordering::Release);
                false
            }
        }
    }
}
