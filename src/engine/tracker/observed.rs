//! Apply typed, possibly incomplete observations without a wall.
use super::apply::RoundStart;
use super::*;
use crate::algorithm::TileCounts;
use crate::core::Action;
use crate::core::{Discard, DiscardKind, Meld, Suit};
use crate::engine::legality::{call_discards, draw_discards, response_facts};
use crate::engine::DiscardRef;
use crate::record::{Event, TileFace};

impl EventTracker {
    // Ordinary discards need no scoring, kan or riichi analysis. Share
    // both discard iterators with the engine, including kuikae restrictions.
    pub(crate) fn matches_discard(
        &self,
        seat: Seat,
        declare: bool,
        matches: impl Fn(Tile) -> bool,
    ) -> Option<bool> {
        if declare {
            return Some(
                self.legal_actions(seat)?
                    .iter()
                    .any(|a| matches!(a, Action::Riichi(t) if matches(*t))),
            );
        }
        let round = self.round.as_ref()?;
        let view = Self::seat_view(round.players.get(seat)?)?;
        match &round.turn {
            TrackedTurn::AfterDraw {
                seat: actor,
                drawn_tile: Some(drawn),
                ..
            } if *actor == seat => {
                Some(draw_discards(view.hand, *drawn, view.riichi.is_active()).any(matches))
            }
            TrackedTurn::AfterCall {
                seat: actor,
                forbidden,
            } if *actor == seat => Some(call_discards(view.hand, forbidden).any(matches)),
            _ => None,
        }
    }

    /// Native changes may report a pass before the next draw or call makes
    /// that pass observable. Do not let a reported flag authorize a later win.
    pub(crate) fn check_observed_furiten(
        &self,
        seat: Seat,
        reported: FuritenState,
        next: Option<&Event>,
    ) -> Option<bool> {
        let round = self.round.as_ref()?;
        let player = round.players.get(seat)?;
        player.hand.as_ref()?;
        let mut expected = player.furiten;
        if reported == expected {
            return Some(true);
        }
        if matches!(
            next,
            Some(
                Event::Draw { .. }
                    | Event::Chi { .. }
                    | Event::Pon { .. }
                    | Event::OpenKan { .. }
                    | Event::DrawnRound { .. }
            )
        ) {
            if let Some(response) = self
                .offer(round)
                .and_then(|offer| self.seat_response(round, seat, offer))
            {
                expected.missed_response(response.facts, player.riichi);
            }
        } else if matches!(next,Some(Event::AddedKan{seat:s,..}|Event::ConcealedKan{seat:s,..}|Event::Kita{seat:s,..}) if *s==seat)
            && player.riichi.is_active()
            && self
                .legal_actions(seat)
                .is_some_and(|actions| actions.contains(&Action::Tsumo))
        {
            expected.riichi = true;
        }
        Some(reported == expected)
    }

    // Native feeds carry explicit FuritenChanged events. Only Observed play needs
    // to infer a passed win from the following action or draw.
    fn record_missed_tsumo(&mut self, seat: Seat) {
        if self
            .round
            .as_ref()
            .is_some_and(|r| r.players[seat].riichi.is_active())
            && self
                .legal_actions(seat)
                .is_some_and(|opts| opts.contains(&Action::Tsumo))
        {
            if let Some(round) = &mut self.round {
                round.players[seat].furiten.riichi = true;
            }
        }
    }

    fn record_missed_responses_if_any(&mut self) {
        let Some(round) = self.round.as_ref() else {
            return;
        };
        let Some(offer) = self.offer(round) else {
            return;
        };
        let table = self.legality_table(round);
        let updates = SeatMap::from_fn(self.mode(), |seat| {
            let view = Self::response_view(round, seat, offer)?;
            let counts = TileCounts::from_hand(view.hand)?;
            Some(response_facts(&table, seat, &view, offer, &counts))
        });
        if let Some(round) = self.round.as_mut() {
            for (seat, &facts) in updates.iter() {
                let Some(facts) = facts else { continue };
                let p = &mut round.players[seat];
                p.furiten.missed_response(facts, p.riichi);
            }
        }
    }

    fn observed_riichi_before_replacement(&self) -> Option<SeatMap<RiichiState>> {
        self.round
            .as_ref()
            .map(|round| SeatMap::from_fn(self.mode(), |seat| round.players[seat].riichi))
    }

    /// Applies one recorded fact. Physical copies in the tracker are local handles only.
    pub fn apply_observation(&mut self, event: &Event) -> Result<(), TrackerError> {
        let apply = |tracker: &mut Self| tracker.consume_observation(event);
        match event {
            Event::Draw { .. } => self.track_draw(apply),
            Event::Discard { seat, .. } => self.track_discard(*seat, apply),
            _ => self.track_event(apply),
        }
    }

