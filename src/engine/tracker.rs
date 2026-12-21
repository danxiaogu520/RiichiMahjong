//! Wall-less, event-driven table state tracker supporting both single-seat partial observation
//! and omniscient replay tracking.
//!
//! Consumes native [`crate::engine::GameChange`], projected `engine_log::SeatVisibleChange` (with the
//! `record` feature), and typed observations (with the `record` feature), reusing the engine's
//! exact shanten, wait, furiten, and legal-choice rules.

use std::error::Error;
use std::fmt;

use super::state::{FuritenState, KanProposal, RiichiKind, RiichiState, RiichiSticks, WindowId};
use crate::core::{
    Discards, GameMode, Hand, KitaTiles, Melds, Response, Seat, SeatMap, Tile, TileType,
};
use crate::rules::{GameConfig, RulesError};
use tiles::TileCopyPool;

mod apply;
#[cfg(feature = "record")]
mod observed;
mod native;
#[cfg(feature = "record")]
mod projected;
mod query;
#[cfg(feature = "record")]
mod replay;
mod tiles;
#[cfg(feature = "record")]
pub(crate) use replay::TrackedAgariError;
#[cfg(all(test, feature = "record"))]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TrackerError {
    InvalidRules(RulesError),
    InvalidSeat(Seat),
    NoActiveRound,
    InvalidTile(String),
    TileExhausted(TileType),
    InconsistentState(String),
}

impl fmt::Display for TrackerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRules(e) => write!(f, "invalid rules: {e}"),
            Self::InvalidSeat(seat) => write!(f, "seat {seat:?} is inactive in this mode"),
            Self::NoActiveRound => f.write_str("event requires an active round"),
            Self::InvalidTile(tile) => write!(f, "invalid tile `{tile}`"),
            Self::TileExhausted(kind) => write!(f, "more than four copies observed for {kind}"),
            Self::InconsistentState(detail) => write!(f, "inconsistent table state: {detail}"),
        }
    }
}

impl Error for TrackerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidRules(e) => Some(e),
            _ => None,
        }
    }
}

/// Public or pending kan proposal unifying omniscient [`KanProposal`], projected `SeatKan`,
/// and observed kan events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackedKan {
    Ankan {
        tiles: [Tile; 4],
    },
    Kakan {
        tile: Tile,
        meld_index: usize,
        pon_tiles: [Tile; 2],
        pon_called: Tile,
    },
}

impl TrackedKan {
    pub const fn offered_tile(self) -> Tile {
        match self {
            Self::Ankan { tiles } => tiles[0],
            Self::Kakan { tile, .. } => tile,
        }
    }
}

