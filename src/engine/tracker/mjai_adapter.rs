//! Translate MJAI tile names, hidden draws and combined kan/kita declarations.
use super::apply::RoundStart;
use super::*;
use crate::core::Action;
use crate::core::{Discard, DiscardKind, Meld, Suit};
use crate::engine::DiscardRef;
use crate::mjai::{self, Event};

impl EventTracker {
    // Native feeds carry explicit FuritenChanged events. Only MJAI needs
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
        let updates = SeatMap::from_fn(self.mode(), |seat| {
            self.seat_response(round, seat, offer)
                .map(|e| e.facts)
                .unwrap_or_default()
        });
        if let Some(round) = self.round.as_mut() {
            for &seat in updates.seats() {
                let facts = updates[seat];
                let p = &mut round.players[seat];
                p.furiten.missed_response(facts, p.riichi);
            }
        }
    }

    fn mjai_riichi_before_replacement(&self) -> Option<SeatMap<RiichiState>> {
        self.round
            .as_ref()
            .map(|round| SeatMap::from_fn(self.mode(), |seat| round.players[seat].riichi))
    }

    /// Applies an external MJAI event (supports both 4-player and 3-player `kita`,
    /// and both omniscient replays and single-seat streams with `?` hidden tiles).
    #[cfg_attr(docsrs, doc(cfg(feature = "mjai")))]
    pub fn apply_mjai_event(&mut self, event: &Event) -> Result<(), TrackerError> {
        self.track_event(|tracker| tracker.consume_mjai_event(event))
    }

    fn consume_mjai_event(&mut self, event: &Event) -> Result<(), TrackerError> {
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
                let mut pool = TileCopyPool::new(mode.tile_set(), self.config.agari.aka_dora);
                let (dora_kind, dora_red) = mjai::parse_tile(dora_marker)
                    .ok_or_else(|| TrackerError::InvalidTile(dora_marker.clone()))?;
                let initial_dora = pool.allocate(dora_kind, dora_red)?;

                let points = SeatMap::try_from(scores.clone())
                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                let mut hands = SeatMap::from_fn(mode, |_| (None, 0));
                let dealer_has_fourteen = tehais[dealer.index()].len() == 14;
                let mut dealer_opening_tile = None;
                for &seat in mode.seats() {
                    let raw = &tehais[seat.index()];
                    let hidden = raw.iter().any(|t| mjai::is_hidden_tile(t))
                        || self.observer.is_some_and(|obs| obs != seat);
                    if hidden {
                        hands[seat] = (None, raw.len());
                    } else {
                        let mut tiles = Vec::with_capacity(raw.len());
                        for name in raw {
                            let (kind, red) = mjai::parse_tile(name)
                                .ok_or_else(|| TrackerError::InvalidTile(name.clone()))?;
                            tiles.push(pool.allocate(kind, red)?);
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
                    round_wind,
                    kyoku: *kyoku,
                    honba: *honba,
                    dealer: Some(dealer),
                    points,
                    riichi_sticks: RiichiSticks::new(*kyotaku),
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
                })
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
                let tile =
                    if mjai::is_hidden_tile(pai) || self.observer.is_some_and(|obs| obs != seat) {
                        None
                    } else {
                        let (kind, red) = mjai::parse_tile(pai)
                            .ok_or_else(|| TrackerError::InvalidTile(pai.clone()))?;
                        Some(self.tile_pool.allocate(kind, red)?)
                    };
                self.record_missed_responses_if_any();
                self.apply_tile_drawn(seat, tile, rinshan)
            }
            Event::Reach { actor } => {
                let seat = seat_of(*actor)?;
                let round = self.round.as_ref().ok_or(TrackerError::NoActiveRound)?;
                let declaration = round.players[seat].discards.as_slice().len();
                self.apply_riichi_declared(seat, declaration)
            }
            Event::Dahai {
                actor,
                pai,
                tsumogiri,
            } => {
                let seat = seat_of(*actor)?;
                let (kind, red) =
                    mjai::parse_tile(pai).ok_or_else(|| TrackerError::InvalidTile(pai.clone()))?;
                let aka = self.config.agari.aka_dora;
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
                        let drawn_matches =
                            drawn.filter(|&d| d.tile_type() == kind && aka.is_aka(d) == red);
                        let hand_exact = hand
                            .tiles()
                            .iter()
                            .copied()
                            .find(|&t| t.tile_type() == kind && aka.is_aka(t) == red);
                        // 兼容外部 4 赤/异规牌谱在默认 3 赤配置下同种牌的副本回退。
                        let drawn_kind = drawn.filter(|&d| d.tile_type() == kind);
                        let hand_kind = hand
                            .tiles()
                            .iter()
                            .copied()
                            .find(|&t| t.tile_type() == kind);
                        let chosen = match *tsumogiri {
                            Some(true) => drawn_matches.or(drawn_kind).or(hand_exact).or(hand_kind),
                            Some(false) => {
                                hand_exact.or(hand_kind).or(drawn_matches).or(drawn_kind)
                            }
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
                self.record_missed_tsumo(seat);
                self.apply_tile_discarded(
                    seat,
                    discard_index,
                    &Discard {
                        tile,
                        kind: discard_kind,
                        called_by: None,
                    },
                )?;
                // MJAI has no explicit IppatsuEnded event.
                self.apply_ippatsu_ended(seat)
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
                actor,
                target,
                consumed,
                ..
            } => {
                let seat = seat_of(*actor)?;
                let from = seat_of(*target)?;
                self.apply_mjai_open_call(seat, from, consumed, OpenCallKind::Chi)
            }
            Event::Pon {
                actor,
                target,
                consumed,
                ..
            } => {
                let seat = seat_of(*actor)?;
                let from = seat_of(*target)?;
                self.apply_mjai_open_call(seat, from, consumed, OpenCallKind::Pon)
            }
            Event::Daiminkan {
                actor,
                target,
                consumed,
                ..
            } => {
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
                self.record_missed_tsumo(seat);
                self.apply_kan_declared(seat, TrackedKan::Ankan { tiles })?;
                let riichi = self.mjai_riichi_before_replacement();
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
                                "kakan `{pai}` has no matching pon for {seat:?}"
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
                let riichi = self.mjai_riichi_before_replacement();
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
            Event::Kita { actor, pai } => {
                let seat = seat_of(*actor)?;
                let tile = self.resolve_mjai_own_tiles(seat, std::slice::from_ref(pai))?[0];
                self.record_missed_tsumo(seat);
                self.apply_kita_declared(seat, tile)?;
                let riichi = self.mjai_riichi_before_replacement();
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

    fn apply_mjai_open_call(
        &mut self,
        seat: Seat,
        from: Seat,
        consumed: &[String],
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
