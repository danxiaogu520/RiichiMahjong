use super::*;
use crate::algorithm::{try_shanten, TileCounts, TileMask};
use crate::core::Action;
use crate::engine::legality::{
    deduplicate_actions, deduplicate_responses, discard_abort, is_tenpai, legal_call_actions,
    legal_draw_actions, legal_seat_responses, retained_waits, Indicators, LegalityTable, Offer,
    OfferKind, ResponseEvaluation, SeatHandView,
};

impl EventTracker {
    pub(super) fn legality_table<'a>(&'a self, round: &'a TrackedRound) -> LegalityTable<'a> {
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
            indicators: Indicators::Visible(&round.dora_indicators),
        }
    }

    pub(super) fn seat_view(player: &TrackedPlayer) -> Option<SeatHandView<'_>> {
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
    /// or `None` if the hand is hidden or its size or tiles are invalid for this mode.
    pub fn shanten(&self, seat: Seat) -> Option<i8> {
        let round = self.round.as_ref()?;
        let player = round.players.get(seat)?;
        let hand = player.hand.as_ref()?;
        let mut counts = TileCounts::from_hand(hand)?;
        if let TrackedTurn::AfterDraw {
            seat: actor,
            drawn_tile: Some(drawn),
            ..
        } = round.turn
        {
            if actor == seat {
                counts.add(drawn.tile_type())?;
            }
        }
        try_shanten(&counts, self.mode().tile_set())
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
        self.round.as_ref()?;
        Some(self.tile_pool.visible.counts())
    }

    /// Returns the number of copies of `kind` not yet visible (`0` for excluded `2m..=8m` in 3-player mode).
    pub fn remaining_invisible(&self, kind: TileType) -> Option<u8> {
        if !self.mode().tile_set().contains_type(kind) {
            return Some(0);
        }
        self.round.as_ref()?;
        Some(4 - self.tile_pool.visible.count(kind))
    }

    /// Computes all legal [`Action`]s for `seat` on its action turn without a wall,
    /// or `None` if it is not `seat`'s turn or its hand is hidden.
    pub fn legal_actions(&self, seat: Seat) -> Option<Vec<Action>> {
        let round = self.round.as_ref()?;
        let player = round.players.get(seat)?;
        let view = Self::seat_view(player)?;
        match &round.turn {
            TrackedTurn::AfterDraw {
                seat: actor,
                drawn_tile: Some(drawn),
                rinshan,
            } if *actor == seat => {
                let table = self.legality_table(round);
                Some(legal_draw_actions(&table, seat, &view, *drawn, *rinshan))
            }
            TrackedTurn::AfterCall {
                seat: actor,
                forbidden,
            } if *actor == seat => Some(legal_call_actions(view.hand, forbidden)),
            _ => None,
        }
    }

    /// Returns semantically deduplicated legal actions for `seat`.
    pub fn deduplicated_legal_actions(&self, seat: Seat) -> Option<Vec<Action>> {
        let actions = self.legal_actions(seat)?;
        let round = self.round.as_ref()?;
        let drawn = match round.turn {
            TrackedTurn::AfterDraw {
                seat: actor,
                drawn_tile,
                rinshan,
            } if actor == seat && !self.deals_initial_fourteen(round, seat, rinshan) => drawn_tile,
            _ => None,
        };
        Some(deduplicate_actions(
            &actions,
            drawn,
            self.config.agari.aka_dora,
        ))
    }

    pub(crate) fn deals_initial_fourteen(
        &self,
        round: &TrackedRound,
        seat: Seat,
        rinshan: bool,
    ) -> bool {
        self.config.agari.dealer_opening.deals_fourteen()
            && seat == round.dealer
            && !rinshan
            && round.opening_uninterrupted
            && round.players[seat].discards.as_slice().is_empty()
    }

    /// Rule-level options, independent of previously submitted responses.
    /// Use [`Self::response_status`] to check whether the seat can still submit.
    pub fn legal_responses(&self, seat: Seat) -> Option<Vec<Response>> {
        self.response_options(seat)
            .filter(|options| !options.is_empty())
    }

    // An empty vector is a known negative, distinct from a hidden hand.
    pub(crate) fn response_options(&self, seat: Seat) -> Option<Vec<Response>> {
        let round = self.round.as_ref()?;
        Some(self.seat_response(round, seat, self.offer(round)?)?.options)
    }

    /// Includes observed locks. Observed streams do not report private locks.
    pub fn response_status(&self, seat: Seat) -> TrackedResponse {
        let Some(round) = &self.round else {
            return TrackedResponse::NotApplicable;
        };
        let Some(offer) = self.offer(round) else {
            return TrackedResponse::NotApplicable;
        };
        if seat == offer.seat || !self.mode().contains_seat(seat) {
            return TrackedResponse::NotApplicable;
        }
        if round.submitted[seat] {
            return TrackedResponse::NotApplicable;
        }
        if let Some((window_id, response)) = &round.locks[seat] {
            return TrackedResponse::Locked {
                window_id: *window_id,
                response: response.clone(),
            };
        }
        match self.seat_response(round, seat, offer) {
            None => TrackedResponse::Unknown,
            Some(e) if e.options.is_empty() => TrackedResponse::Ineligible,
            Some(e) => TrackedResponse::Pending(e.options),
        }
    }

    pub(super) fn seat_response(
        &self,
        round: &TrackedRound,
        seat: Seat,
        offer: Offer,
    ) -> Option<ResponseEvaluation> {
        let view = Self::response_view(round, seat, offer)?;
        Some(legal_seat_responses(
            &self.legality_table(round),
            seat,
            &view,
            offer,
        ))
    }

    pub(super) fn response_view(
        round: &TrackedRound,
        seat: Seat,
        offer: Offer,
    ) -> Option<SeatHandView<'_>> {
        if seat == offer.seat {
            return None;
        }
        let mut view = Self::seat_view(round.players.get(seat)?)?;
        if let Some(states) = &round.pre_commit_riichi {
            view.riichi = states[seat];
        }
        Some(view)
    }

    pub(super) fn offer(&self, round: &TrackedRound) -> Option<Offer> {
        Some(match round.turn {
            TrackedTurn::OfferedDiscard {
                seat,
                tile,
                from_rinshan,
                ..
            } => Offer {
                seat,
                tile,
                kind: OfferKind::Discard {
                    abort: discard_abort(
                        &self.config,
                        from_rinshan,
                        round
                            .players
                            .values()
                            .map(|p| (&p.discards, &p.melds, &p.kita)),
                    ),
                },
            },
            TrackedTurn::OfferedKan { seat, proposal, .. } => Offer {
                seat,
                tile: proposal.offered_tile(),
                kind: match proposal {
                    TrackedKan::Ankan { tiles } => OfferKind::Ankan(tiles),
                    TrackedKan::Kakan { .. } => OfferKind::Kakan,
                },
            },
            TrackedTurn::OfferedKita { seat, tile, .. } => Offer {
                seat,
                tile,
                kind: OfferKind::Kita,
            },
            _ => return None,
        })
    }

    /// Returns semantically deduplicated legal responses for `seat`.
    pub fn deduplicated_legal_responses(&self, seat: Seat) -> Option<Vec<Response>> {
        let responses = self.legal_responses(seat)?;
        Some(deduplicate_responses(
            &responses,
            self.config.agari.aka_dora,
        ))
    }
}
