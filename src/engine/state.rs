use std::error::Error;
use std::fmt;
use std::num::NonZeroU32;

use serde::{Deserialize, Deserializer, Serialize};

use crate::algorithm::{AgariInfo, AgariMethod, AgariRiichi};
use crate::core::{
    Action, Discards, GameMode, Hand, KitaTiles, Melds, Response, Seat, SeatMap, Suit, Tile,
    TileType, Wall,
};
use crate::rules::{GameConfig, RulesError};

use super::change::{DiscardRef, GameChange};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(u64);

impl WindowId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Unclaimed riichi deposit sticks on the table (1,000 points per stick; serialized as stick count).
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct RiichiSticks(u16);

impl RiichiSticks {
    pub const ZERO: Self = Self(0);
    pub const POINTS_PER_STICK: u32 = 1_000;

    pub const fn new(sticks: u16) -> Self {
        Self(sticks)
    }

    pub const fn sticks(self) -> u16 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Point value of the sticks (`sticks * 1_000`). Always fits in `u32` and `i32` without overflow.
    pub const fn points(self) -> u32 {
        (self.0 as u32) * Self::POINTS_PER_STICK
    }

    pub const fn from_points(points: u32) -> Option<Self> {
        if points.is_multiple_of(Self::POINTS_PER_STICK) {
            let sticks = points / Self::POINTS_PER_STICK;
            if sticks <= u16::MAX as u32 {
                Some(Self(sticks as u16))
            } else {
                None
            }
        } else {
            None
        }
    }

    pub const fn checked_add(self, sticks: u16) -> Option<Self> {
        match self.0.checked_add(sticks) {
            Some(total) => Some(Self(total)),
            None => None,
        }
    }
}

pub(crate) fn read_kyoku<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let value = u8::deserialize(d)?;
    if (1..=4).contains(&value) {
        Ok(value)
    } else {
        Err(serde::de::Error::custom("kyoku must be in 1..=4"))
    }
}

