use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::core::SeatMap;
use crate::engine::{GameChange, GameMessage, NextStep, SubmitStatus};
use crate::rules::GameConfig;

use super::RecordFingerprint;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageId(u64);

impl MessageId {
    pub const fn new(value: u64) -> Self { Self(value) }
    pub const fn raw(self) -> u64 { self.0 }
    pub fn next(self) -> Option<Self> { self.0.checked_add(1).map(Self) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameRecord {
    pub config: GameConfig,
    pub events: Vec<GameEvent>,
}

impl GameRecord {
    pub fn new(config: GameConfig) -> Self {
        Self { config, events: Vec::new() }
    }

    /// Iterates completed receive/process pairs in order, returning any complete unprocessed trailing message separately.
    pub(super) fn walk<'a>(
        &'a self,
        mut visit: impl FnMut(Batch<'a>) -> Result<(), RecordError>,
    ) -> Result<Option<(MessageId, &'a GameMessage)>, RecordError> {
        for (index, pair) in self.events.chunks(2).enumerate() {
            let expected = MessageId::new(index as u64 + 1);
            let GameEvent::MessageReceived { message_id, message } = &pair[0] else {
                return Err(RecordError::invalid(Some(expected), "expected message_received"));
            };
            if *message_id != expected {
                return Err(RecordError::invalid(Some(expected), "non-contiguous received message_id"));
            }
            let Some(processed) = pair.get(1) else { return Ok(Some((expected, message))) };
            let GameEvent::MessageProcessed { message_id, status, changes, next } = processed else {
                return Err(RecordError::invalid(Some(expected), "expected message_processed"));
            };
            if *message_id != expected {
                return Err(RecordError::invalid(Some(expected), "processed message_id differs from receipt"));
            }
            visit(Batch { id: expected, message, status, changes, next })?;
        }
        Ok(None)
    }
}

pub(super) struct Batch<'a> {
    pub id: MessageId,
    pub message: &'a GameMessage,
    pub status: &'a SubmitStatus,
    pub changes: &'a [GameChange],
    pub next: &'a NextStep,
}

/// Optional display and archival metadata excluded from [`GameRecord::fingerprint`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_names: Option<SeatMap<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
}

/// Archived match envelope pairing optional display metadata with a deterministic [`GameRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchivedRecord {
    pub metadata: RecordMetadata,
    pub record: GameRecord,
}

impl ArchivedRecord {
    pub fn new(record: GameRecord, metadata: RecordMetadata) -> Self {
        Self { metadata, record }
    }

    fn validate_metadata(&self) -> Result<(), RecordError> {
        if let Some(names) = &self.metadata.player_names {
            if names.mode() != self.record.config.mode {
                return Err(RecordError::invalid(
                    None,
                    "metadata.player_names length does not match record game mode",
                ));
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), RecordError> {
        self.validate_metadata()?;
        self.record.validate()
    }

    pub fn validate_complete(&self) -> Result<(), RecordError> {
        self.validate_metadata()?;
        self.record.validate_complete()
    }

    /// Computes the semantic fingerprint solely from the inner [`GameRecord`], independent of metadata.
    pub fn fingerprint(&self) -> Result<RecordFingerprint, RecordError> {
        self.validate_metadata()?;
        self.record.fingerprint()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordLine {
    Header { config: GameConfig },
    Event(GameEvent),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum GameEvent {
    MessageReceived {
        message_id: MessageId,
        message: GameMessage,
    },
    MessageProcessed {
        message_id: MessageId,
        status: SubmitStatus,
        changes: Vec<GameChange>,
        next: NextStep,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecordError {
    Json { detail: String },
    Jsonl { line: usize, detail: String },
    MissingHeader,
    DuplicateHeader { line: usize },
    CorruptMiddle { line: usize, detail: String },
    InvalidRecord { message_id: Option<MessageId>, detail: String },
    ReplayMismatch { message_id: MessageId, field: &'static str },
}

impl RecordError {
    pub(super) fn invalid(id: Option<MessageId>, detail: impl Into<String>) -> Self {
        Self::InvalidRecord { message_id: id, detail: detail.into() }
    }
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json { detail } => write!(f, "record JSON: {detail}"),
            Self::Jsonl { line, detail } => write!(f, "record JSONL line {line}: {detail}"),
            Self::MissingHeader => f.write_str("the first JSONL line must be the record header"),
            Self::DuplicateHeader { line } => write!(f, "duplicate header on line {line}"),
            Self::CorruptMiddle { line, detail } => write!(f, "corrupt non-final line {line}: {detail}"),
            Self::InvalidRecord { message_id: Some(id), detail } => write!(f, "message {}: {detail}", id.raw()),
            Self::InvalidRecord { message_id: None, detail } => write!(f, "invalid record: {detail}"),
            Self::ReplayMismatch { message_id, field } => {
                write!(f, "replay first differs at message {} in {field}", message_id.raw())
            }
        }
    }
}

impl Error for RecordError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_numbers_increment_and_round_trip_as_integers() {
        assert_eq!(MessageId::new(1).next(), Some(MessageId::new(2)));
        assert_eq!(MessageId::new(u64::MAX).next(), None);
        assert_eq!(serde_json::to_string(&MessageId::new(9)).unwrap(), "9");
    }
}
