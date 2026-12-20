//! Facts recorded without requiring a complete wall, network transcript or tile copy IDs.
use crate::core::{Seat, SeatMap, TileType};
use crate::rules::GameConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A face does not imply which physical copy the source used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TileFace {
    pub kind: TileType,
    pub red: bool,
    /// Known physical copy, if the source can distinguish it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<u8>,
}

/// Only source-confirmed positions belong here. A shuffle seed is not an ordered wall.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallEvidence {
    pub positions: BTreeMap<usize, TileFace>,
    pub source_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "event", deny_unknown_fields)]
pub enum Event {
    RoundStarted {
        round_wind: TileType,
        kyoku: u8,
        honba: u16,
        riichi_sticks: u16,
        dealer: Seat,
        points: SeatMap<i32>,
        hands: SeatMap<Vec<Option<TileFace>>>,
        indicator: TileFace,
    },
    Draw {
        seat: Seat,
        tile: Option<TileFace>,
    },
    Discard {
        seat: Seat,
        tile: TileFace,
        tsumogiri: Option<bool>,
    },
    Chi {
        seat: Seat,
        from: Seat,
        called: TileFace,
        consumed: [TileFace; 2],
    },
    Pon {
        seat: Seat,
        from: Seat,
        called: TileFace,
        consumed: [TileFace; 2],
    },
    OpenKan {
        seat: Seat,
        from: Seat,
        called: TileFace,
        consumed: [TileFace; 3],
    },
    ConcealedKan {
        seat: Seat,
        consumed: [TileFace; 4],
    },
    AddedKan {
        consumed: [TileFace; 3],
        seat: Seat,
        tile: TileFace,
    },
    Kita {
        seat: Seat,
        tile: TileFace,
    },
    Dora {
        indicator: TileFace,
    },
    RiichiDeclared {
        seat: Seat,
    },
    RiichiEstablished {
        seat: Seat,
    },
    Win {
        seat: Seat,
        from: Seat,
        tile: Option<TileFace>,
        deltas: Option<SeatMap<i32>>,
        ura: Option<Vec<TileFace>>,
    },
    DrawnRound {
        declarer: Option<Seat>,
        reason: Option<String>,
        deltas: Option<SeatMap<i32>>,
    },
    /// Private facts, only visible to the seat concerned. Commands remain in the log.
    ResponseSubmitted {
        seat: Seat,
    },
    FuritenChanged {
        seat: Seat,
        furiten: crate::engine::FuritenState,
    },
    RoundEnded,
    GameEnded,
}

/// Appendable game timeline. A configuration is needed for legal-option queries;
/// it may be an explicitly marked analysis preset, not the original rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub config: GameConfig,
    pub inferred_rules: bool,
    pub(super) observer: Option<Seat>,
    pub result: Option<crate::engine::GameResult>,
    pub source: RecordSource,
    pub rule_label: Option<String>,
    pub game_id: Option<String>,
    pub players: SeatMap<super::ReplayPlayer>,
    pub settlements: BTreeMap<usize, super::ReplaySettlement>,
    pub events: Vec<Event>,
    /// Evidence indexed by zero-based round sequence, including dealer repeats.
    pub walls: BTreeMap<usize, WallEvidence>,
}
impl Record {
    pub fn new(config: GameConfig) -> Self {
        let mode = config.mode;
        Self {
            config,
            inferred_rules: false,
            observer: None,
            result: None,
            source: RecordSource::Unspecified,
            rule_label: None,
            game_id: None,
            players: SeatMap::from_fn(mode, |seat| {
                super::ReplayPlayer::simple(seat, String::new())
            }),
            settlements: BTreeMap::new(),
            events: Vec::new(),
            walls: BTreeMap::new(),
        }
    }
}
/// Source format of an imported replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RecordSource {
    TenhouXml,
    TenhouJson,
    MajsoulProtobuf,
    MajsoulJson,
    RiichiCityJson,
    Mjai,
    Engine,
    Unspecified,
}

/// A borrowed range over the canonical observation stream.
#[derive(Debug, PartialEq, Eq)]
pub struct RoundRecord<'a> {
    pub events: &'a [Event],
    pub settlement: &'a super::ReplaySettlement,
    pub wall: Option<&'a WallEvidence>,
    pub round_wind: TileType,
    pub kyoku: u8,
    pub honba: u16,
    pub riichi_sticks: crate::engine::RiichiSticks,
    pub dealer: Seat,
    pub points: SeatMap<i32>,
    pub initial_hands: &'a SeatMap<Vec<Option<TileFace>>>,
}
impl Record {
    pub fn player_names(&self) -> Vec<&str> {
        self.players.values().map(|p| p.name.as_str()).collect()
    }
    pub fn rounds(&self) -> Vec<RoundRecord<'_>> {
        let mut rounds = Vec::new();
        let mut rest = self.events.as_slice();
        while let Some((
            Event::RoundStarted {
                round_wind,
                kyoku,
                honba,
                riichi_sticks,
                dealer,
                points,
                hands,
                ..
            },
            tail,
        )) = rest.split_first()
        {
            let n = 1 + tail
                .iter()
                .take_while(|e| !matches!(e, Event::RoundStarted { .. } | Event::GameEnded))
                .count();
            let index = rounds.len();
            rounds.push(RoundRecord {
                events: &rest[..n],
                settlement: self
                    .settlements
                    .get(&index)
                    .unwrap_or(&super::ReplaySettlement::Incomplete),
                wall: self.walls.get(&index),
                round_wind: *round_wind,
                kyoku: *kyoku,
                honba: *honba,
                riichi_sticks: crate::engine::RiichiSticks::new(*riichi_sticks),
                dealer: *dealer,
                points: *points,
                initial_hands: hands,
            });
            rest = &rest[n..];
        }
        rounds
    }
}