pub(crate) fn read_round_wind<'de, D: Deserializer<'de>>(d: D) -> Result<TileType, D::Error> {
    let value = TileType::deserialize(d)?;
    if value.suit() == Suit::Wind {
        Ok(value)
    } else {
        Err(serde::de::Error::custom("round_wind must be a wind"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SnapshotError {
    Rules(RulesError),
    InvalidField(&'static str),
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rules(error) => error.fmt(f),
            Self::InvalidField(detail) => f.write_str(detail),
        }
    }
}

impl Error for SnapshotError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Rules(error) => Some(error),
            Self::InvalidField(_) => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireGameState {
    config: GameConfig,
    points: SeatMap<i32>,
    riichi_sticks: RiichiSticks,
    next_window_id: WindowId,
    stage: GameStage,
}

impl TryFrom<WireGameState> for GameState {
    type Error = SnapshotError;

    fn try_from(wire: WireGameState) -> Result<Self, Self::Error> {
        let state = Self {
            config: wire.config,
            points: wire.points,
            riichi_sticks: wire.riichi_sticks,
            next_window_id: wire.next_window_id,
            stage: wire.stage,
        };
        state.validate_snapshot_fields()?;
        Ok(state)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WireGameState")]
pub struct GameState {
    pub config: GameConfig,
    pub points: SeatMap<i32>,
    pub riichi_sticks: RiichiSticks,
    /// Next window ID to allocate. An active `AwaitWall` uses the most recently allocated ID.
    pub next_window_id: WindowId,
    pub stage: GameStage,
}

impl GameState {
    pub fn new(config: GameConfig) -> Result<Self, RulesError> {
        config.validate()?;
        let points = SeatMap::filled(config.mode, config.starting_points);
        let mut state = Self {
            config,
            points,
            riichi_sticks: RiichiSticks::ZERO,
            next_window_id: WindowId::new(1),
            stage: GameStage::InRound(RoundState {
                round_wind: TileType::EAST,
                kyoku: 1,
                honba: 0,
                play: RoundPlay::AwaitWall,
            }),
        };
        state.allocate_window_id();
        Ok(state)
    }

    /// Validates snapshot field invariants, game mode consistency, and window ID bounds.
    /// Full historical consistency is verified via record replay.
    pub fn validate_snapshot_fields(&self) -> Result<(), SnapshotError> {
        self.config.validate().map_err(SnapshotError::Rules)?;
        let mode = self.config.mode;
        if self.points.mode() != mode {
            return Err(SnapshotError::InvalidField(
                "points length does not match game mode",
            ));
        }
        // new 在交出 GameState 前已分配窗口 1，此后 next_window_id 单调递增。
        if self.next_window_id.raw() < 2 {
            return Err(SnapshotError::InvalidField(
                "next_window_id must be at least 2",
            ));
        }
        let round = match &self.stage {
            GameStage::Finished(result) => return result.validate_for_mode(mode),
            GameStage::InRound(round) => round,
        };
        if round.round_wind.suit() != Suit::Wind || !(1..=mode.seat_count()).contains(&round.kyoku)
        {
            return Err(SnapshotError::InvalidField(
                "invalid round wind or kyoku for mode",
            ));
        }
        let RoundPlay::Playing {
            wall,
            players,
            revealed_indicator_count,
            phase,
        } = &round.play
        else {
            return Ok(());
        };
        if wall.mode() != mode {
            return Err(SnapshotError::InvalidField(
                "wall mode does not match game mode",
            ));
        }
        if players.mode() != mode {
            return Err(SnapshotError::InvalidField(
                "players length does not match game mode",
            ));
        }
        check_indicator_count(*revealed_indicator_count)?;
        for player in players.values() {
            if !self.config.agari.kita && !player.kita.is_empty() {
                return Err(SnapshotError::InvalidField(
                    "kita tiles present while kita is disabled",
                ));
            }
            if player
                .suukantsu_pao
                .is_some_and(|seat| !mode.contains_seat(seat))
            {
                return Err(SnapshotError::InvalidField(
                    "suukantsu_pao seat outside game mode",
                ));
            }
        }
        match phase {
            Phase::Start => {}
            Phase::Draw {
                seat, rinshan_pao, ..
            } => {
                if !mode.contains_seat(*seat) || rinshan_pao.is_some_and(|s| !mode.contains_seat(s))
                {
                    return Err(SnapshotError::InvalidField("draw seat outside game mode"));
                }
            }
            Phase::End { reason, result } => {
                if result.points_after.mode() != mode || result.revealed_hands.mode() != mode {
                    return Err(SnapshotError::InvalidField(
                        "end result seat maps do not match game mode",
                    ));
                }
                if let EndReason::ExhaustiveDraw {
                    tenpai,
                    nagashi_mangan,
                } = reason
                {
                    if tenpai.mode() != mode || nagashi_mangan.mode() != mode {
                        return Err(SnapshotError::InvalidField(
                            "exhaustive draw flags do not match game mode",
                        ));
                    }
                }
                match &result.continuation {
                    RoundContinuation::NextRound { kyoku, .. } => {
                        if !(1..=mode.seat_count()).contains(kyoku) {
                            return Err(SnapshotError::InvalidField(
                                "next round kyoku outside game mode",
                            ));
                        }
                    }
                    RoundContinuation::Finished(game) => game.validate_for_mode(mode)?,
                }
            }
            Phase::Response(response) => {
                if !mode.contains_seat(response.source.seat())
                    || response.window.slots.mode() != mode
                    || response.window.facts.mode() != mode
                {
                    return Err(SnapshotError::InvalidField(
                        "response window does not match game mode",
                    ));
                }
                match response.source {
                    ResponseSource::Discard {
                        seat,
                        pending_riichi: Some(_),
                        ..
                    } if riichi_balances(self.points[seat], self.riichi_sticks).is_none() => {
                        return Err(SnapshotError::InvalidField(
                            "unrepresentable pending riichi deposit",
                        ));
                    }
                    ResponseSource::Kita { tile, .. }
                        if !self.config.agari.kita || tile.tile_type() != TileType::NORTH =>
                    {
                        return Err(SnapshotError::InvalidField("invalid pending kita response"));
                    }
                    _ => {}
                }
            }
            Phase::Action(action) => {
                if !mode.contains_seat(action.window.seat) {
                    return Err(SnapshotError::InvalidField("action seat outside game mode"));
                }
                if action
                    .window
                    .options
                    .iter()
                    .any(|a| matches!(a, Action::Riichi(_)))
                    && riichi_balances(self.points[action.window.seat], self.riichi_sticks)
                        .is_none()
                {
                    return Err(SnapshotError::InvalidField(
                        "unrepresentable offered riichi deposit",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Called only when entering a new wait point; queries, retries, and locked responses reuse the current ID.
    pub(crate) fn allocate_window_id(&mut self) -> WindowId {
        let id = self.next_window_id;
        self.next_window_id = WindowId::new(id.raw().checked_add(1).expect("window id exhausted"));
        id
    }

    pub fn round_view(&self) -> Option<RoundView<'_>> {
        let GameStage::InRound(round) = &self.stage else {
            return None;
        };
        let RoundPlay::Playing {
            wall,
            players,
            revealed_indicator_count,
            phase,
        } = &round.play
        else {
            return None;
        };
        let mode = self.config.mode;
        if players.mode() != mode || self.points.mode() != mode || wall.mode() != mode {
            return None;
        }
        Some(RoundView {
            config: &self.config,
            points: &self.points,
            riichi_sticks: self.riichi_sticks,
            round_wind: round.round_wind,
            dealer: round.dealer(mode)?,
            wall,
            players,
            revealed_indicator_count: *revealed_indicator_count,
            phase,
        })
    }
}

#[allow(
    clippy::large_enum_variant,
    reason = "the stored game state directly owns its active round"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum GameStage {
    InRound(RoundState),
    Finished(GameResult),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireExactPoints {
    numerator: i64,
    denominator: NonZeroU32,
}

/// Exact point score stored as a reduced fraction (denominator `1` for zero). Divide by 1,000 for oka/uma score units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WireExactPoints")]
pub struct ExactPoints {
    pub numerator: i64,
    pub denominator: NonZeroU32,
}

impl ExactPoints {
    fn validate(self) -> Result<(), SnapshotError> {
        let mut a = self.numerator.unsigned_abs();
        let mut b = u64::from(self.denominator.get());
        while b != 0 {
            (a, b) = (b, a % b);
        }
        if a == 1 {
            Ok(())
        } else {
            Err(SnapshotError::InvalidField(
                "exact points must be in lowest terms",
            ))
        }
    }
}

impl TryFrom<WireExactPoints> for ExactPoints {
    type Error = SnapshotError;

    fn try_from(wire: WireExactPoints) -> Result<Self, Self::Error> {
        let points = Self {
            numerator: wire.numerator,
            denominator: wire.denominator,
        };
        points.validate()?;
        Ok(points)
    }
}

fn check_place(place: u8) -> Result<u8, SnapshotError> {
    if (1..=4).contains(&place) {
        Ok(place)
    } else {
        Err(SnapshotError::InvalidField(
            "ranking place must be in 1..=4",
        ))
    }
}

fn read_place<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    check_place(u8::deserialize(d)?).map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatRanking {
    /// 1-based placement. Tie rules may assign the same placement to multiple seats.
    #[serde(deserialize_with = "read_place")]
    pub place: u8,
    pub placement_bonus: ExactPoints,
    /// Final score in raw points including return points, oka, and placement bonus.
    pub score: ExactPoints,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameResult {
    pub points: SeatMap<i32>,
    pub unallocated_riichi_sticks: RiichiSticks,
    pub rounding_remainder: u32,
    /// Ordered by fixed [`Seat`] index.
    pub rankings: SeatMap<SeatRanking>,
}

impl GameResult {
    fn validate_for_mode(&self, mode: GameMode) -> Result<(), SnapshotError> {
        if self.points.mode() != mode || self.rankings.mode() != mode {
            return Err(SnapshotError::InvalidField(
                "game result arrays do not match game mode",
            ));
        }
        let max_place = mode.seat_count();
        for ranking in self.rankings.values() {
            if !(1..=max_place).contains(&ranking.place) {
                return Err(SnapshotError::InvalidField(
                    "ranking place outside game mode",
                ));
            }
            ranking.placement_bonus.validate()?;
            ranking.score.validate()?;
        }
        Ok(())
    }
}

fn check_indicator_count(count: u8) -> Result<u8, SnapshotError> {
    if count <= 5 {
        Ok(count)
    } else {
        Err(SnapshotError::InvalidField(
            "revealed_indicator_count exceeds five",
        ))
    }
}

fn read_indicator_count<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    check_indicator_count(u8::deserialize(d)?).map_err(serde::de::Error::custom)
}

pub(super) fn riichi_balances(
    points: i32,
    riichi_sticks: RiichiSticks,
) -> Option<(i32, RiichiSticks)> {
    Some((points.checked_sub(1000)?, riichi_sticks.checked_add(1)?))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundState {
    #[serde(deserialize_with = "super::read_round_wind")]
    pub round_wind: TileType,
    #[serde(deserialize_with = "super::read_kyoku")]
    pub kyoku: u8,
    pub honba: u16,
    pub play: RoundPlay,
}

impl RoundState {
    /// Returns None if the round number falls outside the mode's seat range.
    pub fn dealer(&self, mode: GameMode) -> Option<Seat> {
        Seat::from_index_in(usize::from(self.kyoku.checked_sub(1)?), mode)
    }

    pub fn seat_wind(&self, seat: Seat, mode: GameMode) -> Option<TileType> {
        seat.try_seat_wind_in(self.dealer(mode)?, mode)
    }
}

#[allow(
    clippy::large_enum_variant,
    reason = "playing owns the wall, players and current phase"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RoundPlay {
    AwaitWall,
    Playing {
        wall: Wall,
        players: SeatMap<PlayerState>,
        #[serde(deserialize_with = "read_indicator_count")]
        revealed_indicator_count: u8,
        phase: Phase,
    },
}

/// Borrowed view of the currently active round, shared by window generation, agari context, and visibility queries.
#[derive(Debug, Clone, Copy)]
pub struct RoundView<'a> {
    pub config: &'a GameConfig,
    pub points: &'a SeatMap<i32>,
    pub riichi_sticks: RiichiSticks,
    pub round_wind: TileType,
    pub dealer: Seat,
    pub wall: &'a Wall,
    pub players: &'a SeatMap<PlayerState>,
    pub revealed_indicator_count: u8,
    pub phase: &'a Phase,
}

impl RoundView<'_> {
    pub fn mode(&self) -> GameMode {
        self.config.mode
    }

    pub fn player(&self, seat: Seat) -> Option<&PlayerState> {
        if !self.mode().contains_seat(seat) {
            return None;
        }
        self.players.get(seat)
    }

    /// Total number of declared kans across the table (excluding 3-player kita).
    pub fn kan_count(&self) -> usize {
        self.players
            .values()
            .flat_map(|p| p.melds.as_slice())
            .filter(|m| m.is_kan())
            .count()
    }

    /// Whether the opening first turn has not yet been interrupted by any call, ankan, or kita.
    pub fn opening_uninterrupted(&self) -> bool {
        self.players
            .values()
            .all(|p| p.melds.is_empty() && p.kita.is_empty())
    }

    pub(crate) fn deals_initial_fourteen(&self, seat: Seat, rinshan: bool) -> bool {
        self.config.agari.dealer_opening.deals_fourteen()
            && seat == self.dealer
            && !rinshan
            && self.opening_uninterrupted()
            && self
                .player(seat)
                .is_some_and(|p| p.discards.as_slice().is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerState {
    pub hand: Hand,
    pub melds: Melds,
    pub discards: Discards,
    pub kita: KitaTiles,
    pub riichi: RiichiState,
    pub furiten: FuritenState,
    #[serde(deserialize_with = "Option::<Seat>::deserialize")]
    pub suukantsu_pao: Option<Seat>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiichiKind {
    Normal,
    Double,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RiichiState {
    None,
    Active {
        kind: RiichiKind,
        ippatsu: bool,
        declaration: usize,
    },
}

impl RiichiState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Active { .. })
    }
}

impl From<RiichiState> for AgariRiichi {
    fn from(value: RiichiState) -> Self {
        match value {
            RiichiState::None => Self::None,
            RiichiState::Active {
                kind: RiichiKind::Normal,
                ippatsu,
                ..
            } => Self::Normal { ippatsu },
            RiichiState::Active {
                kind: RiichiKind::Double,
                ippatsu,
                ..
            } => Self::Double { ippatsu },
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FuritenState {
    pub riichi: bool,
    pub discard: bool,
    pub temporary: bool,
}

impl FuritenState {
    pub fn is_furiten(&self) -> bool {
        self.riichi || self.discard || self.temporary
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Phase {
    Start,
    Draw {
        seat: Seat,
        rinshan: bool,
        #[serde(deserialize_with = "Option::<Seat>::deserialize")]
        rinshan_pao: Option<Seat>,
    },
    Action(ActionPhase),
    Response(ResponsePhase),
    End {
        reason: EndReason,
        result: EndResult,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionPhase {
    pub turn: ActionTurn,
    pub window: ActionWindow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionTurn {
    AfterDraw {
        drawn_tile: Tile,
        rinshan: bool,
        #[serde(deserialize_with = "Option::<Seat>::deserialize")]
        rinshan_pao: Option<Seat>,
    },
    AfterCall {
        forbidden: Vec<TileType>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionWindow {
    pub window_id: WindowId,
    pub seat: Seat,
    pub options: Vec<Action>,
}

impl ActionWindow {
    pub fn deduplicated_options(
        &self,
        drawn: Option<Tile>,
        aka: crate::rules::AkaDora,
    ) -> Vec<Action> {
        super::deduplicate_actions(&self.options, drawn, aka)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponsePhase {
    pub source: ResponseSource,
    pub window: ResponseWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ResponseSource {
    Discard {
        seat: Seat,
        discard_index: usize,
        origin: DiscardOrigin,
        #[serde(deserialize_with = "Option::<RiichiKind>::deserialize")]
        pending_riichi: Option<RiichiKind>,
    },
    Kan {
        seat: Seat,
        drawn_tile: Tile,
        rinshan: bool,
        proposal: KanProposal,
    },
    Kita {
        seat: Seat,
        drawn_tile: Tile,
        rinshan: bool,
        tile: Tile,
    },
}

impl ResponseSource {
    pub fn seat(&self) -> Seat {
        match *self {
            Self::Discard { seat, .. } | Self::Kan { seat, .. } | Self::Kita { seat, .. } => seat,
        }
    }

    pub fn offered_tile(&self, round: &RoundView<'_>) -> Option<Tile> {
        if !round.mode().contains_seat(self.seat()) {
            return None;
        }
        match *self {
            Self::Discard {
                seat,
                discard_index,
                ..
            } => round
                .players
                .get(seat)?
                .discards
                .as_slice()
                .get(discard_index)
                .map(|d| d.tile),
            Self::Kan { proposal, .. } => Some(proposal.offered_tile()),
            Self::Kita { tile, .. } => Some(tile),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum DiscardOrigin {
    AfterDraw { rinshan: bool },
    AfterCall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum KanProposal {
    Ankan {
        tiles: [Tile; 4],
        offered: Tile,
    },
    Kakan {
        tile: Tile,
        meld_index: usize,
        pon_tiles: [Tile; 2],
        pon_called: Tile,
    },
}

impl KanProposal {
    pub fn offered_tile(&self) -> Tile {
        match *self {
            Self::Ankan { offered, .. } => offered,
            Self::Kakan { tile, .. } => tile,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseWindow {
    pub window_id: WindowId,
    pub slots: SeatMap<ResponseSlot>,
    pub facts: SeatMap<ResponseFacts>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ResponseSlot {
    Ineligible,
    Pending { options: Vec<Response> },
    Locked(Response),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseFacts {
    pub matches_wait: bool,
    pub could_ron: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum GameMessage {
    Wall {
        window_id: WindowId,
        wall: Wall,
    },
    Choose {
        window_id: WindowId,
        seat: Seat,
        choice: Choice,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Choice {
    Action(Action),
    Response(Response),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum NextStep {
    AwaitWall {
        window_id: WindowId,
    },
    Choose {
        window_id: WindowId,
        pending: SeatMap<bool>,
    },
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceOptions<'a> {
    Actions(&'a [Action]),
    Responses(&'a [Response]),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SubmitStatus {
    Rejected(RejectReason),
    Locked,
    Accepted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RejectReason {
    Finished,
    WrongWindow {
        expected: WindowId,
        received: WindowId,
    },
    ExpectedWall,
    ExpectedChoice,
    WrongChoiceKind,
    IneligibleSeat,
    AlreadyLocked,
    IllegalChoice,
}

impl fmt::Display for RejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Finished => f.write_str("the game has finished"),
            Self::WrongWindow { expected, received } => {
                write!(
                    f,
                    "expected window {}, received {}",
                    expected.raw(),
                    received.raw()
                )
            }
            Self::ExpectedWall => f.write_str("this window expects a wall"),
            Self::ExpectedChoice => f.write_str("this window expects a choice"),
            Self::WrongChoiceKind => f.write_str("wrong kind of choice for this window"),
            Self::IneligibleSeat => f.write_str("this seat has no pending choice"),
            Self::AlreadyLocked => f.write_str("this seat has already locked a response"),
            Self::IllegalChoice => f.write_str("choice is absent from the legal options"),
        }
    }
}

impl Error for RejectReason {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[must_use = "check the submission status and handle any game changes before advancing"]
pub struct StepResult {
    pub status: SubmitStatus,
    pub changes: Vec<GameChange>,
    pub next: NextStep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum EndReason {
    Tsumo {
        winner: Seat,
    },
    Ron {
        winners: Vec<Seat>,
        source_seat: Seat,
    },
    ExhaustiveDraw {
        tenpai: SeatMap<bool>,
        nagashi_mangan: SeatMap<bool>,
    },
    AbortiveDraw(AbortReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AbortReason {
    KyuushuKyuuhai { seat: Seat },
    FourWindDiscards,
    FourRiichi,
    FourKans,
    TripleRon { claimants: [Seat; 3] },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndResult {
    #[serde(deserialize_with = "Option::<AgariDetails>::deserialize")]
    pub agari: Option<AgariDetails>,
    /// Hands revealed at round end under the rules (winners, tenpai players on exhaustive draw,
    /// Kyuushu Kyuuhai declarers, four-riichi players, and triple-ron winners).
    pub revealed_hands: SeatMap<Option<Hand>>,
    pub transfers: Vec<PointTransfer>,
    pub points_after: SeatMap<i32>,
    pub riichi_sticks_after: RiichiSticks,
    pub continuation: RoundContinuation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgariDetails {
    /// The physical tile drawn or claimed on ron. For Tenhou alternate-tile scoring, see [`AgariInfo::scoring_tile`].
    pub winning_tile: Tile,
    pub source: AgariSource,
    /// Ordered in turn order starting after the discarder on multi-ron.
    pub winners: Vec<WinnerDetails>,
    pub ura_indicators: Vec<Tile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgariSource {
    Draw { seat: Seat },
    Discard(DiscardRef),
    Kakan { seat: Seat, meld_index: usize },
    Ankan { seat: Seat },
    Kita { seat: Seat },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WinnerDetails {
    pub seat: Seat,
    /// A single discard may yield regular ron for one winner and first-turn ron for another.
    pub method: AgariMethod,
    pub info: AgariInfo,
    pub pao: Vec<PaoLiability>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaoLiability {
    pub seat: Seat,
    pub reason: PaoReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaoReason {
    Daisangen,
    Daisuushii,
    Suukantsu,
    MinkanRinshan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointTransfer {
    pub from: PointAccount,
    pub to: PointAccount,
    pub points: u32,
    pub reason: TransferReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PointAccount {
    Seat(Seat),
    RiichiSticks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferReason {
    Agari,
    Honba,
    RiichiSticks,
    Noten,
    NagashiMangan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RoundContinuation {
    NextRound {
        #[serde(deserialize_with = "read_round_wind")]
        round_wind: TileType,
        #[serde(deserialize_with = "read_kyoku")]
        kyoku: u8,
        honba: u16,
    },
    Finished(Box<GameResult>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::next_step;
    use crate::rules::GameLength;

    #[test]
    fn first_window_and_dealer_rotation() {
        for mode in [GameMode::FourPlayer, GameMode::ThreePlayer] {
            let mut config = GameConfig::tenhou(mode, GameLength::Hanchan);
            config.starting_points = 31_000;
            let mut game = GameState::new(config).unwrap();
            assert_eq!(game.points, SeatMap::filled(mode, 31_000));
            assert_eq!(game.riichi_sticks, RiichiSticks::ZERO);
            assert_eq!(
                next_step(&game).unwrap(),
                NextStep::AwaitWall {
                    window_id: WindowId::new(1)
                }
            );
            assert_eq!(game.allocate_window_id(), WindowId::new(2));
            let GameStage::InRound(mut round) = game.stage else {
                unreachable!()
            };
            for invalid in [0, mode.seat_count() + 1] {
                round.kyoku = invalid;
                assert_eq!(round.dealer(mode), None);
                assert_eq!(round.seat_wind(Seat::EAST, mode), None);
            }
            for (i, &seat) in mode.seats().iter().enumerate() {
                round.kyoku = i as u8 + 1;
                assert_eq!(round.dealer(mode), Some(seat));
                assert_eq!(round.seat_wind(seat, mode), Some(TileType::EAST));
                assert_eq!(
                    round.seat_wind(seat.next_in(mode), mode),
                    Some(TileType::SOUTH)
                );
            }
        }
    }

    #[test]
    fn explicit_null_required_and_unknown_fields_rejected() {
        let mut value = serde_json::to_value(Phase::Draw {
            seat: Seat::WEST,
            rinshan: false,
            rinshan_pao: None,
        })
        .unwrap();
        assert!(serde_json::from_value::<Phase>(value.clone()).is_ok());
        value["draw"].as_object_mut().unwrap().remove("rinshan_pao");
        assert!(serde_json::from_value::<Phase>(value).is_err());

        let mut value = serde_json::to_value(ResponseFacts::default()).unwrap();
        value["private"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ResponseFacts>(value).is_err());

        let game = GameState::new(GameConfig::majsoul(
            GameMode::FourPlayer,
            GameLength::Hanchan,
        ))
        .unwrap();
        let value = serde_json::to_value(&game).unwrap();
        assert_eq!(
            serde_json::from_value::<GameState>(value.clone()).unwrap(),
            game
        );
        let mut invalid = value;
        invalid["stage"]["in_round"]["kyoku"] = serde_json::json!(0);
        assert!(serde_json::from_value::<GameState>(invalid).is_err());

        // 三麻 kyoku=4 必须在反序列化快照时被拒绝。
        let sanma = GameState::new(GameConfig::majsoul(
            GameMode::ThreePlayer,
            GameLength::Hanchan,
        ))
        .unwrap();
        let mut invalid_sanma = serde_json::to_value(&sanma).unwrap();
        invalid_sanma["stage"]["in_round"]["kyoku"] = serde_json::json!(4);
        assert!(serde_json::from_value::<GameState>(invalid_sanma).is_err());
    }

    #[test]
    fn snapshot_window_and_indicator_bounds_on_wire_and_in_memory() {
        use crate::engine::{test_support::playing, Engine};

        let initial = GameState::new(GameConfig::majsoul(
            GameMode::FourPlayer,
            GameLength::Hanchan,
        ))
        .unwrap();
        for raw in [0, 1, 2] {
            let mut state = initial.clone();
            state.next_window_id = WindowId::new(raw);
            let wire = serde_json::to_value(&state).unwrap();
            assert_eq!(serde_json::from_value::<GameState>(wire).is_ok(), raw == 2);
            assert_eq!(Engine::from_state(state).is_ok(), raw == 2);
        }
        for count in [0, 1, 5, 6, u8::MAX] {
            let mut state = playing();
            let GameStage::InRound(round) = &mut state.stage else {
                unreachable!()
            };
            let RoundPlay::Playing {
                revealed_indicator_count,
                ..
            } = &mut round.play
            else {
                unreachable!()
            };
            *revealed_indicator_count = count;
            let wire = serde_json::to_value(&round.play).unwrap();
            assert_eq!(
                serde_json::from_value::<RoundPlay>(wire).is_ok(),
                count <= 5
            );
            assert_eq!(state.validate_snapshot_fields().is_ok(), count <= 5);
        }
    }

    #[test]
    fn rankings_require_valid_places_and_canonical_signed_fractions() {
        for (numerator, denominator, valid) in [
            (0, 1, true),
            (0, 2, false),
            (1, 0, false),
            (-10, 3, true),
            (-10, 2, false),
            (i64::MIN, 1, true),
            (i64::MIN, 2, false),
            (i64::MIN, 3, true),
            (i64::MAX, 2, true),
        ] {
            let wire = serde_json::json!({ "numerator": numerator, "denominator": denominator });
            assert_eq!(serde_json::from_value::<ExactPoints>(wire).is_ok(), valid);
        }

        let zero = ExactPoints {
            numerator: 0,
            denominator: NonZeroU32::MIN,
        };
        for place in [0, 1, 4, 5, u8::MAX] {
            let ranking = SeatRanking {
                place,
                placement_bonus: zero,
                score: zero,
            };
            let wire = serde_json::to_value(ranking).unwrap();
            assert_eq!(
                serde_json::from_value::<SeatRanking>(wire).is_ok(),
                (1..=4).contains(&place)
            );
            let mut state = GameState::new(GameConfig::majsoul(
                GameMode::FourPlayer,
                GameLength::Hanchan,
            ))
            .unwrap();
            state.stage = GameStage::Finished(GameResult {
                points: state.points,
                unallocated_riichi_sticks: RiichiSticks::ZERO,
                rounding_remainder: 0,
                rankings: SeatMap::filled(GameMode::FourPlayer, ranking),
            });
            assert_eq!(
                state.validate_snapshot_fields().is_ok(),
                (1..=4).contains(&place)
            );
        }

        let mut sanma = GameState::new(GameConfig::majsoul(
            GameMode::ThreePlayer,
            GameLength::Hanchan,
        ))
        .unwrap();
        let bad_place = SeatRanking {
            place: 4,
            placement_bonus: zero,
            score: zero,
        };
        sanma.stage = GameStage::Finished(GameResult {
            points: sanma.points,
            unallocated_riichi_sticks: RiichiSticks::ZERO,
            rounding_remainder: 0,
            rankings: SeatMap::filled(GameMode::ThreePlayer, bad_place),
        });
        assert!(sanma.validate_snapshot_fields().is_err());
    }

    #[test]
    fn exact_scores_and_nonexclusive_furiten() {
        let score = ExactPoints {
            numerator: -10_000,
            denominator: NonZeroU32::new(3).unwrap(),
        };
        assert_eq!(
            serde_json::from_str::<ExactPoints>(&serde_json::to_string(&score).unwrap()).unwrap(),
            score
        );
        assert!(serde_json::from_str::<ExactPoints>(r#"{"numerator":1,"denominator":0}"#).is_err());
        for bits in 0u8..8 {
            let flags = FuritenState {
                riichi: bits & 1 != 0,
                discard: bits & 2 != 0,
                temporary: bits & 4 != 0,
            };
            assert_eq!(flags.is_furiten(), bits != 0);
        }
    }
}