impl From<KanProposal> for TrackedKan {
    fn from(value: KanProposal) -> Self {
        match value {
            KanProposal::Ankan { tiles, .. } => Self::Ankan { tiles },
            KanProposal::Kakan {
                tile,
                meld_index,
                pon_tiles,
                pon_called,
            } => Self::Kakan {
                tile,
                meld_index,
                pon_tiles,
                pon_called,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedPlayer {
    /// Known sorted concealed hand (excluding any tile just drawn on the current turn); `None` when hidden.
    pub hand: Option<Hand>,
    /// Known subset when a full hand is unavailable. Never includes the current draw.
    pub partial: Vec<Tile>,
    /// Total concealed tile count (including any tile just drawn on the current turn).
    pub concealed_count: usize,
    pub melds: Melds,
    pub discards: Discards,
    pub kita: KitaTiles,
    pub riichi: RiichiState,
    pub furiten: FuritenState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackedTurn {
    Start,
    AfterDraw {
        seat: Seat,
        drawn_tile: Option<Tile>,
        rinshan: bool,
    },
    AfterCall {
        seat: Seat,
        forbidden: Vec<TileType>,
    },
    OfferedDiscard {
        seat: Seat,
        discard_index: usize,
        tile: Tile,
        pending_riichi: Option<RiichiKind>,
        from_rinshan: bool,
    },
    OfferedKan {
        seat: Seat,
        proposal: TrackedKan,
        /// Native `KanDeclared` has not committed the meld yet; observed kan events commit it immediately.
        committed: bool,
    },
    OfferedKita {
        seat: Seat,
        tile: Tile,
        committed: bool,
    },
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedRound {
    pub round_wind: TileType,
    pub kyoku: u8,
    pub honba: u16,
    pub dealer: Seat,
    pub players: SeatMap<TrackedPlayer>,
    pub dora_indicators: Vec<Tile>,
    pub live_remaining: usize,
    pub rinshan_remaining: usize,
    pub turn: TrackedTurn,
    /// A result may arrive before a separate round-end message.
    pub(crate) settlement_started: bool,
    pub(crate) missing_payment: bool,
    pub opening_uninterrupted: bool,
    submitted: SeatMap<bool>,
    locks: SeatMap<Option<(WindowId, Response)>>,
    pub(super) pending_draw: Option<Tile>,
    pending_riichi_declaration: Option<(Seat, usize)>,
    pending_rinshan_seat: Option<Seat>,
    rinshan_pao: Option<Seat>,
    suukantsu_pao: SeatMap<Option<Seat>>,
    // 观测事件把杠或拔北的宣言和成立合为一条。抢和仍按成立前的一发状态计分。
    pre_commit_riichi: Option<SeatMap<RiichiState>>,
}

impl TrackedRound {
    pub fn kan_count(&self) -> usize {
        self.players
            .values()
            .flat_map(|p| p.melds.as_slice())
            .filter(|m| m.is_kan())
            .count()
    }
}

/// Observer knowledge and protocol state for the current response opportunity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackedResponse {
    /// No offer, inactive seat, or the seat made the offer.
    NotApplicable,
    /// The responding hand is hidden.
    Unknown,
    /// The hand is known and has no legal response (even Pass is implicit).
    Ineligible,
    Pending(Vec<Response>),
    Locked {
        window_id: WindowId,
        response: Response,
    },
}

/// Wall-less, event-driven table state tracker.
///
/// Applying a single event is atomic. If an application method returns an
/// error, the tracker retains its state from before the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventTracker {
    config: GameConfig,
    observer: Option<Seat>,
    points: SeatMap<i32>,
    riichi_sticks: RiichiSticks,
    round: Option<TrackedRound>,
    tile_pool: TileCopyPool,
}

impl EventTracker {
    /// Creates an omniscient tracker suitable for native records or full-information external replays.
    pub fn new(config: GameConfig) -> Result<Self, TrackerError> {
        config.validate().map_err(TrackerError::InvalidRules)?;
        let points = SeatMap::filled(config.mode, config.starting_points);
        let tile_pool = TileCopyPool::new(config.mode.tile_set(), config.agari.aka_dora);
        Ok(Self {
            config,
            observer: None,
            points,
            riichi_sticks: RiichiSticks::ZERO,
            round: None,
            tile_pool,
        })
    }

    /// Creates a single-seat partial-information tracker suitable for network clients,
    /// `RunnerHandle::watch`, or seat-local AI agents.
    pub fn for_seat(config: GameConfig, seat: Seat) -> Result<Self, TrackerError> {
        if !config.mode.contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let mut tracker = Self::new(config)?;
        tracker.observer = Some(seat);
        Ok(tracker)
    }

    pub fn config(&self) -> &GameConfig {
        &self.config
    }

    pub fn observer(&self) -> Option<Seat> {
        self.observer
    }

    pub fn points(&self) -> &SeatMap<i32> {
        &self.points
    }

    pub fn riichi_sticks(&self) -> RiichiSticks {
        self.riichi_sticks
    }

    pub fn round(&self) -> Option<&TrackedRound> {
        self.round.as_ref()
    }

    fn mode(&self) -> GameMode {
        self.config.mode
    }
}
