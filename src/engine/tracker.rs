//! Wall-less, event-driven table state tracker supporting both single-seat partial observation
//! and omniscient replay tracking.
//!
//! Consumes native [`GameChange`], projected `record::SeatVisibleChange` (with the
//! `record` feature), and external MJAI events (with the `mjai` feature), reusing the engine's
//! exact shanten, wait, furiten, and legal-choice rules.

use std::error::Error;
use std::fmt;

#[cfg(feature = "replay")]
use crate::algorithm::{agari_info, AgariContext};
use crate::algorithm::{shanten, AgariMethod, TileCounts, TileMask};
#[cfg(feature = "mjai")]
use crate::core::DiscardKind;
use crate::core::{
    Action, Discard, Discards, GameMode, Hand, KitaTiles, Meld, MeldRef, Melds,
    Response, Seat, SeatMap, Suit, Tile, TileSet, TileType,
};
#[cfg(feature = "mjai")]
use crate::mjai::{self, Event};
#[cfg(feature = "replay")]
use crate::rules::UraDora;
use crate::rules::{AkaDora, FuritenEnd, GameConfig, RulesError};

use super::change::{DiscardRef, GameChange};
use super::legality::{
    deduplicate_actions, deduplicate_responses, forbidden_after_call, is_tenpai,
    legal_call_actions, legal_draw_actions, legal_seat_responses, retained_waits, LegalityTable,
    SeatHandView,
};
#[cfg(feature = "replay")]
use super::settlement::{self, RecalculatedSettlement, SettlementTable};
#[cfg(feature = "replay")]
use super::state::{AgariDetails, AgariSource, WinnerDetails};
use super::state::{
    EndReason, EndResult, FuritenState, KanProposal, ResponseFacts, RiichiKind, RiichiState,
    RiichiSticks,
};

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

#[cfg(feature = "replay")]
pub(crate) enum TrackedAgariError {
    Incomplete(&'static str),
    Invalid(String),
}

#[cfg(feature = "replay")]
impl From<&str> for TrackedAgariError {
    fn from(detail: &str) -> Self {
        Self::Invalid(detail.into())
    }
}

#[cfg(feature = "replay")]
impl From<String> for TrackedAgariError {
    fn from(detail: String) -> Self {
        Self::Invalid(detail)
    }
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct TileCopyPool {
    tile_set: TileSet,
    #[cfg(feature = "mjai")]
    aka: AkaDora,
    used: [bool; 136],
}

impl TileCopyPool {
    fn new(tile_set: TileSet, _aka: AkaDora) -> Self {
        Self {
            tile_set,
            #[cfg(feature = "mjai")]
            aka: _aka,
            used: [false; 136],
        }
    }

    fn mark_physical(&mut self, tile: Tile) -> Result<(), TrackerError> {
        if !self.tile_set.contains_tile(tile) {
            return Err(TrackerError::InvalidTile(tile.tile_type().to_string()));
        }
        self.used[usize::from(tile.id())] = true;
        Ok(())
    }