    /// Consume the tracker so a failed prefix cannot expose partially applied state.
    /// Streaming callers still need the per-event rollback in apply_observation.
    pub(crate) fn replay_prefix(mut self, events: &[Event]) -> Result<Self, TrackerError> {
        for event in events {
            self.consume_observation(event)?;
        }
        Ok(self)
    }

    /// For an owned replay or audit only. Drop the tracker on any error.
    pub(crate) fn consume_observation(&mut self, event: &Event) -> Result<(), TrackerError> {
        let mode = self.mode();
        let seat_of = |seat: Seat| {
            if mode.contains_seat(seat) {
                Ok(seat)
            } else {
                Err(TrackerError::InvalidSeat(seat))
            }
        };
        match event {
            Event::FuritenChanged { seat, furiten } => {
                self.apply_furiten_changed(seat_of(*seat)?, *furiten)
            }
            Event::ResponseSubmitted { seat } => {
                let seat = seat_of(*seat)?;
                if self.observer.is_none_or(|s| s == seat) {
                    self.round
                        .as_mut()
                        .ok_or(TrackerError::NoActiveRound)?
                        .submitted[seat] = true;
                }
                Ok(())
            }
            Event::GameEnded => {
                if let Some(round) = &mut self.round {
                    round.turn = TrackedTurn::Ended;
                }
                Ok(())
            }
            Event::RoundStarted {
                round_wind,
                kyoku,
                honba,
                riichi_sticks,
                dealer,
                points,
                hands: tehais,
                indicator,
            } => {
                if points.mode() != mode
                    || tehais.mode() != mode
                    || round_wind.suit() != Suit::Wind
                    || *kyoku == 0
                    || usize::from(*kyoku) > mode.player_count()
                {
                    return Err(TrackerError::InconsistentState(
                        "invalid round header".into(),
                    ));
                }
                let dealer = seat_of(*dealer)?;
                let mut pool = TileCopyPool::new(mode.tile_set(), self.config.agari.aka_dora);
                let initial_dora = pool.resolve(indicator)?;
                let mut hands = SeatMap::from_fn(mode, |_| (None, 0));
                let mut partial = SeatMap::from_fn(mode, |_| Vec::new());
                let dealer_has_fourteen = tehais[dealer].len() == 14;
                let mut dealer_opening_tile = None;
                for &seat in mode.seats() {
                    let raw = &tehais[seat];
                    if raw.is_empty() {
                        // Omitted hands still occupy their opening deal in the wall.
                        hands[seat] = (None, 13);
                    } else if self.observer.is_some_and(|obs| obs != seat) {
                        hands[seat] = (None, raw.len());
                    } else if raw.iter().any(Option::is_none) {
                        for (i, face) in raw.iter().enumerate() {
                            if let Some(face) = face {
                                let tile = pool.resolve(face)?;
                                if seat == dealer && dealer_has_fourteen && i == 13 {
                                    dealer_opening_tile = Some(tile);
                                } else {
                                    partial[seat].push(tile);
                                }
                            }
                        }
                        hands[seat] = (None, raw.len());
                    } else {
                        let mut tiles = Vec::with_capacity(raw.len());
                        for face in raw.iter().flatten() {
                            tiles.push(pool.resolve(face)?);
                        }
                        if seat == dealer && dealer_has_fourteen {
                            dealer_opening_tile = tiles.pop();
                        }
                        let hand = Hand::new(tiles)
                            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                        hands[seat] = (Some(hand), raw.len());
                    }
                }
                self.start_round(RoundStart {
                    round_wind: *round_wind,
                    kyoku: *kyoku,
                    honba: *honba,
                    dealer: Some(dealer),
                    points: *points,
                    riichi_sticks: RiichiSticks::new(*riichi_sticks),
                    hands,
                    initial_dora_indicator: initial_dora,
                    turn: if dealer_has_fourteen {
                        TrackedTurn::AfterDraw {
                            seat: dealer,
                            drawn_tile: dealer_opening_tile,
                            rinshan: false,
                        }
                    } else {
                        TrackedTurn::Start
                    },
                })?;
                self.tile_pool = pool;
                let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
                for &seat in mode.seats() {
                    round.players[seat].partial = std::mem::take(&mut partial[seat]);
                }
                Ok(())
            }
            Event::Dora { indicator } => {
                let tile = self.tile_pool.resolve(indicator)?;
                self.apply_dora_revealed(tile)
            }
            Event::Draw { seat: actor, tile } => {
                let seat = seat_of(*actor)?;
                let rinshan = self
                    .round
                    .as_ref()
                    .ok_or(TrackerError::NoActiveRound)?
                    .pending_rinshan_seat
                    == Some(seat);
                let tile = tile
                    .filter(|_| self.observer.is_none_or(|obs| obs == seat))
                    .map(|t| self.tile_pool.resolve(&t))
                    .transpose()?;
                self.record_missed_responses_if_any();
                self.apply_tile_drawn(seat, tile, rinshan)
            }
            Event::RiichiDeclared { seat: actor } => {
                let seat = seat_of(*actor)?;
                let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                let declaration = round.players[seat].discards.as_slice().len();
                self.apply_riichi_declared(seat, declaration)
            }
            Event::Discard {
                seat: actor,
                tile: pai,
                tsumogiri,
            } => {
                let seat = seat_of(*actor)?;
                let (kind, red) = (pai.kind, pai.red);
                let aka = self.config.agari.aka_dora;
                // An unseen draw followed by a hand discard leaves a partial hand.
                let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
                if matches!(round.turn,TrackedTurn::AfterDraw{seat:s,drawn_tile:None,..} if s==seat)
                {
                    if let Some(hand) = round.players[seat].hand.take() {
                        round.players[seat].partial = hand.tiles().to_vec();
                    }
                }
                let (tile, discard_kind, discard_index) = {
                    let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                    let player = &round.players[seat];
                    let discard_index = player.discards.as_slice().len();
                    let (drawn, dealt) = match round.turn {
                        TrackedTurn::AfterDraw {
                            seat: a,
                            drawn_tile,
                            rinshan,
                        } if a == seat => (
                            drawn_tile,
                            self.deals_initial_fourteen(round, seat, rinshan),
                        ),
                        _ => (None, false),
                    };
                    if let Some(hand) = &player.hand {
                        let identity = |t: Tile| pai.copy.is_none_or(|c| t.copy_index() == c);
                        let drawn_matches = drawn.filter(|&d| {
                            identity(d) && d.tile_type() == kind && aka.is_aka(d) == red
                        });
                        let hand_exact = || {
                            hand.tiles().iter().copied().find(|&t| {
                                identity(t) && t.tile_type() == kind && aka.is_aka(t) == red
                            })
                        };
                        // 兼容外部 4 赤/异规牌谱在默认 3 赤配置下同种牌的副本回退。
                        let drawn_kind = drawn.filter(|&d| identity(d) && d.tile_type() == kind);
                        let hand_kind = || {
                            hand.tiles()
                                .iter()
                                .copied()
                                .find(|&t| identity(t) && t.tile_type() == kind)
                        };
                        let chosen = match *tsumogiri {
                            Some(true) => drawn_matches
                                .or(drawn_kind)
                                .or_else(hand_exact)
                                .or_else(hand_kind),
                            Some(false) => hand_exact()
                                .or_else(hand_kind)
                                .or(drawn_matches)
                                .or(drawn_kind),
                            None => drawn_matches
                                .or_else(hand_exact)
                                .or(drawn_kind)
                                .or_else(hand_kind),
                        }
                        .ok_or_else(|| {
                            TrackerError::InconsistentState(format!(
                                "seat {seat:?} discarded `{pai:?}` not held in hand"
                            ))
                        })?;
                        let dk = if drawn == Some(chosen) && !dealt {
                            DiscardKind::Tsumogiri
                        } else {
                            DiscardKind::Tedashi
                        };
                        (chosen, dk, discard_index)
                    } else {
                        let partial = &mut self
                            .round
                            .as_mut()
                            .ok_or(TrackerError::NoActiveRound)?
                            .players[seat]
                            .partial;
                        let matches = |t: Tile| {
                            pai.copy.is_none_or(|c| t.copy_index() == c)
                                && t.tile_type() == kind
                                && aka.is_aka(t) == red
                        };
                        let known = partial.iter().position(|&t| matches(t));
                        let chosen = if let Some(t) =
                            drawn.filter(|&t| matches(t) && *tsumogiri != Some(false))
                        {
                            t
                        } else if let Some(pos) = known.filter(|_| *tsumogiri != Some(true)) {
                            partial.remove(pos)
                        } else {
                            self.tile_pool.resolve(pai)?
                        };
                        if let Some(t) = drawn.filter(|&t| t != chosen) {
                            partial.push(t);
                        }
                        let dk = match tsumogiri {
                            Some(true) if !dealt => DiscardKind::Tsumogiri,
                            None => DiscardKind::Unknown,
                            _ => DiscardKind::Tedashi,
                        };
                        (chosen, dk, discard_index)
                    }
                };
                self.record_missed_tsumo(seat);
                self.apply_tile_discarded(
                    seat,
                    discard_index,
                    &Discard {
                        tile,
                        kind: if tsumogiri.is_none() {
                            DiscardKind::Unknown
                        } else {
                            discard_kind
                        },
                        called_by: None,
                    },
                    true,
                )
            }
            Event::RiichiEstablished { seat: actor } => {
                let seat = seat_of(*actor)?;
                let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                let (kind, declaration) = match round.turn {
                    TrackedTurn::OfferedDiscard {
                        seat: src,
                        discard_index,
                        pending_riichi,
                        ..
                    } if src == seat => {
                        (pending_riichi.unwrap_or(RiichiKind::Normal), discard_index)
                    }
                    _ => (
                        RiichiKind::Normal,
                        round.players[seat]
                            .discards
                            .as_slice()
                            .len()
                            .saturating_sub(1),
                    ),
                };
                self.apply_riichi_established(seat, kind, declaration)
            }
            Event::Chi {
                seat: actor,
                from: target,
                consumed,
                ..
            } => {
                let seat = seat_of(*actor)?;
                let from = seat_of(*target)?;
                self.apply_observed_open_call(seat, from, consumed, OpenCallKind::Chi)
            }
            Event::Pon {
                seat: actor,
                from: target,
                consumed,
                ..
            } => {
                let seat = seat_of(*actor)?;
                let from = seat_of(*target)?;
                self.apply_observed_open_call(seat, from, consumed, OpenCallKind::Pon)
            }
            Event::OpenKan {
                seat: actor,
                from: target,
                consumed,
                ..
            } => {
                let seat = seat_of(*actor)?;
                let from = seat_of(*target)?;
                self.apply_observed_open_call(seat, from, consumed, OpenCallKind::Minkan)
            }
            Event::ConcealedKan {
                seat: actor,
                consumed,
            } => {
                let seat = seat_of(*actor)?;
                let tiles = self.resolve_observed_own_tiles(seat, consumed)?;
                let tiles: [Tile; 4] = tiles.try_into().expect("four ankan tiles");
                let meld_index = self
                    .round
                    .as_ref()
                    .ok_or(TrackerError::NoActiveRound)?
                    .players[seat]
                    .melds
                    .len();
                self.record_missed_tsumo(seat);
                self.apply_kan_declared(seat, TrackedKan::Ankan { tiles })?;
                let riichi = self.observed_riichi_before_replacement();
                self.commit_own_kan(seat, meld_index, &Meld::Ankan { tiles })?;
                if let Some(round) = &mut self.round {
                    round.pre_commit_riichi = riichi;
                    round.turn = TrackedTurn::OfferedKan {
                        seat,
                        proposal: TrackedKan::Ankan { tiles },
                        committed: true,
                    };
                }
                Ok(())
            }
            Event::AddedKan {
                consumed: _,
                seat: actor,
                tile: pai,
            } => {
                let seat = seat_of(*actor)?;
                let added = self.resolve_observed_own_tiles(seat, std::slice::from_ref(pai))?[0];
                let (meld_index, pon_tiles, pon_called, from) = {
                    let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                    round.players[seat]
                        .melds
                        .as_slice()
                        .iter()
                        .enumerate()
                        .find_map(|(idx, meld)| match meld {
                            Meld::Pon {
                                tiles,
                                called,
                                from,
                            } if called.tile_type() == added.tile_type() => {
                                Some((idx, *tiles, *called, *from))
                            }
                            _ => None,
                        })
                        .ok_or_else(|| {
                            TrackerError::InconsistentState(format!(
                                "kakan `{pai:?}` has no matching pon for {seat:?}"
                            ))
                        })?
                };
                let proposal = TrackedKan::Kakan {
                    tile: added,
                    meld_index,
                    pon_tiles,
                    pon_called,
                };
                self.record_missed_tsumo(seat);
                self.apply_kan_declared(seat, proposal)?;
                let riichi = self.observed_riichi_before_replacement();
                self.commit_own_kan(
                    seat,
                    meld_index,
                    &Meld::Kakan {
                        tiles: pon_tiles,
                        called: pon_called,
                        added,
                        from,
                    },
                )?;
                if let Some(round) = &mut self.round {
                    round.pre_commit_riichi = riichi;
                    round.turn = TrackedTurn::OfferedKan {
                        seat,
                        proposal,
                        committed: true,
                    };
                }
                Ok(())
            }
            Event::Kita {
                seat: actor,
                tile: pai,
            } => {
                let seat = seat_of(*actor)?;
                let tile = self.resolve_observed_own_tiles(seat, std::slice::from_ref(pai))?[0];
                self.record_missed_tsumo(seat);
                self.apply_kita_declared(seat, tile)?;
                let riichi = self.observed_riichi_before_replacement();
                self.commit_kita(seat, tile)?;
                if let Some(round) = &mut self.round {
                    round.pre_commit_riichi = riichi;
                    round.turn = TrackedTurn::OfferedKita {
                        seat,
                        tile,
                        committed: true,
                    };
                }
                Ok(())
            }
            Event::Win { deltas, .. } | Event::DrawnRound { deltas, .. } => {
                let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
                if let Some(d) = deltas {
                    if d.mode() != mode {
                        return Err(TrackerError::InconsistentState(
                            "settlement seat count mismatch".into(),
                        ));
                    }
                    let mut points = self.points;
                    for &seat in mode.seats() {
                        points[seat] = points[seat].checked_add(d[seat]).ok_or_else(|| {
                            TrackerError::InconsistentState("point overflow".into())
                        })?;
                    }
                    self.points = points;
                } else {
                    round.missing_payment = true;
                }
                if matches!(event, Event::Win { .. }) {
                    self.riichi_sticks = RiichiSticks::ZERO;
                }
                round.settlement_started = true;
                Ok(())
            }
            Event::RoundEnded => {
                if let Some(round) = &mut self.round {
                    round.turn = TrackedTurn::Ended;
                }
                Ok(())
            }
        }
    }

