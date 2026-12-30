use super::util;
use crate::core::{GameMode, Seat, SeatMap};
use crate::record::{Event, WallEvidence};
pub use crate::record::{
    Record, RecordSource, ReplayPlayer, ReplaySettlement, ReplayWinner, ReplayYaku,
};
use crate::rules::{AkaDora, GameConfig, GameLength};
use std::{error::Error, fmt};
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplayError {
    /// The input slice already exceeded the configured byte limit.
    InputTooLarge {
        limit: usize,
        actual: usize,
    },
    /// Plain or expanded data exceeded the byte limit. Decoding stopped early.
    DecompressedTooLarge {
        limit: usize,
    },
    Io(String),
    Utf8(String),
    Format(String),
    Xml(String),
    Json(String),
    Protobuf(String),
    InvalidSeat(Seat),
    InvalidTile(String),
    UnsupportedFormat(String),
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge { limit, actual } => write!(
                f,
                "replay input is {actual} bytes, exceeding the {limit}-byte limit"
            ),
            Self::DecompressedTooLarge { limit } => {
                write!(f, "decoded replay exceeds the {limit}-byte limit")
            }
            Self::Io(detail) => write!(f, "replay I/O error: {detail}"),
            Self::Utf8(detail) => write!(f, "replay UTF-8 error: {detail}"),
            Self::Format(detail) => write!(f, "invalid replay format: {detail}"),
            Self::Xml(detail) => write!(f, "XML replay error: {detail}"),
            Self::Json(detail) => write!(f, "JSON replay error: {detail}"),
            Self::Protobuf(detail) => write!(f, "protobuf replay error: {detail}"),
            Self::InvalidSeat(seat) => write!(f, "seat {seat:?} is inactive in this replay"),
            Self::InvalidTile(tile) => write!(f, "invalid tile representation: {tile}"),
            Self::UnsupportedFormat(detail) => write!(f, "unsupported replay format: {detail}"),
        }
    }
}

impl Error for ReplayError {}

/// Scratch space while the source format resolves a single round.
pub(crate) struct RoundBuffer {
    pub events: Vec<Event>,
    pub settlement: ReplaySettlement,
    pub wall_hint: Option<String>,
}
pub(crate) fn preset(
    source: RecordSource,
    mode: GameMode,
    length: Option<GameLength>,
    red: bool,
) -> GameConfig {
    let length = length.unwrap_or(GameLength::Hanchan);
    let mut config = match source {
        RecordSource::TenhouXml | RecordSource::TenhouJson => GameConfig::tenhou(mode, length),
        RecordSource::RiichiCityJson => GameConfig::riichi_city(mode, length),
        _ => GameConfig::majsoul(mode, length),
    };
    if !red {
        config.agari.aka_dora = AkaDora::Disabled;
    }
    config
}

/// Append one completed or truncated round to the record as soon as it is parsed.
pub(crate) struct RecordWriter {
    record: Record,
    next_round: usize,
}
impl RecordWriter {
    pub fn new(source: RecordSource, config: GameConfig) -> Self {
        let mut record = Record::new(config);
        record.source = source;
        record.inferred_rules = source != RecordSource::Engine;
        Self {
            record,
            next_round: 0,
        }
    }
    pub fn reserve_events(&mut self, count: usize) {
        self.record.events.reserve(count);
    }
    /// Returns the emptied event buffer for reuse by streaming parsers.
    pub fn push(&mut self, mut round: RoundBuffer) -> Result<Vec<Event>, ReplayError> {
        let record = &mut self.record;
        let index = self.next_round;
        if let Some(hint) = round.wall_hint {
            record
                .walls
                .insert(index, wall(record.source, record.config.mode, hint)?);
        }
        let missing = round.events.iter().any(|e| {
            matches!(
                e,
                Event::Win { deltas: None, .. } | Event::DrawnRound { deltas: None, .. }
            )
        });
        if missing {
            match &mut round.settlement {
                ReplaySettlement::Draw { deltas, .. } | ReplaySettlement::Agari { deltas, .. } => {
                    *deltas = None
                }
                _ => {}
            }
        }
        if !matches!(round.settlement, ReplaySettlement::Incomplete) {
            record.settlements.insert(index, round.settlement);
        }
        if record.events.capacity() == 0 {
            record.events = std::mem::take(&mut round.events);
        } else {
            record.events.append(&mut round.events);
        }

        self.next_round += 1;
        Ok(round.events)
    }
    pub fn finish(mut self, players: SeatMap<ReplayPlayer>) -> Result<Record, ReplayError> {
        if players.mode() != self.record.config.mode {
            return Err(ReplayError::Format(
                "player count changed during the game".into(),
            ));
        }
        if players.values().all(|p| p.final_points.is_some()) {
            self.record.events.push(Event::GameEnded);
        }
        self.record.players = players;
        Ok(self.record)
    }
}
// Indices are source positions, never inferred from draws or sorted hands.
pub(super) fn wall(
    platform: RecordSource,
    mode: GameMode,
    hint: String,
) -> Result<WallEvidence, ReplayError> {
    let mut evidence = WallEvidence::default();
    match platform {
        RecordSource::RiichiCityJson => {
            for (index, code) in hint.split(',').enumerate().take(mode.wall_len()) {
                let id = u32::from_str_radix(code, 16)
                    .map_err(|_| ReplayError::InvalidTile(code.into()))?;
                if let Some(name) = util::parse_riichi_city_tile(id)? {
                    evidence.positions.insert(index, name);
                }
            }
        }
        RecordSource::MajsoulJson | RecordSource::MajsoulProtobuf
            if hint.is_ascii() && hint.len() == mode.wall_len() * 2 =>
        {
            for (index, chunk) in hint.as_bytes().as_chunks::<2>().0.iter().enumerate() {
                let name = std::str::from_utf8(chunk).expect("ASCII");
                if name != "??" {
                    evidence
                        .positions
                        .insert(index, util::parse_majsoul_tile(name)?);
                }
            }
        }
        _ => {}
    }
    evidence.source_hint = Some(hint);
    Ok(evidence)
}

#[test]
fn sparse_wall_preserves_gaps_and_opaque_seeds_stay_opaque() {
    for (platform, hint, expected) in [
        (RecordSource::RiichiCityJson, "01,00,09", vec![0, 2]),
        (RecordSource::TenhouXml, "opaque-seed", vec![]),
    ] {
        let evidence = wall(platform, GameMode::ThreePlayer, hint.into()).unwrap();
        assert_eq!(evidence.source_hint.as_deref(), Some(hint));
        assert_eq!(
            evidence.positions.keys().copied().collect::<Vec<_>>(),
            expected
        );
        let json = serde_json::to_vec(&evidence).unwrap();
        assert_eq!(
            serde_json::from_slice::<WallEvidence>(&json).unwrap(),
            evidence
        );
    }
}