    #[cfg(feature = "mjai")]
    fn allocate(&mut self, kind: TileType, is_red: bool) -> Result<Tile, TrackerError> {
        let sample = kind.with_copy(0).expect("copy 0");
        if !self.tile_set.contains_tile(sample) {
            return Err(TrackerError::InvalidTile(kind.to_string()));
        }
        for copy in 0u8..4 {
            let tile = kind.with_copy(copy).expect("copy 0..4");
            let id = usize::from(tile.id());
            if !self.used[id] && self.aka.is_aka(tile) == is_red {
                self.used[id] = true;
                return Ok(tile);
            }
        }
        for copy in 0u8..4 {
            let tile = kind.with_copy(copy).expect("copy 0..4");
            let id = usize::from(tile.id());
            if !self.used[id] {
                self.used[id] = true;
                return Ok(tile);
            }
        }
        Err(TrackerError::TileExhausted(kind))
    }
}

/// Public or pending kan proposal unifying omniscient [`KanProposal`], projected `SeatKan`,
/// and MJAI ankan/kakan events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackedKan {
    Ankan { tiles: [Tile; 4] },
    Kakan { tile: Tile, meld_index: usize, pon_tiles: [Tile; 2], pon_called: Tile },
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
            KanProposal::Kakan { tile, meld_index, pon_tiles, pon_called } => {
                Self::Kakan { tile, meld_index, pon_tiles, pon_called }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedPlayer {
    /// Known sorted concealed hand (excluding any tile just drawn on the current turn); `None` when hidden.
    pub hand: Option<Hand>,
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
        /// Native `KanDeclared` has not committed the meld yet; MJAI `Ankan`/`Kakan` already has.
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
    pub opening_uninterrupted: bool,
    pending_riichi_declaration: Option<(Seat, usize)>,
    pending_rinshan_seat: Option<Seat>,
    rinshan_pao: Option<Seat>,
    suukantsu_pao: SeatMap<Option<Seat>>,
    // MJAI 把杠或拔北的宣言和成立合为一条。抢和仍按成立前的一发状态计分。
    mjai_rob_riichi: Option<SeatMap<RiichiState>>,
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

/// Wall-less, event-driven table state tracker.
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
        config.validate().map_err(TrackerError::InvalidRules)?;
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

    fn legality_table<'a>(&'a self, round: &'a TrackedRound) -> LegalityTable<'a> {
        LegalityTable {
            config: &self.config,
            points: &self.points,
            riichi_sticks: self.riichi_sticks,
            round_wind: round.round_wind,
            dealer: round.dealer,
            live_remaining: round.live_remaining,
            rinshan_remaining: round.rinshan_remaining,
            kan_count: round.kan_count(),
            opening_uninterrupted: round.opening_uninterrupted,
            dora_indicators: &round.dora_indicators,
        }
    }

    fn seat_view(player: &TrackedPlayer) -> Option<SeatHandView<'_>> {
        let hand = player.hand.as_ref()?;
        Some(SeatHandView {
            hand,
            melds: &player.melds,
            discards: &player.discards,
            kita: &player.kita,
            riichi: player.riichi,
            furiten: player.furiten,
        })
    }

    /// Computes `seat`'s current shanten (supporting both 13-tile and post-draw 14-tile states),
    /// or `None` if `seat`'s hand is hidden.
    pub fn shanten(&self, seat: Seat) -> Option<i8> {
        let round = self.round.as_ref()?;
        let player = round.players.get(seat)?;
        let hand = player.hand.as_ref()?;
        let mut counts = TileCounts::from_hand(hand)?;
        if let TrackedTurn::AfterDraw { seat: actor, drawn_tile: Some(drawn), .. } = round.turn {
            if actor == seat {
                counts.add(drawn.tile_type())?;
            }
        }
        Some(shanten(&counts, self.mode().tile_set()))
    }

    /// Computes `seat`'s effective 13-tile tenpai wait mask under `tenpai_tiles` and mode tile-set rules.
    pub fn waits(&self, seat: Seat) -> Option<TileMask> {
        let round = self.round.as_ref()?;
        let player = round.players.get(seat)?;
        let hand = player.hand.as_ref()?;
        if hand.len() + 3 * player.melds.len() != 13 {
            return None;
        }
        let counts = TileCounts::from_hand(hand)?;
        Some(retained_waits(
            &counts,
            &player.melds,
            &player.kita,
            self.config.play.tenpai_tiles,
            self.mode().tile_set(),
        ))
    }

    /// Returns whether `seat` is currently tenpai in a 13-tile state (`None` if hidden).
    pub fn is_tenpai(&self, seat: Seat) -> Option<bool> {
        let round = self.round.as_ref()?;
        let player = round.players.get(seat)?;
        let hand = player.hand.as_ref()?;
        Some(is_tenpai(
            self.mode(),
            hand,
            &player.melds,
            &player.kita,
            self.config.play.tenpai_tiles,
        ))
    }

    /// Counts all currently visible tiles across all 34 tile types (discards, melds, kita,
    /// revealed dora indicators, and all known concealed hands/draws).
    pub fn visible_counts(&self) -> Option<[u8; 34]> {
        let round = self.round.as_ref()?;
        let mut counts = [0u8; 34];
        let mut seen = [false; 136];
        let mut mark = |tile: Tile| {
            let id = usize::from(tile.id());
            if !seen[id] {
                seen[id] = true;
                counts[tile.tile_type().index()] += 1;
            }
        };
        for &tile in &round.dora_indicators {
            mark(tile);
        }
        for player in round.players.values() {
            if let Some(hand) = &player.hand {
                for &tile in hand.tiles() {
                    mark(tile);
                }
            }
            for meld in player.melds.as_slice() {
                for tile in meld.all_tiles() {
                    mark(tile);
                }
            }
            for discard in player.discards.as_slice() {
                mark(discard.tile);
            }
            for &tile in player.kita.as_slice() {
                mark(tile);
            }
        }
        if let TrackedTurn::AfterDraw { drawn_tile: Some(tile), .. } = round.turn {
            mark(tile);
        }
        Some(counts)
    }

    /// Returns the number of copies of `kind` not yet visible (`0` for excluded `2m..=8m` in 3-player mode).
    pub fn remaining_invisible(&self, kind: TileType) -> Option<u8> {
        if !self.mode().tile_set().contains_type(kind) {
            return Some(0);
        }
        let counts = self.visible_counts()?;
        Some(4u8.saturating_sub(counts[kind.index()]))
    }

    /// Computes all legal [`Action`]s for `seat` on its action turn without a wall,
    /// or `None` if it is not `seat`'s turn or its hand is hidden.
    pub fn legal_actions(&self, seat: Seat) -> Option<Vec<Action>> {
        let round = self.round.as_ref()?;
        let player = round.players.get(seat)?;
        let view = Self::seat_view(player)?;
        match &round.turn {
            TrackedTurn::AfterDraw { seat: actor, drawn_tile: Some(drawn), rinshan }
                if *actor == seat =>
            {
                let table = self.legality_table(round);
                Some(legal_draw_actions(&table, seat, &view, *drawn, *rinshan))
            }
            TrackedTurn::AfterCall { seat: actor, forbidden } if *actor == seat => {
                Some(legal_call_actions(view.hand, forbidden))
            }
            _ => None,
        }
    }

    /// Returns semantically deduplicated legal actions for `seat`.
    pub fn deduplicated_legal_actions(&self, seat: Seat) -> Option<Vec<Action>> {
        let actions = self.legal_actions(seat)?;
        let round = self.round.as_ref()?;
        let drawn = match round.turn {
            TrackedTurn::AfterDraw { seat: actor, drawn_tile, rinshan }
                if actor == seat && !self.deals_initial_fourteen(round, seat, rinshan) => drawn_tile,
            _ => None,
        };
        Some(deduplicate_actions(&actions, drawn, self.config.agari.aka_dora))
    }

    fn deals_initial_fourteen(&self, round: &TrackedRound, seat: Seat, rinshan: bool) -> bool {
        self.config.agari.dealer_opening.deals_fourteen()
            && seat == round.dealer && !rinshan && round.opening_uninterrupted
            && round.players[seat].discards.as_slice().is_empty()
    }

    /// Computes all legal [`Response`]s for `seat` against the currently offered discard, kan, or kita.
    pub fn legal_responses(&self, seat: Seat) -> Option<Vec<Response>> {
        let round = self.round.as_ref()?;
        let (_, responses) = self.seat_response(round, seat)?;
        (!responses.is_empty()).then_some(responses)
    }

    fn seat_response(&self, round: &TrackedRound, seat: Seat) -> Option<(ResponseFacts, Vec<Response>)> {
        let player = round.players.get(seat)?;
        let view = Self::seat_view(player)?;
        let table = self.legality_table(round);
        let (source_seat, offered, method, calls_allowed, rob_ankan) = self.response_context(round, seat)?;
        let view = SeatHandView {
            riichi: round.mjai_rob_riichi.as_ref().map_or(view.riichi, |states| states[seat]),
            ..view
        };
        Some(legal_seat_responses(
            &table,
            seat,
            &view,
            source_seat,
            offered,
            method,
            calls_allowed,
            rob_ankan,
        ))
    }

    fn response_context(
        &self, round: &TrackedRound, seat: Seat,
    ) -> Option<(Seat, Tile, AgariMethod, bool, bool)> {
        let player = &round.players[seat];
        Some(match &round.turn {
            TrackedTurn::OfferedDiscard { seat: src, tile, from_rinshan, .. } if *src != seat => {
                let first_turn = round.opening_uninterrupted && player.discards.as_slice().is_empty();
                let method = if round.live_remaining == 0 {
                    AgariMethod::Houtei
                } else if seat != round.dealer && first_turn {
                    AgariMethod::FirstRon
                } else {
                    AgariMethod::Ron
                };
                let abort = self.discard_aborts_before_calls(round, *tile, *from_rinshan);
                (*src, *tile, method, !abort, false)
            }
            TrackedTurn::OfferedKan { seat: src, proposal, .. } if *src != seat => {
                let (method, rob_ankan) = match proposal {
                    TrackedKan::Ankan { .. } => (AgariMethod::RobAnkan, true),
                    TrackedKan::Kakan { .. } => (AgariMethod::RobKakan, false),
                };
                (*src, proposal.offered_tile(), method, false, rob_ankan)
            }
            TrackedTurn::OfferedKita { seat: src, tile, .. } if *src != seat => {
                (*src, *tile, AgariMethod::RobKita, false, false)
            }
            _ => return None,
        })
    }

    #[cfg(feature = "mjai")]
    fn mjai_riichi_before_replacement(&self) -> Option<SeatMap<RiichiState>> {
        self.round.as_ref().map(|round| SeatMap::from_fn(self.mode(), |seat| round.players[seat].riichi))
    }

    #[cfg(feature = "replay")]
    pub(crate) fn settle_tracked(
        &self,
        reason: &EndReason,
        agari: Option<AgariDetails>,
    ) -> Option<RecalculatedSettlement> {
        let round = self.round.as_ref()?;
        let table = SettlementTable {
            config: &self.config,
            dealer: round.dealer,
            honba: round.honba,
            riichi: SeatMap::from_fn(self.mode(), |seat| round.players[seat].riichi.is_active()),
        };
        settlement::recalculate(
            &table, (round.round_wind, round.kyoku, round.honba), self.points, self.riichi_sticks, reason, agari,
        )
    }

    #[cfg(feature = "replay")]
    pub(crate) fn tracked_exhaustive_reason(&self) -> Option<EndReason> {
        let round = self.round.as_ref()?;
        let tenpai = SeatMap::from_fn(self.mode(), |seat| self.is_tenpai(seat));
        if tenpai.values().any(Option::is_none) {
            return None;
        }
        let nagashi_mangan = SeatMap::from_fn(self.mode(), |seat| {
            self.config.settlement.nagashi_mangan && settlement::is_nagashi(&round.players[seat].discards)
        });
        Some(EndReason::ExhaustiveDraw { tenpai: tenpai.map(Option::unwrap), nagashi_mangan })
    }

    #[cfg(feature = "replay")]
    pub(crate) fn tracked_agari(
        &self,
        claims: &[(Seat, Seat)],
        ura_names: &[String],
    ) -> Result<(EndReason, AgariDetails), TrackedAgariError> {
        let round = self.round.as_ref().ok_or("no active round")?;
        let (first, target) = *claims.first().ok_or("no winning claims")?;
        let tsumo = first == target;
        let mut claimed = SeatMap::filled(self.mode(), false);
        let ura_count = match self.config.agari.ura_dora {
            UraDora::Disabled => 0,
            UraDora::FirstIndicator => 1,
            UraDora::AllRevealed => round.dora_indicators.len(),
        };
        let mut pool = self.tile_pool.clone();
        let ura_indicators = ura_names.iter().take(ura_count).map(|tile| {
            let (kind, red) = mjai::parse_tile(tile).ok_or_else(|| format!("unknown ura indicator {tile}"))?;
            pool.allocate(kind, red).map_err(|error| error.to_string())
        }).collect::<Result<Vec<_>, _>>()?;
        let mut winners = Vec::with_capacity(claims.len());
        let mut winning_tile = None;
        let mut source = None;
        for &(seat, from) in claims {
            let player = round.players.get(seat).ok_or("winner is outside the game mode")?;
            let hand = player.hand.as_ref()
                .ok_or(TrackedAgariError::Incomplete("winner's hand is hidden"))?;
            if claimed[seat] || from != target || (tsumo && claims.len() != 1) || (!tsumo && seat == target) {
                return Err("inconsistent winning claims".into());
            }
            claimed[seat] = true;
            let (tile, method, claim_source) = if tsumo {
                let TrackedTurn::AfterDraw { seat: actor, drawn_tile, rinshan } = round.turn
                    else { return Err("tsumo outside a draw turn".into()) };
                if actor != seat {
                    return Err("tsumo by the wrong seat".into());
                }
                let tile = drawn_tile.ok_or(TrackedAgariError::Incomplete("winner's draw is hidden"))?;
                let method = super::legality::draw_method(
                    round.opening_uninterrupted && player.discards.as_slice().is_empty(),
                    round.live_remaining,
                    rinshan,
                );
                (tile, method, AgariSource::Draw { seat })
            } else {
                let (offering_seat, tile, method, _, _) = self.response_context(round, seat)
                    .ok_or("ron without an offered tile")?;
                if offering_seat != from {
                    return Err("ron targets the wrong seat".into());
                }
                if player.furiten.riichi || player.furiten.temporary || player.furiten.discard {
                    return Err(format!("{seat:?} is furiten").into());
                }
                let source = match round.turn {
                    TrackedTurn::OfferedDiscard { discard_index, .. } => {
                        AgariSource::Discard(DiscardRef { seat: from, discard_index })
                    }
                    TrackedTurn::OfferedKan { proposal: TrackedKan::Kakan { meld_index, .. }, .. } => {
                        AgariSource::Kakan { seat: from, meld_index }
                    }
                    TrackedTurn::OfferedKan { proposal: TrackedKan::Ankan { .. }, .. } => {
                        AgariSource::Ankan { seat: from }
                    }
                    TrackedTurn::OfferedKita { .. } => AgariSource::Kita { seat: from },
                    _ => unreachable!("response context has an offer"),
                };
                (tile, method, source)
            };
            winning_tile = Some(tile);
            source = Some(claim_source);
            let riichi = round.mjai_rob_riichi.as_ref().map_or(player.riichi, |states| states[seat]);
            if riichi.is_active() && ura_indicators.len() != ura_count {
                return Err(TrackedAgariError::Incomplete("ura indicators missing for a riichi winner"));
            }
            let context = AgariContext {
                mode: self.mode(),
                round_wind: round.round_wind,
                seat_wind: seat.seat_wind_in(round.dealer, self.mode()),
                method,
                riichi: riichi.into(),
                kita: player.kita.as_slice().to_vec(),
                dora_indicators: round.dora_indicators.clone(),
                ura_indicators: if riichi.is_active() { ura_indicators.clone() } else { Vec::new() },
            };
            let info = agari_info(hand, &player.melds, tile, &context, &self.config.agari)
                .map_err(|error| format!("{seat:?}: {error}"))?;
            let pao = settlement::liabilities(
                &player.melds, round.suukantsu_pao[seat], &info, method, round.rinshan_pao,
                &self.config.settlement.pao,
            );
            winners.push(WinnerDetails { seat, method, info, pao });
        }
        let reason = if tsumo {
            EndReason::Tsumo { winner: first }
        } else {
            EndReason::Ron { winners: winners.iter().map(|winner| winner.seat).collect(), source_seat: target }
        };
        Ok((reason, AgariDetails {
            winning_tile: winning_tile.expect("nonempty winning claims"),
            source: source.expect("nonempty winning claims"),
            winners,
            ura_indicators,
        }))
    }

    /// Returns semantically deduplicated legal responses for `seat`.
    pub fn deduplicated_legal_responses(&self, seat: Seat) -> Option<Vec<Response>> {
        let responses = self.legal_responses(seat)?;
        Some(deduplicate_responses(&responses, self.config.agari.aka_dora))
    }

    fn discard_aborts_before_calls(
        &self,
        round: &TrackedRound,
        offered: Tile,
        from_rinshan: bool,
    ) -> bool {
        let rules = &self.config.play.abortive_draw;
        if rules.four_wind_discards
            && offered.tile_type().suit() == Suit::Wind
            && round.opening_uninterrupted
            && round.players.values().all(|p| {
                matches!(p.discards.as_slice(), [d] if d.tile.tile_type() == offered.tile_type())
            })
        {
            return true;
        }
        if rules.four_kans && from_rinshan && round.kan_count() == 4 {
            return round
                .players
                .values()
                .filter(|p| p.melds.as_slice().iter().any(Meld::is_kan))
                .count()
                > 1;
        }
        false
    }

    /// Applies an omniscient [`GameChange`] emitted by [`crate::engine::Engine`].
    pub fn apply_game_change(&mut self, change: &GameChange) -> Result<(), TrackerError> {
        match change {
            GameChange::RoundStarted {
                round_wind,
                kyoku,
                honba,
                points,
                riichi_sticks,
                initial_hands,
                initial_dora_indicator,
            } => {
                let mode = self.mode();
                let hands = SeatMap::from_fn(mode, |seat| {
                    if self.observer.is_none_or(|obs| obs == seat) {
                        (Some(initial_hands[seat].clone()), initial_hands[seat].len())
                    } else {
                        (None, initial_hands[seat].len())
                    }
                });
                self.start_round_internal(
                    *round_wind,
                    *kyoku,
                    *honba,
                    *points,
                    *riichi_sticks,
                    hands,
                    *initial_dora_indicator,
                )
            }
            GameChange::DoraIndicatorRevealed { dora_indicator } => {
                self.apply_dora_revealed(*dora_indicator)
            }
            GameChange::TileDrawn { seat, tile, rinshan } => {
                let visible = if self.observer.is_none_or(|obs| obs == *seat) {
                    Some(*tile)
                } else {
                    None
                };
                self.apply_tile_drawn(*seat, visible, *rinshan)
            }
            GameChange::RiichiDeclared { seat, declaration } => {
                self.apply_riichi_declared(*seat, *declaration)
            }
            GameChange::TileDiscarded { seat, discard_index, discard } => {
                self.apply_tile_discarded(*seat, *discard_index, discard)
            }
            GameChange::RiichiEstablished { seat, kind, declaration } => {
                self.apply_riichi_established(*seat, *kind, *declaration)
            }
            GameChange::IppatsuEnded { seat } => self.apply_ippatsu_ended(*seat),
            GameChange::FuritenChanged { seat, furiten } => {
                self.apply_furiten_changed(*seat, *furiten)
            }
            GameChange::ChiPonEstablished { seat, meld_index, meld, called_discard } => {
                self.apply_call_established(*seat, *meld_index, meld, *called_discard)
            }
            GameChange::KanDeclared { seat, proposal } => {
                self.apply_kan_declared(*seat, (*proposal).into())
            }
            GameChange::KanEstablished { seat, meld_index, meld, called_discard } => {
                if let Some(reference) = called_discard {
                    self.apply_call_established(*seat, *meld_index, meld, *reference)
                } else {
                    self.apply_own_kan_established(*seat, *meld_index, meld)
                }
            }
            GameChange::KitaDeclared { seat, tile } => self.apply_kita_declared(*seat, *tile),
            GameChange::KitaEstablished { seat, tile } => self.apply_kita_established(*seat, *tile),
            GameChange::RoundEnded { reason, result } => self.apply_round_ended(reason, result),
            GameChange::ResponseLocked { .. }
            | GameChange::RoundReady { .. }
            | GameChange::GameEnded { .. } => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_round_internal(
        &mut self,
        round_wind: TileType,
        kyoku: u8,
        honba: u16,
        points: SeatMap<i32>,
        riichi_sticks: RiichiSticks,
        hands: SeatMap<(Option<Hand>, usize)>,
        initial_dora_indicator: Tile,
    ) -> Result<(), TrackerError> {
        let mode = self.mode();
        if points.mode() != mode || hands.mode() != mode {
            return Err(TrackerError::InconsistentState("round start mode mismatch".into()));
        }
        let dealer = kyoku
            .checked_sub(1)
            .and_then(|i| Seat::from_index_in(usize::from(i), mode))
            .ok_or_else(|| TrackerError::InconsistentState(format!("invalid kyoku {kyoku}")))?;

        self.tile_pool = TileCopyPool::new(mode.tile_set(), self.config.agari.aka_dora);
        self.tile_pool.mark_physical(initial_dora_indicator)?;
        self.points = points;
        self.riichi_sticks = riichi_sticks;

        let mut players = SeatMap::from_fn(mode, |_| TrackedPlayer {
            hand: None,
            concealed_count: 0,
            melds: Melds::default(),
            discards: Discards::default(),
            kita: KitaTiles::default(),
            riichi: RiichiState::None,
            furiten: FuritenState::default(),
        });
        for &seat in mode.seats() {
            let (hand, count) = &hands[seat];
            if let Some(h) = hand {
                for &tile in h.tiles() {
                    self.tile_pool.mark_physical(tile)?;
                }
            }
            players[seat].hand = hand.clone();
            players[seat].concealed_count = *count;
        }
        let dealt: usize = players.values().map(|p| p.concealed_count).sum();
        let live_remaining = mode.initial_live_end().saturating_sub(dealt);

        self.round = Some(TrackedRound {
            round_wind,
            kyoku,
            honba,
            dealer,
            players,
            dora_indicators: vec![initial_dora_indicator],
            live_remaining,
            rinshan_remaining: mode.rinshan_count(),
            turn: TrackedTurn::Start,
            opening_uninterrupted: true,
            pending_riichi_declaration: None,
            pending_rinshan_seat: None,
            rinshan_pao: None,
            suukantsu_pao: SeatMap::filled(mode, None),
            mjai_rob_riichi: None,
        });
        Ok(())
    }

    pub(crate) fn apply_dora_revealed(&mut self, indicator: Tile) -> Result<(), TrackerError> {
        self.tile_pool.mark_physical(indicator)?;
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.dora_indicators.push(indicator);
        Ok(())
    }

    pub(crate) fn apply_tile_drawn(
        &mut self,
        seat: Seat,
        tile: Option<Tile>,
        rinshan: bool,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        if let Some(t) = tile {
            self.tile_pool.mark_physical(t)?;
        }
        self.record_missed_responses_if_any();
        let clear_on_draw = self.config.play.temporary_furiten_end == FuritenEnd::OwnDrawOrCall;
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        if round.live_remaining == 0 {
            return Err(TrackerError::InconsistentState("live wall exhausted on draw".into()));
        }
        round.live_remaining -= 1;
        if rinshan {
            if round.rinshan_remaining == 0 {
                return Err(TrackerError::InconsistentState("rinshan exhausted on draw".into()));
            }
            round.rinshan_remaining -= 1;
        }
        round.pending_rinshan_seat = None;
        round.mjai_rob_riichi = None;
        if !rinshan {
            round.rinshan_pao = None;
        }
        let player = &mut round.players[seat];
        player.concealed_count += 1;
        if clear_on_draw {
            player.furiten.temporary = false;
        }
        round.turn = TrackedTurn::AfterDraw { seat, drawn_tile: tile, rinshan };
        Ok(())
    }

    pub(crate) fn apply_riichi_declared(
        &mut self,
        seat: Seat,
        declaration: usize,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.pending_riichi_declaration = Some((seat, declaration));
        Ok(())
    }

    pub(crate) fn apply_tile_discarded(
        &mut self,
        seat: Seat,
        discard_index: usize,
        discard: &Discard,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        self.tile_pool.mark_physical(discard.tile)?;
        let missed_tsumo = self.check_missed_riichi_tsumo(seat);
        let clear_on_discard = self.config.play.temporary_furiten_end == FuritenEnd::OwnDiscard;
        let policy = self.config.play.tenpai_tiles;
        let tile_set = self.mode().tile_set();

        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        let (drawn_tile, from_rinshan) = match round.turn {
            TrackedTurn::AfterDraw { seat: actor, drawn_tile, rinshan } if actor == seat => {
                (drawn_tile, rinshan)
            }
            TrackedTurn::AfterCall { seat: actor, .. } if actor == seat => (None, false),
            _ => {
                return Err(TrackerError::InconsistentState(format!(
                    "discard by {seat:?} outside their turn"
                )));
            }
        };

        let pending_riichi = match round.pending_riichi_declaration {
            Some((declarer, decl_idx)) if declarer == seat && decl_idx == discard_index => {
                round.pending_riichi_declaration = None;
                Some(if round.opening_uninterrupted && discard_index == 0 {
                    RiichiKind::Double
                } else {
                    RiichiKind::Normal
                })
            }
            _ => None,
        };

        let player = &mut round.players[seat];
        if player.discards.as_slice().len() != discard_index {
            return Err(TrackerError::InconsistentState(format!(
                "discard index mismatch for {seat:?}"
            )));
        }
        if let Some(hand) = &mut player.hand {
            match drawn_tile {
                Some(drawn) if drawn == discard.tile => {}
                Some(drawn) => {
                    hand.remove(discard.tile).map_err(|_| {
                        TrackerError::InconsistentState(format!(
                            "discarded tile {} not in hand",
                            discard.tile.tile_type()
                        ))
                    })?;
                    hand.insert(drawn).map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                }
                None => {
                    hand.remove(discard.tile).map_err(|_| {
                        TrackerError::InconsistentState(format!(
                            "discarded tile {} not in hand after call",
                            discard.tile.tile_type()
                        ))
                    })?;
                }
            }
        }
        player.concealed_count = player
            .concealed_count
            .checked_sub(1)
            .ok_or_else(|| TrackerError::InconsistentState("concealed count underflow".into()))?;
        player
            .discards
            .push(discard.to_owned())
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;

        player.furiten.riichi |= missed_tsumo;
        if clear_on_discard {
            player.furiten.temporary = false;
        }
        recompute_discard_furiten(player, policy, tile_set);
        if pending_riichi.is_none() {
            if let RiichiState::Active { ippatsu, .. } = &mut player.riichi {
                *ippatsu = false;
            }
        }
        round.turn = TrackedTurn::OfferedDiscard {
            seat,
            discard_index,
            tile: discard.tile,
            pending_riichi,
            from_rinshan,
        };
        Ok(())
    }

    pub(crate) fn apply_riichi_established(
        &mut self,
        seat: Seat,
        kind: RiichiKind,
        declaration: usize,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let ippatsu = self.config.agari.ippatsu;
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.players[seat].riichi = RiichiState::Active { kind, ippatsu, declaration };
        self.points[seat] = self.points[seat].saturating_sub(1000);
        if let Some(next) = self.riichi_sticks.checked_add(1) {
            self.riichi_sticks = next;
        }
        Ok(())
    }

    pub(crate) fn apply_ippatsu_ended(&mut self, seat: Seat) -> Result<(), TrackerError> {
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        if let Some(player) = round.players.get_mut(seat) {
            if let RiichiState::Active { ippatsu, .. } = &mut player.riichi {
                *ippatsu = false;
            }
        }
        Ok(())
    }

    pub(crate) fn apply_furiten_changed(
        &mut self,
        seat: Seat,
        furiten: FuritenState,
    ) -> Result<(), TrackerError> {
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        if let Some(player) = round.players.get_mut(seat) {
            player.furiten = furiten;
        }
        Ok(())
    }

    pub(crate) fn apply_call_established(
        &mut self,
        seat: Seat,
        meld_index: usize,
        meld: &Meld,
        called_discard: DiscardRef,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) || !self.mode().contains_seat(called_discard.seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        for tile in meld.all_tiles() {
            self.tile_pool.mark_physical(tile)?;
        }
        self.record_missed_responses_if_any();
        let clear_on_call = self.config.play.temporary_furiten_end == FuritenEnd::OwnDrawOrCall;
        let kuikae = self.config.play.kuikae;
        let policy = self.config.play.tenpai_tiles;
        let tile_set = self.mode().tile_set();

        let (spent, called, response): (&[Tile], Tile, Response) = match meld {
            Meld::Chi { tiles, called, .. } => (tiles, *called, Response::Chi { tiles: *tiles }),
            Meld::Pon { tiles, called, .. } => (tiles, *called, Response::Pon { tiles: *tiles }),
            Meld::Minkan { tiles, called, .. } => {
                (tiles, *called, Response::Minkan { tiles: *tiles })
            }
            _ => {
                return Err(TrackerError::InconsistentState(
                    "called meld must be chi, pon, or minkan".into(),
                ));
            }
        };

        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        let caller = &mut round.players[seat];
        if caller.melds.len() != meld_index {
            return Err(TrackerError::InconsistentState("non-contiguous meld index".into()));
        }
        if let Some(hand) = &mut caller.hand {
            for &tile in spent {
                hand.remove(tile).map_err(|_| {
                    TrackerError::InconsistentState(format!(
                        "called tile {} not in hand",
                        tile.tile_type()
                    ))
                })?;
            }
        }
        caller.concealed_count = caller
            .concealed_count
            .checked_sub(spent.len())
            .ok_or_else(|| TrackerError::InconsistentState("concealed count underflow on call".into()))?;
        caller
            .melds
            .push(meld.to_owned())
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        if clear_on_call {
            caller.furiten.temporary = false;
        }
        if meld.is_kan() {
            recompute_discard_furiten(caller, policy, tile_set);
        }

        round.players[called_discard.seat]
            .discards
            .mark_called(called_discard.discard_index, MeldRef { seat, meld_index })
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;

        round.opening_uninterrupted = false;
        for player in round.players.values_mut() {
            if let RiichiState::Active { ippatsu, .. } = &mut player.riichi {
                *ippatsu = false;
            }
        }

        if meld.is_kan() {
            round.rinshan_pao = Some(called_discard.seat);
            if round.players[seat].melds.as_slice().iter().filter(|meld| meld.is_kan()).count() == 4 {
                round.suukantsu_pao[seat] = Some(called_discard.seat);
            }
            round.pending_rinshan_seat = Some(seat);
            round.turn = TrackedTurn::Start;
        } else {
            let forbidden = forbidden_after_call(kuikae, called, &response);
            round.turn = TrackedTurn::AfterCall { seat, forbidden };
        }
        Ok(())
    }

    pub(crate) fn apply_kan_declared(
        &mut self,
        seat: Seat,
        proposal: TrackedKan,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        match proposal {
            TrackedKan::Ankan { tiles } => {
                for t in tiles {
                    self.tile_pool.mark_physical(t)?;
                }
            }
            TrackedKan::Kakan { tile, .. } => {
                self.tile_pool.mark_physical(tile)?;
            }
        }
        let missed_tsumo = self.check_missed_riichi_tsumo(seat);
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        if let TrackedTurn::AfterDraw { seat: actor, drawn_tile: Some(drawn), .. } = round.turn {
            if actor == seat {
                if let Some(hand) = &mut round.players[seat].hand {
                    let _ = hand.insert(drawn);
                }
            }
        }
        round.players[seat].furiten.riichi |= missed_tsumo;
        round.turn = TrackedTurn::OfferedKan { seat, proposal, committed: false };
        Ok(())
    }

    pub(crate) fn apply_own_kan_established(
        &mut self,
        seat: Seat,
        meld_index: usize,
        meld: &Meld,
    ) -> Result<(), TrackerError> {
        self.record_missed_responses_if_any();
        self.commit_own_kan(seat, meld_index, meld)
    }

    fn commit_own_kan(
        &mut self,
        seat: Seat,
        meld_index: usize,
        meld: &Meld,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let policy = self.config.play.tenpai_tiles;
        let tile_set = self.mode().tile_set();
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        let player = &mut round.players[seat];
        match meld {
            Meld::Ankan { tiles } => {
                if let Some(hand) = &mut player.hand {
                    for &t in tiles {
                        hand.remove(t)
                            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                    }
                }
                player.concealed_count = player.concealed_count.checked_sub(4).ok_or_else(|| {
                    TrackerError::InconsistentState("concealed count underflow on ankan".into())
                })?;
                if player.melds.len() != meld_index {
                    return Err(TrackerError::InconsistentState("ankan meld index mismatch".into()));
                }
                player
                    .melds
                    .push(meld.to_owned())
                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
            }
            Meld::Kakan { added, .. } => {
                if let Some(hand) = &mut player.hand {
                    hand.remove(*added)
                        .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                }
                player.concealed_count = player.concealed_count.checked_sub(1).ok_or_else(|| {
                    TrackerError::InconsistentState("concealed count underflow on kakan".into())
                })?;
                player
                    .melds
                    .upgrade_pon_to_kakan(meld_index, *added)
                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
            }
            _ => {
                return Err(TrackerError::InconsistentState(
                    "own kan must be ankan or kakan".into(),
                ));
            }
        }
        recompute_discard_furiten(player, policy, tile_set);
        round.opening_uninterrupted = false;
        for p in round.players.values_mut() {
            if let RiichiState::Active { ippatsu, .. } = &mut p.riichi {
                *ippatsu = false;
            }
        }
        round.pending_rinshan_seat = Some(seat);
        round.turn = TrackedTurn::Start;
        Ok(())
    }

    pub(crate) fn apply_kita_declared(&mut self, seat: Seat, tile: Tile) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        self.tile_pool.mark_physical(tile)?;
        let missed_tsumo = self.check_missed_riichi_tsumo(seat);
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        if let TrackedTurn::AfterDraw { seat: actor, drawn_tile: Some(drawn), .. } = round.turn {
            if actor == seat {
                if let Some(hand) = &mut round.players[seat].hand {
                    let _ = hand.insert(drawn);
                }
            }
        }
        round.players[seat].furiten.riichi |= missed_tsumo;
        round.turn = TrackedTurn::OfferedKita { seat, tile, committed: false };
        Ok(())
    }

    pub(crate) fn apply_kita_established(
        &mut self,
        seat: Seat,
        tile: Tile,
    ) -> Result<(), TrackerError> {
        self.record_missed_responses_if_any();
        self.commit_kita(seat, tile)
    }

    fn commit_kita(
        &mut self,
        seat: Seat,
        tile: Tile,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let policy = self.config.play.tenpai_tiles;
        let tile_set = self.mode().tile_set();
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        let player = &mut round.players[seat];
        if let Some(hand) = &mut player.hand {
            hand.remove(tile).map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        }
        player.concealed_count = player.concealed_count.checked_sub(1).ok_or_else(|| {
            TrackerError::InconsistentState("concealed count underflow on kita".into())
        })?;
        player.kita.push(tile).map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        recompute_discard_furiten(player, policy, tile_set);
        round.opening_uninterrupted = false;
        for p in round.players.values_mut() {
            if let RiichiState::Active { ippatsu, .. } = &mut p.riichi {
                *ippatsu = false;
            }
        }
        round.pending_rinshan_seat = Some(seat);
        round.turn = TrackedTurn::Start;
        Ok(())
    }

    pub(crate) fn apply_round_ended(
        &mut self,
        _reason: &EndReason,
        result: &EndResult,
    ) -> Result<(), TrackerError> {
        let mode = self.mode();
        self.points = result.points_after;
        self.riichi_sticks = result.riichi_sticks_after;
        if let Some(round) = &mut self.round {
            for &seat in mode.seats() {
                if let Some(hand) = &result.revealed_hands[seat] {
                    round.players[seat].hand = Some(hand.clone());
                }
            }
            round.turn = TrackedTurn::Ended;
        }
        Ok(())
    }

    fn check_missed_riichi_tsumo(&self, seat: Seat) -> bool {
        let Some(round) = self.round.as_ref() else { return false };
        let Some(player) = round.players.get(seat) else { return false };
        if !player.riichi.is_active() {
            return false;
        }
        self.legal_actions(seat)
            .is_some_and(|opts| opts.contains(&Action::Tsumo))
    }

    fn record_missed_responses_if_any(&mut self) {
        let Some(round) = self.round.as_ref() else { return };
        let updates = SeatMap::from_fn(self.mode(), |seat| {
            self.seat_response(round, seat).map(|(facts, _)| facts).unwrap_or_default()
        });
        if let Some(round) = self.round.as_mut() {
            for &seat in updates.seats() {
                let facts = updates[seat];
                let p = &mut round.players[seat];
                p.furiten.temporary |= facts.matches_wait;
                p.furiten.riichi |= p.riichi.is_active() && facts.could_ron;
            }
        }
    }

    /// Applies an external MJAI event (supports both 4-player and 3-player `kita`,
    /// and both omniscient replays and single-seat streams with `?` hidden tiles).
    #[cfg(feature = "mjai")]
    #[cfg_attr(docsrs, doc(cfg(feature = "mjai")))]
    pub fn apply_mjai_event(&mut self, event: &Event) -> Result<(), TrackerError> {
        let mode = self.mode();
        let seat_of = |actor: u8| -> Result<Seat, TrackerError> {
            Seat::from_index_in(usize::from(actor), mode)
                .ok_or_else(|| TrackerError::InconsistentState(format!("invalid actor {actor}")))
        };
        match event {
            Event::None | Event::StartGame { .. } => Ok(()),
            Event::EndGame => {
                if let Some(round) = &mut self.round {
                    round.turn = TrackedTurn::Ended;
                }
                Ok(())
            }
            Event::StartKyoku {
                bakaze,
                dora_marker,
                kyoku,
                honba,
                kyotaku,
                oya,
                scores,
                tehais,
            } => {
                if scores.len() != mode.player_count() || tehais.len() != mode.player_count() {
                    return Err(TrackerError::InconsistentState(
                        "start_kyoku scores/tehais length mismatch".into(),
                    ));
                }
                let (round_wind, _) = mjai::parse_tile(bakaze)
                    .ok_or_else(|| TrackerError::InvalidTile(bakaze.clone()))?;
                if round_wind.suit() != Suit::Wind {
                    return Err(TrackerError::InvalidTile(bakaze.clone()));
                }
                let dealer = seat_of(*oya)?;
                self.tile_pool = TileCopyPool::new(mode.tile_set(), self.config.agari.aka_dora);
                let (dora_kind, dora_red) = mjai::parse_tile(dora_marker)
                    .ok_or_else(|| TrackerError::InvalidTile(dora_marker.clone()))?;
                let initial_dora = self.tile_pool.allocate(dora_kind, dora_red)?;

                let points = SeatMap::try_from(scores.clone())
                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                let mut players = SeatMap::from_fn(mode, |_| TrackedPlayer {
                    hand: None,
                    concealed_count: 0,
                    melds: Melds::default(),
                    discards: Discards::default(),
                    kita: KitaTiles::default(),
                    riichi: RiichiState::None,
                    furiten: FuritenState::default(),
                });
                let dealer_has_fourteen = tehais[dealer.index()].len() == 14;
                let mut dealer_opening_tile = None;
                for &seat in mode.seats() {
                    let raw = &tehais[seat.index()];
                    let hidden = raw.iter().any(|t| mjai::is_hidden_tile(t))
                        || self.observer.is_some_and(|obs| obs != seat);
                    if hidden {
                        players[seat].hand = None;
                        players[seat].concealed_count = raw.len();
                    } else {
                        let mut tiles = Vec::with_capacity(raw.len());
                        for name in raw {
                            let (kind, red) = mjai::parse_tile(name)
                                .ok_or_else(|| TrackerError::InvalidTile(name.clone()))?;
                            tiles.push(self.tile_pool.allocate(kind, red)?);
                        }
                        if seat == dealer && dealer_has_fourteen {
                            dealer_opening_tile = tiles.pop();
                        }
                        let hand = Hand::new(tiles)
                            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                        players[seat].concealed_count = raw.len();
                        players[seat].hand = Some(hand);
                    }
                }
                let dealt: usize = players.values().map(|p| p.concealed_count).sum();
                let live_remaining = mode.initial_live_end().saturating_sub(dealt);

                self.points = points;
                self.riichi_sticks = RiichiSticks::new(*kyotaku);
                self.round = Some(TrackedRound {
                    round_wind,
                    kyoku: *kyoku,
                    honba: *honba,
                    dealer,
                    players,
                    dora_indicators: vec![initial_dora],
                    live_remaining,
                    rinshan_remaining: mode.rinshan_count(),
                    turn: if dealer_has_fourteen {
                        TrackedTurn::AfterDraw { seat: dealer, drawn_tile: dealer_opening_tile, rinshan: false }
                    } else {
                        TrackedTurn::Start
                    },
                    opening_uninterrupted: true,
                    pending_riichi_declaration: None,
                    pending_rinshan_seat: None,
                    rinshan_pao: None,
                    suukantsu_pao: SeatMap::filled(mode, None),
                    mjai_rob_riichi: None,
                });
                Ok(())
            }
            Event::Dora { dora_marker } => {
                let (kind, red) = mjai::parse_tile(dora_marker)
                    .ok_or_else(|| TrackerError::InvalidTile(dora_marker.clone()))?;
                let tile = self.tile_pool.allocate(kind, red)?;
                self.apply_dora_revealed(tile)
            }
            Event::Tsumo { actor, pai } => {
                let seat = seat_of(*actor)?;
                let rinshan = self
                    .round
                    .as_ref()
                    .ok_or(TrackerError::NoActiveRound)?
                    .pending_rinshan_seat
                    == Some(seat);
                let tile = if mjai::is_hidden_tile(pai) || self.observer.is_some_and(|obs| obs != seat) {
                    None
                } else {
                    let (kind, red) = mjai::parse_tile(pai)
                        .ok_or_else(|| TrackerError::InvalidTile(pai.clone()))?;
                    Some(self.tile_pool.allocate(kind, red)?)
                };
                self.apply_tile_drawn(seat, tile, rinshan)
            }
            Event::Reach { actor } => {
                let seat = seat_of(*actor)?;
                let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                let declaration = round.players[seat].discards.as_slice().len();
                self.apply_riichi_declared(seat, declaration)
            }
            Event::Dahai { actor, pai, tsumogiri } => {
                let seat = seat_of(*actor)?;
                let (kind, red) = mjai::parse_tile(pai)
                    .ok_or_else(|| TrackerError::InvalidTile(pai.clone()))?;
                let aka = self.config.agari.aka_dora;
                let (tile, discard_kind, discard_index) = {
                    let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                    let player = &round.players[seat];
                    let discard_index = player.discards.as_slice().len();
                    let (drawn, dealt) = match round.turn {
                        TrackedTurn::AfterDraw { seat: a, drawn_tile, rinshan } if a == seat => {
                            (drawn_tile, self.deals_initial_fourteen(round, seat, rinshan))
                        }
                        _ => (None, false),
                    };
                    if let Some(hand) = &player.hand {
                        let drawn_matches =
                            drawn.filter(|&d| d.tile_type() == kind && aka.is_aka(d) == red);
                        let hand_exact = hand
                            .tiles()
                            .iter()
                            .copied()
                            .find(|&t| t.tile_type() == kind && aka.is_aka(t) == red);
                        // 兼容外部 4 赤/异规牌谱在默认 3 赤配置下同种牌的副本回退。
                        let drawn_kind = drawn.filter(|&d| d.tile_type() == kind);
                        let hand_kind = hand.tiles().iter().copied().find(|&t| t.tile_type() == kind);
                        let chosen = match *tsumogiri {
                            Some(true) => drawn_matches.or(drawn_kind).or(hand_exact).or(hand_kind),
                            Some(false) => hand_exact.or(hand_kind).or(drawn_matches).or(drawn_kind),
                            None => drawn_matches.or(hand_exact).or(drawn_kind).or(hand_kind),
                        }
                        .ok_or_else(|| {
                            TrackerError::InconsistentState(format!(
                                "seat {seat:?} discarded `{pai}` not held in hand"
                            ))
                        })?;
                        let dk = if drawn == Some(chosen) && !dealt {
                            DiscardKind::Tsumogiri
                        } else {
                            DiscardKind::Tedashi
                        };
                        (chosen, dk, discard_index)
                    } else {
                        let chosen = self.tile_pool.allocate(kind, red)?;
                        let dk = if *tsumogiri == Some(true) && !dealt {
                            DiscardKind::Tsumogiri
                        } else {
                            DiscardKind::Tedashi
                        };
                        (chosen, dk, discard_index)
                    }
                };
                self.apply_tile_discarded(
                    seat,
                    discard_index,
                    &Discard { tile, kind: discard_kind, called_by: None },
                )
            }
            Event::ReachAccepted { actor } => {
                let seat = seat_of(*actor)?;
                let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                let (kind, declaration) = match round.turn {
                    TrackedTurn::OfferedDiscard {
                        seat: src,
                        discard_index,
                        pending_riichi,
                        ..
                    } if src == seat => (
                        pending_riichi.unwrap_or(RiichiKind::Normal),
                        discard_index,
                    ),
                    _ => (
                        RiichiKind::Normal,
                        round.players[seat].discards.as_slice().len().saturating_sub(1),
                    ),
                };
                self.apply_riichi_established(seat, kind, declaration)
            }
            Event::Chi { actor, target, consumed, .. } => {
                let seat = seat_of(*actor)?;
                let from = seat_of(*target)?;
                self.apply_mjai_open_call(seat, from, consumed, OpenCallKind::Chi)
            }
            Event::Pon { actor, target, consumed, .. } => {
                let seat = seat_of(*actor)?;
                let from = seat_of(*target)?;
                self.apply_mjai_open_call(seat, from, consumed, OpenCallKind::Pon)
            }
            Event::Daiminkan { actor, target, consumed, .. } => {
                let seat = seat_of(*actor)?;
                let from = seat_of(*target)?;
                self.apply_mjai_open_call(seat, from, consumed, OpenCallKind::Minkan)
            }
            Event::Ankan { actor, consumed } => {
                let seat = seat_of(*actor)?;
                let tiles = self.resolve_mjai_own_tiles(seat, consumed)?;
                let tiles: [Tile; 4] = tiles.try_into().expect("four ankan tiles");
                let meld_index = self
                    .round
                    .as_ref()
                    .ok_or(TrackerError::NoActiveRound)?
                    .players[seat]
                    .melds
                    .len();
                self.apply_kan_declared(seat, TrackedKan::Ankan { tiles })?;
                let riichi = self.mjai_riichi_before_replacement();
                self.commit_own_kan(seat, meld_index, &Meld::Ankan { tiles })?;
                if let Some(round) = &mut self.round {
                    round.mjai_rob_riichi = riichi;
                    round.rinshan_pao = None;
                    round.turn = TrackedTurn::OfferedKan {
                        seat,
                        proposal: TrackedKan::Ankan { tiles },
                        committed: true,
                    };
                }
                Ok(())
            }
            Event::Kakan { actor, pai, .. } => {
                let seat = seat_of(*actor)?;
                let added = self.resolve_mjai_own_tiles(seat, std::slice::from_ref(pai))?[0];
                let (meld_index, pon_tiles, pon_called, from) = {
                    let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                    round.players[seat]
                        .melds
                        .as_slice()
                        .iter()
                        .enumerate()
                        .find_map(|(idx, meld)| match meld {
                            Meld::Pon { tiles, called, from }
                                if called.tile_type() == added.tile_type() =>
                            {
                                Some((idx, *tiles, *called, *from))
                            }
                            _ => None,
                        })
                        .ok_or_else(|| {
                            TrackerError::InconsistentState(format!(
                                "kakan `{pai}` has no matching pon for {seat:?}"
                            ))
                        })?
                };
                let proposal =
                    TrackedKan::Kakan { tile: added, meld_index, pon_tiles, pon_called };
                self.apply_kan_declared(seat, proposal)?;
                let riichi = self.mjai_riichi_before_replacement();
                self.commit_own_kan(
                    seat,
                    meld_index,
                    &Meld::Kakan { tiles: pon_tiles, called: pon_called, added, from },
                )?;
                if let Some(round) = &mut self.round {
                    round.mjai_rob_riichi = riichi;
                    round.rinshan_pao = None;
                    round.turn = TrackedTurn::OfferedKan { seat, proposal, committed: true };
                }
                Ok(())
            }
            Event::Kita { actor, pai } => {
                let seat = seat_of(*actor)?;
                let tile = self.resolve_mjai_own_tiles(seat, std::slice::from_ref(pai))?[0];
                self.apply_kita_declared(seat, tile)?;
                let riichi = self.mjai_riichi_before_replacement();
                self.commit_kita(seat, tile)?;
                if let Some(round) = &mut self.round {
                    round.mjai_rob_riichi = riichi;
                    round.rinshan_pao = None;
                    round.turn = TrackedTurn::OfferedKita { seat, tile, committed: true };
                }
                Ok(())
            }
            Event::Hora { deltas, .. } => {
                if let Some(d) = deltas {
                    if d.len() == mode.player_count() {
                        for &seat in mode.seats() {
                            self.points[seat] = self.points[seat].saturating_add(d[seat.index()]);
                        }
                    }
                }
                self.riichi_sticks = RiichiSticks::ZERO;
                Ok(())
            }
            Event::Ryukyoku { deltas, .. } => {
                if let Some(d) = deltas {
                    if d.len() == mode.player_count() {
                        for &seat in mode.seats() {
                            self.points[seat] = self.points[seat].saturating_add(d[seat.index()]);
                        }
                    }
                }
                Ok(())
            }
            Event::EndKyoku => {
                if let Some(round) = &mut self.round {
                    round.turn = TrackedTurn::Ended;
                }
                Ok(())
            }
        }
    }

    #[cfg(feature = "mjai")]
    fn resolve_mjai_own_tiles(
        &mut self,
        seat: Seat,
        names: &[String],
    ) -> Result<Vec<Tile>, TrackerError> {
        let aka = self.config.agari.aka_dora;
        let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
        let player = &round.players[seat];
        if let Some(hand) = &player.hand {
            let mut pool: Vec<Tile> = hand.tiles().to_vec();
            if let TrackedTurn::AfterDraw { seat: a, drawn_tile: Some(d), .. } = round.turn {
                if a == seat {
                    pool.push(d);
                }
            }
            let mut resolved = Vec::with_capacity(names.len());
            for name in names {
                let (kind, red) = mjai::parse_tile(name)
                    .ok_or_else(|| TrackerError::InvalidTile(name.clone()))?;
                let pos = pool
                    .iter()
                    .position(|&t| t.tile_type() == kind && aka.is_aka(t) == red)
                    .or_else(|| pool.iter().position(|&t| t.tile_type() == kind))
                    .ok_or_else(|| {
                        TrackerError::InconsistentState(format!(
                            "seat {seat:?} does not hold `{name}`"
                        ))
                    })?;
                resolved.push(pool.remove(pos));
            }
            Ok(resolved)
        } else {
            let mut resolved = Vec::with_capacity(names.len());
            for name in names {
                let (kind, red) = mjai::parse_tile(name)
                    .ok_or_else(|| TrackerError::InvalidTile(name.clone()))?;
                resolved.push(self.tile_pool.allocate(kind, red)?);
            }
            Ok(resolved)
        }
    }

    #[cfg(feature = "mjai")]
    fn apply_mjai_open_call(
        &mut self,
        seat: Seat,
        from: Seat,
        consumed: &[String],
        kind: OpenCallKind,
    ) -> Result<(), TrackerError> {
        let (called_discard, called_tile, meld_index) = {
            let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
            let TrackedTurn::OfferedDiscard { seat: src, discard_index, tile, .. } = round.turn
            else {
                return Err(TrackerError::InconsistentState(
                    "open call without an offered discard".into(),
                ));
            };
            if src != from {
                return Err(TrackerError::InconsistentState(format!(
                    "open call target {from:?} differs from last discarder {src:?}"
                )));
            }
            (
                DiscardRef { seat: src, discard_index },
                tile,
                round.players[seat].melds.len(),
            )
        };
        let spent = self.resolve_mjai_own_tiles(seat, consumed)?;
        let meld = match kind {
            OpenCallKind::Chi => Meld::Chi {
                tiles: spent.try_into().expect("two chi tiles"),
                called: called_tile,
                from,
            },
            OpenCallKind::Pon => Meld::Pon {
                tiles: spent.try_into().expect("two pon tiles"),
                called: called_tile,
                from,
            },
            OpenCallKind::Minkan => Meld::Minkan {
                tiles: spent.try_into().expect("three minkan tiles"),
                called: called_tile,
                from,
            },
        };
        meld.validate().map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        self.apply_call_established(seat, meld_index, &meld, called_discard)
    }
}

#[cfg(feature = "mjai")]
enum OpenCallKind {
    Chi,
    Pon,
    Minkan,
}

fn recompute_discard_furiten(
    player: &mut TrackedPlayer,
    policy: crate::rules::TenpaiTiles,
    tile_set: TileSet,
) {
    let Some(hand) = &player.hand else { return };
    let river = player.discards.as_slice();
    if river.is_empty() || hand.len() + 3 * player.melds.len() != 13 {
        player.furiten.discard = false;
        return;
    }
    let Some(counts) = TileCounts::from_hand(hand) else {
        player.furiten.discard = false;
        return;
    };
    let waits = retained_waits(&counts, &player.melds, &player.kita, policy, tile_set);
    if waits.is_empty() {
        player.furiten.discard = false;
        return;
    }
    let mut discarded = TileMask::EMPTY;
    for d in river {
        discarded.insert(d.tile.tile_type());
    }
    player.furiten.discard = discarded.intersects(waits);
}

#[cfg(all(test, any(feature = "record", feature = "mjai")))]
mod tests {
    use super::*;
    #[cfg(feature = "record")]
    use crate::engine::{Choice, ChoiceOptions, Engine, GameMessage, NextStep};
    #[cfg(feature = "record")]
    use crate::record::project_changes;
    use crate::rules::GameLength;

    #[cfg(feature = "record")]
    #[test]
    fn seat_tracker_matches_engine_options_and_shanten_without_a_wall() {
        let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Tonpuu);
        let mut engine = Engine::new(config.clone()).unwrap();
        let mut omni = EventTracker::new(config.clone()).unwrap();
        let mut south_client = EventTracker::for_seat(config, Seat::SOUTH).unwrap();

        let order: [Tile; 136] = std::array::from_fn(|i| Tile::from_id(i as u8).unwrap());
        let wall = crate::core::Wall::new(order).unwrap();
        let NextStep::AwaitWall { window_id } = engine.next() else { unreachable!() };
        let step = engine.submit(GameMessage::Wall { window_id, wall });
        for c in &step.changes {
            omni.apply_game_change(c).unwrap();
        }
        for vc in project_changes(&step.changes, Seat::SOUTH) {
            south_client.apply_visible_change(&vc).unwrap();
        }

        // 前 12 步每一步都核对无牌山 tracker 的合法动作/响应与 Engine::options 完全一致！
        for _ in 0..12 {
            let NextStep::Choose { window_id, pending } = engine.next() else { break };
            let seat = GameMode::FourPlayer
                .seats()
                .iter()
                .copied()
                .find(|&s| pending[s])
                .unwrap();
            let engine_opts = engine.options(window_id, seat).unwrap();
            let chosen = match engine_opts {
                ChoiceOptions::Actions(opts) => {
                    let tracked = omni.legal_actions(seat).expect("omni legal actions");
                    assert_eq!(tracked, opts);
                    if seat == Seat::SOUTH {
                        assert_eq!(south_client.legal_actions(Seat::SOUTH).unwrap(), opts);
                        assert!(south_client.shanten(Seat::SOUTH).is_some());
                        assert!(south_client.shanten(Seat::EAST).is_none());
                    }
                    let discard = opts
                        .iter()
                        .find(|a| matches!(a, Action::Discard(_)))
                        .unwrap()
                        .clone();
                    Choice::Action(discard)
                }
                ChoiceOptions::Responses(opts) => {
                    let tracked = omni.legal_responses(seat).expect("omni legal responses");
                    assert_eq!(tracked, opts);
                    if seat == Seat::SOUTH {
                        assert_eq!(south_client.legal_responses(Seat::SOUTH).unwrap(), opts);
                    }
                    Choice::Response(Response::Pass)
                }
            };
            let step = engine.submit(GameMessage::Choose { window_id, seat, choice: chosen });
            for c in &step.changes {
                omni.apply_game_change(c).unwrap();
            }
            for vc in project_changes(&step.changes, Seat::SOUTH) {
                south_client.apply_visible_change(&vc).unwrap();
            }
        }
        // 可见牌剩余计数合法且在 0..=4 范围内。
        for kind in TileType::all() {
            assert!(south_client.remaining_invisible(kind).unwrap() <= 4);
        }
    }

    #[cfg(feature = "mjai")]
    #[test]
    fn mjai_tracker_detects_fifth_tile_copy_violation() {
        let config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Tonpuu);
        let mut tracker = EventTracker::new(config).unwrap();
        tracker
            .apply_mjai_event(&Event::StartKyoku {
                bakaze: "E".into(),
                dora_marker: "1m".into(),
                kyoku: 1,
                honba: 0,
                kyotaku: 0,
                oya: 0,
                scores: vec![25000; 4],
                tehais: vec![
                    vec!["1m".into(), "1m".into(), "1m".into()],
                    vec!["?".into(); 13],
                    vec!["?".into(); 13],
                    vec!["?".into(); 13],
                ],
            })
            .unwrap();
        // 1m 已出现 4 张（宝牌指示牌 1 张 + 东家 3 张），再摸第 5 张 1m 必须报错！
        let err = tracker
            .apply_mjai_event(&Event::Tsumo { actor: 0, pai: "1m".into() })
            .unwrap_err();
        assert_eq!(err, TrackerError::TileExhausted(TileType::MAN_1));
    }
}
