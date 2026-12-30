//! Owned, observer-only snapshots for UI and decision policies. No wall or other hands.
use super::query::VisibleTiles;
use super::*;
use crate::algorithm::{DiscardAnalysis, TileCounts};
use crate::core::{
    Action, Discards, Hand, KitaTiles, Melds, Response, Seat, SeatMap, Tile, TileType,
};
use crate::rules::GameConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicPlayer {
    /// Total concealed count including any tile drawn this turn; declared melds and kita are tracked separately.
    pub concealed_count: usize,
    pub melds: Melds,
    pub discards: Discards,
    pub kita: KitaTiles,
    pub riichi: RiichiState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegalOptions {
    /// No pending decision for this seat.
    Idle,
    /// There is insufficient information to decide.
    Unknown,
    Actions(Vec<Action>),
    Responses(Vec<Response>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisibleTurn {
    Start,
    Action(Seat),
    Discard {
        seat: Seat,
        index: usize,
        pending_riichi: Option<RiichiKind>,
    },
    Kan {
        seat: Seat,
        proposal: TrackedKan,
    },
    Kita {
        seat: Seat,
        tile: Tile,
    },
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleRound {
    pub round_wind: TileType,
    pub kyoku: u8,
    pub honba: u16,
    pub dealer: Seat,
    pub players: SeatMap<PublicPlayer>,
    /// None if the complete concealed hand isn't known.
    pub hand: Option<Hand>,
    /// Known subset only when hand is unavailable. Other seats never expose private tiles.
    pub partial: Vec<Tile>,
    pub drawn: Option<Tile>,
    pub furiten: Option<FuritenState>,
    pub dora_indicators: Vec<Tile>,
    pub live_remaining: usize,
    pub rinshan_remaining: usize,
    pub turn: VisibleTurn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerView {
    pub observer: Seat,
    pub config: GameConfig,
    /// Missing when an observed settlement omitted its payments.
    pub points: Option<SeatMap<i32>>,
    pub riichi_sticks: RiichiSticks,
    pub round: Option<VisibleRound>,
    pub options: LegalOptions,
}

impl PlayerView {
    /// Unseen copies by [`TileType::index`], or `None` outside a round.
    ///
    /// Counts only information in this snapshot. Unseen copies can be in
    /// opponents' hands, the live wall or the dead wall. Excluded types are zero.
    /// Reuse this array for every candidate discard, since the discard stays visible.
    pub fn remaining_invisible(&self) -> Option<[u8; 34]> {
        Some(self.visible_set()?.remaining(self.config.mode.tile_set()))
    }

    pub(crate) fn unseen_tiles(&self) -> Option<Vec<Tile>> {
        let seen = self.visible_set()?;
        Some(
            self.config
                .mode
                .tile_set()
                .tiles()
                .filter(|&t| !seen.contains(t))
                .collect(),
        )
    }

    pub(crate) fn visible_set(&self) -> Option<VisibleTiles> {
        let round = self.round.as_ref()?;
        let mut seen = VisibleTiles::new();
        for (seat, player) in round.players.iter() {
            let hand = round.hand.as_ref().filter(|_| seat == self.observer);
            seen.player(hand, &player.melds, &player.discards, &player.kita);
        }
        for &tile in round
            .partial
            .iter()
            .chain(&round.drawn)
            .chain(&round.dora_indicators)
        {
            seen.mark(tile);
        }
        // A declaration is public even before it appears in the melds or kita.
        match round.turn {
            VisibleTurn::Kan {
                proposal: TrackedKan::Ankan { tiles },
                ..
            } => {
                for tile in tiles {
                    seen.mark(tile);
                }
            }
            VisibleTurn::Kan {
                proposal: TrackedKan::Kakan { tile, .. },
                ..
            }
            | VisibleTurn::Kita { tile, .. } => seen.mark(tile),
            _ => {}
        }
        Some(seen)
    }

    /// Analyze the observer's complete hand on their action turn, including the draw.
    /// The analysis covers all held types. Use `view.options` for legal discards.
    pub fn discard_analysis(&self) -> Option<DiscardAnalysis> {
        let round = self.round.as_ref()?;
        if round.turn != VisibleTurn::Action(self.observer) {
            return None;
        }
        let mut counts = TileCounts::from_hand(round.hand.as_ref()?)?;
        if let Some(tile) = round.drawn {
            counts.add(tile.tile_type())?;
        }
        DiscardAnalysis::new(&counts, self.config.mode.tile_set())
    }
}

impl Engine {
    /// Only expose legal choices for this observer. Window IDs stay with the caller.
    pub fn view_for(&self, observer: Seat) -> Result<PlayerView, TrackerError> {
        let state = self.state();
        if !state.config.mode.contains_seat(observer) {
            return Err(TrackerError::InvalidSeat(observer));
        }
        let mut result = PlayerView {
            observer,
            config: state.config.clone(),
            points: Some(state.points),
            riichi_sticks: state.riichi_sticks,
            round: None,
            options: LegalOptions::Idle,
        };
        let GameStage::InRound(round) = &state.stage else {
            return Ok(result);
        };
        let Some(v) = state.round_view() else {
            return Ok(result);
        };
        let mut held = None;
        let turn = match v.phase {
            Phase::Action(a) => {
                if let ActionTurn::AfterDraw {
                    drawn_tile,
                    rinshan,
                    ..
                } = a.turn
                {
                    held = Some((a.window.seat, drawn_tile, rinshan));
                }
                VisibleTurn::Action(a.window.seat)
            }
            Phase::Response(r) => match r.source {
                ResponseSource::Discard {
                    seat,
                    discard_index,
                    pending_riichi,
                    ..
                } => VisibleTurn::Discard {
                    seat,
                    index: discard_index,
                    pending_riichi,
                },
                ResponseSource::Kan {
                    seat,
                    proposal,
                    drawn_tile,
                    rinshan,
                } => {
                    held = Some((seat, drawn_tile, rinshan));
                    VisibleTurn::Kan {
                        seat,
                        proposal: proposal.into(),
                    }
                }
                ResponseSource::Kita {
                    seat,
                    tile,
                    drawn_tile,
                    rinshan,
                } => {
                    held = Some((seat, drawn_tile, rinshan));
                    VisibleTurn::Kita { seat, tile }
                }
            },
            Phase::End { .. } => VisibleTurn::End,
            _ => VisibleTurn::Start,
        };
        let own = &v.players[observer];
        let mut hand = own.hand.clone();
        let mut drawn = None;
        if let Some((seat, tile, rinshan)) = held.filter(|h| h.0 == observer) {
            if v.deals_initial_fourteen(seat, rinshan) {
                hand.insert(tile)
                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
            } else {
                drawn = Some(tile);
            }
        }
        if let NextStep::Choose { window_id, .. } = self.next() {
            result.options = match self.options(window_id, observer) {
                Some(ChoiceOptions::Actions(a)) => LegalOptions::Actions(a.to_vec()),
                Some(ChoiceOptions::Responses(r)) => LegalOptions::Responses(r.to_vec()),
                None => LegalOptions::Idle,
            };
        }
        result.round = Some(VisibleRound {
            round_wind: v.round_wind,
            kyoku: round.kyoku,
            honba: round.honba,
            dealer: v.dealer,
            hand: Some(hand),
            partial: Vec::new(),
            drawn,
            furiten: Some(own.furiten),
            turn,
            players: SeatMap::from_fn(v.mode(), |seat| {
                let p = &v.players[seat];
                PublicPlayer {
                    concealed_count: p.hand.len() + usize::from(held.is_some_and(|h| h.0 == seat)),
                    melds: p.melds.clone(),
                    discards: p.discards.clone(),
                    kita: p.kita.clone(),
                    riichi: p.riichi,
                }
            }),
            dora_indicators: (0..usize::from(v.revealed_indicator_count))
                .filter_map(|i| v.wall.dora_indicator(i))
                .collect(),
            live_remaining: v.wall.live_remaining(),
            rinshan_remaining: v.wall.rinshan_remaining(),
        });
        Ok(result)
    }
}

impl EventTracker {
    /// A seat-scoped tracker cannot be used to query another player's private state.
    pub fn view_for(&self, observer: Seat) -> Result<PlayerView, TrackerError> {
        if !self.config().mode.contains_seat(observer)
            || self.observer().is_some_and(|s| s != observer)
        {
            return Err(TrackerError::InvalidSeat(observer));
        }
        let mut result = PlayerView {
            observer,
            config: self.config().clone(),
            points: Some(*self.points()),
            riichi_sticks: self.riichi_sticks(),
            round: None,
            options: LegalOptions::Idle,
        };
        let Some(r) = self.round() else {
            return Ok(result);
        };
        let p = &r.players[observer];
        let mut hand = p.hand.clone();
        let mut drawn = None;
        if r.missing_payment {
            result.points = None;
        }
        // Keep the settled board available through round() for inspection.
        // Player views only retain it until the explicit end marker.
        if matches!(r.turn, TrackedTurn::Ended) {
            return Ok(result);
        }
        let turn = if r.settlement_started {
            VisibleTurn::End
        } else {
            match r.turn {
                TrackedTurn::Start => VisibleTurn::Start,
                TrackedTurn::AfterDraw {
                    seat,
                    drawn_tile,
                    rinshan,
                } => {
                    if seat == observer {
                        drawn = drawn_tile;
                        if hand.is_some() && self.deals_initial_fourteen(r, seat, rinshan) {
                            if let (Some(h), Some(t)) = (&mut hand, drawn.take()) {
                                h.insert(t)
                                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                            }
                        }
                    }
                    VisibleTurn::Action(seat)
                }
                TrackedTurn::AfterCall { seat, .. } => VisibleTurn::Action(seat),
                TrackedTurn::OfferedDiscard {
                    seat,
                    discard_index,
                    pending_riichi,
                    ..
                } => VisibleTurn::Discard {
                    seat,
                    index: discard_index,
                    pending_riichi,
                },
                TrackedTurn::OfferedKan { seat, proposal, .. } => {
                    VisibleTurn::Kan { seat, proposal }
                }
                TrackedTurn::OfferedKita { seat, tile, .. } => VisibleTurn::Kita { seat, tile },
                TrackedTurn::Ended => VisibleTurn::End,
            }
        };
        if matches!(r.turn,TrackedTurn::OfferedKan{seat,committed:false,..}|TrackedTurn::OfferedKita{seat,committed:false,..} if seat==observer)
        {
            drawn = r.pending_draw;
        }
        result.options = if turn == VisibleTurn::End {
            LegalOptions::Idle
        } else if turn == VisibleTurn::Action(observer) {
            self.legal_actions(observer)
                .map_or(LegalOptions::Unknown, LegalOptions::Actions)
        } else {
            match self.response_status(observer) {
                TrackedResponse::Pending(r) => LegalOptions::Responses(r),
                TrackedResponse::Unknown => LegalOptions::Unknown,
                _ => LegalOptions::Idle,
            }
        };
        result.round = Some(VisibleRound {
            round_wind: r.round_wind,
            kyoku: r.kyoku,
            honba: r.honba,
            dealer: r.dealer,
            partial: p.partial.clone(),
            drawn,
            furiten: hand.as_ref().map(|_| p.furiten),
            hand,
            turn,
            players: SeatMap::from_fn(self.config().mode, |seat| {
                let p = &r.players[seat];
                PublicPlayer {
                    concealed_count: p.concealed_count,
                    melds: p.melds.clone(),
                    discards: p.discards.clone(),
                    kita: p.kita.clone(),
                    riichi: p.riichi,
                }
            }),
            dora_indicators: r.dora_indicators.clone(),
            live_remaining: r.live_remaining,
            rinshan_remaining: r.rinshan_remaining,
        });
        Ok(result)
    }
}
