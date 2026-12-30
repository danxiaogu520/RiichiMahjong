use super::{Event, Record};
use crate::core::Seat;
use crate::engine::{EventTracker, PlayerView, TrackerError};
use crate::rules::GameConfig;
use crate::trace::LogError;

/// Failures while projecting, converting or replaying a game timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecordError {
    /// Inactive seat or a seat outside the record's restricted perspective.
    InvalidSeat(Seat),
    /// The requested event prefix exceeds the number of recorded events.
    PositionOutOfBounds {
        requested: usize,
        len: usize,
    },
    Tracker(TrackerError),
    /// Zero-based round and round-local event indices in an audit.
    AtEvent {
        round_index: usize,
        event_index: usize,
        source: TrackerError,
    },
    Log(LogError),
    InvalidRecord {
        detail: String,
    },
}
impl RecordError {
    pub(super) fn invalid(detail: impl Into<String>) -> Self {
        Self::InvalidRecord {
            detail: detail.into(),
        }
    }
}
impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSeat(seat) => write!(f, "seat {seat:?} outside record perspective"),
            Self::PositionOutOfBounds { requested, len } => {
                write!(f, "position {requested} beyond record length {len}")
            }
            Self::Tracker(error) => error.fmt(f),
            Self::AtEvent {
                round_index,
                event_index,
                source,
            } => write!(f, "round {round_index} event {event_index}: {source}"),
            Self::Log(error) => error.fmt(f),
            Self::InvalidRecord { detail } => f.write_str(detail),
        }
    }
}
impl std::error::Error for RecordError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Tracker(error) | Self::AtEvent { source: error, .. } => Some(error),
            Self::Log(error) => Some(error),
            _ => None,
        }
    }
}
impl From<TrackerError> for RecordError {
    fn from(e: TrackerError) -> Self {
        Self::Tracker(e)
    }
}
impl From<LogError> for RecordError {
    fn from(e: LogError) -> Self {
        Self::Log(e)
    }
}

/// End of input alone never means game over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    NotStarted,
    Playing,
    BetweenRounds,
    Finished,
}

impl Record {
    pub fn len(&self) -> usize {
        self.events.len()
    }
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
    pub fn progress(&self) -> Progress {
        match self.events.last() {
            None => Progress::NotStarted,
            Some(Event::GameEnded) => Progress::Finished,
            Some(Event::RoundEnded | Event::Win { .. } | Event::DrawnRound { .. }) => {
                Progress::BetweenRounds
            }
            _ => Progress::Playing,
        }
    }
    pub fn observer(&self) -> Option<Seat> {
        self.observer
    }
    pub fn for_seat(config: GameConfig, seat: Seat) -> Result<Self, RecordError> {
        let mut record = Self::new(config);
        record.check_seat(seat)?;
        record.observer = Some(seat);
        Ok(record)
    }
    pub(crate) fn check_seat(&self, seat: Seat) -> Result<(), RecordError> {
        if !self.config.mode.contains_seat(seat) || self.observer.is_some_and(|s| s != seat) {
            return Err(RecordError::InvalidSeat(seat));
        }
        Ok(())
    }
    /// Produce a standalone, restricted record. Never pass a full record to a live bot.
    pub fn project(&self, seat: Seat) -> Result<Self, RecordError> {
        self.check_seat(seat)?;
        let mut events = Vec::with_capacity(self.events.len());
        for event in &self.events {
            match *event {
                Event::ResponseSubmitted { seat: actor }
                | Event::FuritenChanged { seat: actor, .. }
                    if actor != seat =>
                {
                    continue
                }
                Event::Draw { seat: actor, tile } => events.push(Event::Draw {
                    seat: actor,
                    tile: if actor == seat { tile } else { None },
                }),
                Event::Discard {
                    seat,
                    tile,
                    tsumogiri,
                } => {
                    events.push(Event::Discard {
                        seat,
                        tile,
                        tsumogiri,
                    });
                }
                _ => {
                    let mut projected = event.clone();
                    if let Event::RoundStarted { hands, .. } = &mut projected {
                        for (s, hand) in hands.iter_mut() {
                            if s != seat {
                                hand.fill(None);
                            }
                        }
                    }
                    events.push(projected);
                }
            }
        }
        // A native record can contain every wall position for every round.
        // Leave the evidence out when constructing the restricted record.
        Ok(Self {
            config: self.config.clone(),
            inferred_rules: self.inferred_rules,
            observer: Some(seat),
            result: self.result.clone(),
            source: self.source,
            rule_label: self.rule_label.clone(),
            game_id: self.game_id.clone(),
            players: self.players.clone(),
            settlements: self.settlements.clone(),
            events,
            walls: Default::default(),
        })
    }
    pub fn view_for(&self, seat: Seat) -> Result<PlayerView, RecordError> {
        self.view_at(self.len(), seat)
    }
    /// Replay exactly the requested event prefix without reading the wall or future events.
    pub fn view_at(&self, count: usize, seat: Seat) -> Result<PlayerView, RecordError> {
        self.check_seat(seat)?;
        let events = self
            .events
            .get(..count)
            .ok_or(RecordError::PositionOutOfBounds {
                requested: count,
                len: self.len(),
            })?;
        let tracker = EventTracker::for_seat(self.config.clone(), seat)?.replay_prefix(events)?;
        let mut view = tracker.view_for(seat)?;
        if matches!(events.last(), Some(Event::GameEnded)) {
            if let Some(result) = &self.result {
                view.points = Some(result.points);
                view.riichi_sticks = result.unallocated_riichi_sticks;
            }
        }
        Ok(view)
    }
}