    fn resolve_observed_own_tiles(
        &mut self,
        seat: Seat,
        names: &[TileFace],
    ) -> Result<Vec<Tile>, TrackerError> {
        let aka = self.config.agari.aka_dora;
        let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
        let player = &round.players[seat];
        if let Some(hand) = &player.hand {
            let mut pool: Vec<Tile> = hand.tiles().to_vec();
            if let TrackedTurn::AfterDraw {
                seat: a,
                drawn_tile: Some(d),
                ..
            } = round.turn
            {
                if a == seat {
                    pool.push(d);
                }
            }
            let mut resolved = Vec::with_capacity(names.len());
            for name in names {
                let (kind, red) = (name.kind, name.red);
                let pos = pool
                    .iter()
                    .position(|&t| {
                        name.copy.is_none_or(|c| t.copy_index() == c)
                            && t.tile_type() == kind
                            && aka.is_aka(t) == red
                    })
                    .or_else(|| {
                        pool.iter().position(|&t| {
                            name.copy.is_none_or(|c| t.copy_index() == c) && t.tile_type() == kind
                        })
                    })
                    .ok_or_else(|| {
                        TrackerError::InconsistentState(format!(
                            "seat {seat:?} does not hold `{name:?}`"
                        ))
                    })?;
                resolved.push(pool.remove(pos));
            }
            Ok(resolved)
        } else {
            let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
            let partial = &mut round.players[seat].partial;
            if let TrackedTurn::AfterDraw {
                seat: actor,
                drawn_tile: Some(t),
                ..
            } = round.turn
            {
                if actor == seat {
                    partial.push(t);
                }
            }
            let mut resolved = Vec::with_capacity(names.len());
            for name in names {
                let (kind, red) = (name.kind, name.red);
                let t = if let Some(i) = partial.iter().position(|t| {
                    name.copy.is_none_or(|c| t.copy_index() == c)
                        && t.tile_type() == kind
                        && aka.is_aka(*t) == red
                }) {
                    partial.remove(i)
                } else {
                    self.tile_pool.resolve(name)?
                };
                resolved.push(t);
            }
            Ok(resolved)
        }
    }

    fn apply_observed_open_call(
        &mut self,
        seat: Seat,
        from: Seat,
        consumed: &[TileFace],
        kind: OpenCallKind,
    ) -> Result<(), TrackerError> {
        let (called_discard, called_tile, meld_index) = {
            let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
            let TrackedTurn::OfferedDiscard {
                seat: src,
                discard_index,
                tile,
                ..
            } = round.turn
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
                DiscardRef {
                    seat: src,
                    discard_index,
                },
                tile,
                round.players[seat].melds.len(),
            )
        };
        let spent = self.resolve_observed_own_tiles(seat, consumed)?;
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
        meld.validate()
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        self.record_missed_responses_if_any();
        self.apply_call_established(seat, meld_index, &meld, called_discard)
    }
}

enum OpenCallKind {
    Chi,
    Pon,
    Minkan,
}
