use super::{Event, Record};
use crate::core::Seat;
use crate::engine::{EventTracker, PlayerView, TrackerError};
use crate::rules::GameConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    InvalidRecord { detail: String },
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
        let Self::InvalidRecord { detail } = self;
        f.write_str(detail)
    }
}
impl std::error::Error for RecordError {}
impl From<TrackerError> for RecordError {
    fn from(e: TrackerError) -> Self {
        Self::invalid(e.to_string())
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
            return Err(RecordError::invalid("seat outside record perspective"));
        }
        Ok(())
    }
    /// Produce a standalone, restricted record. Never pass a full record to a live bot.
    pub fn project(&self, seat: Seat) -> Result<Self, RecordError> {
        self.check_seat(seat)?;
        let mut out = self.clone();
        out.observer = Some(seat);
        out.walls.clear();
        out.events.retain_mut(|event| {
            match event {
                Event::RoundStarted { hands, .. } => {
                    for (s, hand) in hands.iter_mut() {
                        if s != seat {
                            hand.fill(None);
                        }
                    }
                }
                Event::Draw { seat: actor, tile } if *actor != seat => *tile = None,
                Event::ResponseSubmitted { seat: actor }
                | Event::FuritenChanged { seat: actor, .. } => return *actor == seat,
                _ => {}
            }
            true
        });
        Ok(out)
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
            .ok_or_else(|| RecordError::invalid("position beyond record"))?;
        let mut tracker = EventTracker::for_seat(self.config.clone(), seat)?;
        for event in events {
            tracker.apply_observation(event)?;
        }
        let mut view = tracker.view_for(seat)?;
        if matches!(events.last(), Some(Event::RoundEnded | Event::GameEnded)) {
            view.round = None;
        }
        if matches!(events.last(), Some(Event::GameEnded)) {
            if let Some(result) = &self.result {
                view.points = Some(result.points);
                view.riichi_sticks = result.unallocated_riichi_sticks;
            }
        }
        Ok(view)
    }
}
