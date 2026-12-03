//! Mortal AI adapter bridging [`crate::engine::Engine`] / [`crate::runner::RunnerHandle`]
//! with official Mortal processes or custom MJAI inference backends via MJAI JSONL.

mod adapter;
mod choice;
mod process;
mod view;

use std::error::Error;
use std::fmt;
use std::time::Duration;

use crate::core::GameMode;
use crate::engine::RejectReason;
use crate::mjai::Event;
use crate::runner::{RunnerError, SeatStreamError};

pub use adapter::{record_seat_to_mjai, review_mjai_events, MortalDecision, MortalSeat};
pub use choice::{
    action_to_mjai, choice_from_mjai_action, choice_from_mjai_response,
    choice_from_mjai_riichi_discard, response_to_mjai,
};
pub use process::{MortalBackend, MortalProcess, MortalProcessConfig, MortalReply, ReplyMode};

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MortalError {
    UnsupportedMode(GameMode),
    MidRoundAttach,
    MissingTriggerEvent,
    InvalidTile(String),
    UnexpectedEvent { expected: String, got: Box<Event> },
    IllegalBotAction { event: Box<Event> },
    Spawn(String),
    Io(String),
    Timeout(Duration),
    ProcessExited { status: Option<i32>, stderr: String },
    Protocol(String),
    Runner(RunnerError),
    Stream(SeatStreamError),
    SubmitRejected(RejectReason),
}

impl fmt::Display for MortalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedMode(mode) => {
                write!(f, "Mortal only supports four-player games, got {mode:?}")
            }
            Self::MidRoundAttach => {
                f.write_str("Mortal must be attached before a round starts (AwaitWall)")
            }
            Self::MissingTriggerEvent => {
                f.write_str("received a prompt without a triggering visible MJAI event")
            }
            Self::InvalidTile(tile) => write!(f, "invalid MJAI tile from bot: {tile}"),
            Self::UnexpectedEvent { expected, got } => {
                write!(f, "expected {expected} from Mortal, got {got:?}")
            }
            Self::IllegalBotAction { event } => {
                write!(f, "Mortal proposed an action not in legal options: {event:?}")
            }
            Self::Spawn(detail) => write!(f, "failed to spawn Mortal process: {detail}"),
            Self::Io(detail) => write!(f, "Mortal process I/O error: {detail}"),
            Self::Timeout(limit) => write!(f, "Mortal did not reply within {limit:?}"),
            Self::ProcessExited { status, stderr } => {
                if stderr.is_empty() {
                    write!(f, "Mortal process exited unexpectedly (code={status:?})")
                } else {
                    write!(f, "Mortal process exited unexpectedly (code={status:?}): {stderr}")
                }
            }
            Self::Protocol(detail) => write!(f, "Mortal protocol error: {detail}"),
            Self::Runner(err) => write!(f, "runner error: {err}"),
            Self::Stream(err) => write!(f, "seat stream error: {err}"),
            Self::SubmitRejected(reason) => write!(f, "engine rejected Mortal choice: {reason}"),
        }
    }
}

impl Error for MortalError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Runner(err) => Some(err),
            Self::Stream(err) => Some(err),
            Self::SubmitRejected(reason) => Some(reason),
            _ => None,
        }
    }
}

impl From<RunnerError> for MortalError {
    fn from(err: RunnerError) -> Self {
        Self::Runner(err)
    }
}

impl From<SeatStreamError> for MortalError {
    fn from(err: SeatStreamError) -> Self {
        Self::Stream(err)
    }
}
