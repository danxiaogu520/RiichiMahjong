use std::error::Error;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::core::{GameMode, Seat, SeatMap, TileType};
use crate::engine::RiichiSticks;
use crate::mjai::{self, Event};
use crate::rules::{AkaDora, GameConfig, GameLength};

/// Source format of an imported replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReplayPlatform {
    TenhouXml,
    TenhouJson,
    MajsoulProtobuf,
    MajsoulJson,
    RiichiCityJson,
    Mjai,
    NativeRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayPlayer {
    pub seat: Seat,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_points: Option<i32>,
    /// Platform-reported final score (including placement bonus) in thousands of points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_score: Option<String>,
}

impl ReplayPlayer {
    pub fn simple(seat: Seat, name: impl Into<String>) -> Self {
        Self {
            seat,
            name: name.into(),
            account_id: None,
            rank: None,
            rating: None,
            final_points: None,
            final_score: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayYaku {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub han: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayWinner {
    pub seat: Seat,
    pub from: Seat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winning_tile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub han: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fu: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<i32>,
    pub yakuman: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub yaku: Vec<ReplayYaku>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deltas: Option<SeatMap<i32>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplaySettlement {
    Agari {
        winners: Vec<ReplayWinner>,
        deltas: SeatMap<i32>,
    },
    Draw {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        declarer: Option<Seat>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tenpai: Option<SeatMap<bool>>,
        deltas: SeatMap<i32>,
    },
    Incomplete,
}

/// Parsed single round retaining starting points, dora/ura indicators, settlement details,
/// and chronologically ordered MJAI events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayRound {
    pub round_wind: TileType,
    pub kyoku: u8,
    pub honba: u16,
    /// Unclaimed riichi sticks on the table at round start (`riichi_sticks.points()` gives raw points).
    pub riichi_sticks: RiichiSticks,
    pub dealer: Seat,
    pub points: SeatMap<i32>,
    pub initial_hands: SeatMap<Vec<String>>,
    pub dora_indicators: Vec<String>,
    pub ura_indicators: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_hint: Option<String>,
    pub events: Vec<Event>,
    pub settlement: ReplaySettlement,
}

/// Unified imported replay structure supporting both 4-player and 3-player matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replay {
    pub platform: ReplayPlatform,
    /// Complete rules from the native record. Older replays and external imports omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<GameConfig>,
    pub mode: GameMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<GameLength>,
    pub red_fives: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_label: Option<String>,
    pub players: SeatMap<ReplayPlayer>,
    pub rounds: Vec<ReplayRound>,
}

impl Replay {
    /// Returns the recorded rules when available, otherwise infers a preset from the
    /// platform, mode, length, and red-dora flags.
    pub fn suggested_config(&self) -> GameConfig {
        if let Some(config) = &self.config {
            return config.clone();
        }
        let length = self.length.unwrap_or(GameLength::Hanchan);
        let mut config = match self.platform {
            ReplayPlatform::TenhouXml | ReplayPlatform::TenhouJson => {
                GameConfig::tenhou(self.mode, length)
            }
            ReplayPlatform::RiichiCityJson => GameConfig::riichi_city(self.mode, length),
            ReplayPlatform::MajsoulProtobuf
            | ReplayPlatform::MajsoulJson
            | ReplayPlatform::Mjai
            | ReplayPlatform::NativeRecord => GameConfig::majsoul(self.mode, length),
        };
        config.agari.aka_dora = if self.red_fives {
            match self.mode {
                GameMode::FourPlayer => AkaDora::STANDARD_FOUR_PLAYER,
                GameMode::ThreePlayer => AkaDora::STANDARD_THREE_PLAYER,
            }
        } else {
            AkaDora::Disabled
        };
        config
    }

    pub fn player_names(&self) -> Vec<String> {
        self.players.values().map(|p| p.name.clone()).collect()
    }

    /// Exports the full omniscient MJAI event stream (including `start_game` and `end_game`).
    pub fn to_mjai_events(&self) -> Vec<Event> {
        let mut events = Vec::new();
        let names = self.player_names();
        let names = if names.iter().all(String::is_empty) { Vec::new() } else { names };
        events.push(Event::StartGame { names });
        for round in &self.rounds {
            events.extend(round.events.iter().cloned());
        }
        events.push(Event::EndGame);
        events
    }

    /// Exports a seat-filtered MJAI event stream with other seats' hands and draws masked as `?`
    /// (ready for Mortal review).
    pub fn seat_mjai_events(&self, observer: Seat) -> Result<Vec<Event>, ReplayError> {
        if !self.mode.contains_seat(observer) {
            return Err(ReplayError::InvalidSeat(observer));
        }
        Ok(mjai::filter_for_seat(&self.to_mjai_events(), observer))
    }

    pub fn to_mjai_jsonl(&self) -> Result<String, ReplayError> {
        mjai::encode_jsonl(&self.to_mjai_events()).map_err(|e| ReplayError::Json(e.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplayError {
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
