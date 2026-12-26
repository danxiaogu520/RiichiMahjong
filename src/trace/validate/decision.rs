use crate::core::{SeatMap, Suit};
use crate::rules::{GameConfig, RonClaims};

use super::{
    AbortReason, Action, Check, Choice, EndReason, GameChange, GameMessage, KanProposal, Meld,
    Response, Seat, Table, Turn,
};

/// These changes map directly to an external input; all other changes are produced automatically by that step.
fn needs_input(change: &GameChange) -> bool {
    matches!(
        change,
        GameChange::RoundStarted { .. }
            | GameChange::TileDiscarded { .. }
            | GameChange::RiichiDeclared { .. }
            | GameChange::KanDeclared { .. }
            | GameChange::KitaDeclared { .. }
            | GameChange::ResponseLocked { .. }
            | GameChange::RoundEnded {
                reason: EndReason::Tsumo { .. }
                    | EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { .. }),
                ..
            }
    )
}

pub(super) fn check_input(message: &GameMessage, changes: &[GameChange]) -> Check<()> {
    let mut effects = changes.iter().filter(|change| needs_input(change));
    let first = effects.next();
    let matches = match message {
        GameMessage::Wall { .. } => matches!(first, Some(GameChange::RoundStarted { .. })),
        GameMessage::Choose {
            window_id,
            seat,
            choice: Choice::Response(response),
        } => {
            matches!(first, Some(GameChange::ResponseLocked { window_id: id, seat: actor, response: used })
                if id == window_id && actor == seat && used == response)
        }
        GameMessage::Choose {
            seat,
            choice: Choice::Action(action),
            ..
        } => match action {
            Action::Discard(tile) => matches!(
                first,
                Some(GameChange::TileDiscarded { seat: actor, discard, .. })
                    if actor == seat && discard.tile == *tile
            ),
            Action::Riichi(tile) => {
                let Some(GameChange::RiichiDeclared {
                    seat: who,
                    declaration,
                }) = first
                else {
                    return Err("riichi action lacks its preceding riichi declaration");
                };
                who == seat
                    && matches!(
                        effects.next(),
                        Some(GameChange::TileDiscarded { seat: actor, discard_index, discard })
                            if actor == seat && discard_index == declaration && discard.tile == *tile
                    )
            }
            Action::Ankan(kind) => matches!(first, Some(GameChange::KanDeclared {
                seat: actor, proposal: KanProposal::Ankan { offered, .. },
            }) if actor == seat && offered.tile_type() == *kind),
            Action::Kakan { tile, meld_index } => matches!(first, Some(GameChange::KanDeclared {
                seat: actor, proposal: KanProposal::Kakan { tile: added, meld_index: index, .. },
            }) if actor == seat && added == tile && index == meld_index),
            Action::Kita(tile) => matches!(first, Some(GameChange::KitaDeclared {
                seat: actor, tile: declared,
            }) if actor == seat && declared == tile),
            Action::Tsumo => matches!(first, Some(GameChange::RoundEnded {
                reason: EndReason::Tsumo { winner }, ..
            }) if winner == seat),
            Action::KyuushuKyuuhai => matches!(first, Some(GameChange::RoundEnded {
                reason: EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { seat: who }), ..
            }) if who == seat),
        },
    };
    if matches && effects.next().is_none() {
        Ok(())
    } else {
        Err("batch contains a missing, different, or additional external decision")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Resolution {
    Continue,
    Call(Seat, Response),
    Ron(Vec<Seat>),
    Abort(AbortReason),
}

impl Table {
    pub(super) fn clear_offer(&mut self) {
        self.locked = SeatMap::from_fn(self.mode, |_| None);
        self.established_on_offer = false;
    }

    pub(super) fn require_discharged_declaration(&self) -> Check<()> {
        if self.declaration.is_some() {
            Err("discard window closed without establishing the pending riichi")
        } else {
            Ok(())
        }
    }

    pub(super) fn kan_count(&self) -> usize {
        self.melds
            .values()
            .flat_map(|melds| melds.as_slice())
            .filter(|m| m.is_kan())
            .count()
    }

    pub(super) fn require_kan_capacity(&self) -> Check<()> {
        if self.kan_count() >= 4
            || self.wall.live_remaining() == 0
            || self.wall.rinshan_remaining() == 0
        {
            Err("kan without replacement capacity")
        } else {
            Ok(())
        }
    }

    pub(super) fn require_kita_capacity(&self) -> Check<()> {
        if self.wall.live_remaining() == 0 || self.wall.rinshan_remaining() == 0 {
            Err("kita without replacement capacity")
        } else {
            Ok(())
        }
    }

    pub(super) fn lock(
        &mut self,
        seat: Seat,
        response: &Response,
        config: &GameConfig,
    ) -> Check<()> {
        if !self.mode.contains_seat(seat) {
            return Err("responder seat is inactive in this game mode");
        }
        let source = self.response_source().ok_or("response outside a window")?;
        if source == seat || self.locked[seat].is_some() {
            return Err("ineligible or already locked responder");
        }
        match response {
            Response::Pass => {}
            Response::Ron => {
                if matches!(
                    self.turn,
                    Turn::Kan {
                        proposal: KanProposal::Ankan { .. },
                        ..
                    }
                ) && !config.agari.kokushi_rob_ankan
                {
                    return Err("locked ron on a non-robbable ankan");
                }
                if matches!(self.turn, Turn::Kita { .. }) && !config.agari.kita {
                    return Err("locked ron on kita when kita is disabled");
                }
            }
            Response::Chi { .. } | Response::Pon { .. } | Response::Minkan { .. } => {
                let Turn::Offered(reference) = self.turn else {
                    return Err("call on a non-discard proposal");
                };
                if self.riichi[seat] || self.wall.live_remaining() == 0 {
                    return Err("locked open call after riichi or on the final discard");
                }
                let called = self.rivers[source].as_slice()[reference.discard_index].tile;
                let (meld, spent): (Meld, &[_]) = match response {
                    Response::Chi { tiles }
                        if self.mode.allows_chi() && seat == source.next_in(self.mode) =>
                    {
                        (
                            Meld::Chi {
                                tiles: *tiles,
                                called,
                                from: source,
                            },
                            tiles,
                        )
                    }
                    Response::Pon { tiles } => (
                        Meld::Pon {
                            tiles: *tiles,
                            called,
                            from: source,
                        },
                        tiles,
                    ),
                    Response::Minkan { tiles } => {
                        self.require_kan_capacity()?;
                        (
                            Meld::Minkan {
                                tiles: *tiles,
                                called,
                                from: source,
                            },
                            tiles,
                        )
                    }
                    _ => return Err("invalid call or chi direction"),
                };
                meld.validate()
                    .map_err(|_| "locked call has invalid physical tiles")?;
                if !spent.iter().all(|tile| self.hands[seat].contains(*tile)) {
                    return Err("locked call spends a tile not held by the responder");
                }
            }
        }
        self.locked[seat] = Some(response.to_owned());
        Ok(())
    }

    /// Resolves using only recorded locks and table facts; unanswered seats never receive synthetic `Pass` entries.
    pub(super) fn resolution(&self, config: &GameConfig) -> Check<Resolution> {
        let source = self
            .response_source()
            .ok_or("resolution without a response window")?;
        let ordered = self.mode.opponents_in_order(source);
        let claims: Vec<_> = ordered
            .into_iter()
            .filter(|&s| matches!(self.locked[s], Some(Response::Ron)))
            .collect();
        if !claims.is_empty() {
            if let [a, b, c] = claims.as_slice() {
                if config.play.abortive_draw.triple_ron {
                    return Ok(Resolution::Abort(AbortReason::TripleRon {
                        claimants: [*a, *b, *c],
                    }));
                }
            }
            return Ok(Resolution::Ron(match config.play.ron {
                RonClaims::HeadBump => vec![claims[0]],
                RonClaims::Multiple => claims,
            }));
        }
        let Turn::Offered(reference) = self.turn else {
            return Ok(Resolution::Continue);
        };
        let abort = &config.play.abortive_draw;
        let offered = self.rivers[source].as_slice()[reference.discard_index]
            .tile
            .tile_type();
        if abort.four_wind_discards
            && offered.suit() == Suit::Wind
            && self.melds.values().all(|m| m.is_empty())
            && self.kita.values().all(|k| k.is_empty())
            && self
                .rivers
                .values()
                .all(|r| matches!(r.as_slice(), [d] if d.tile.tile_type() == offered))
        {
            return Ok(Resolution::Abort(AbortReason::FourWindDiscards));
        }
        if abort.four_kans
            && self.last_draw_rinshan
            && self.kan_count() == 4
            && self
                .melds
                .values()
                .filter(|m| m.as_slice().iter().any(Meld::is_kan))
                .count()
                > 1
        {
            return Ok(Resolution::Abort(AbortReason::FourKans));
        }
        if abort.four_riichi && self.established_on_offer && self.riichi.values().all(|&r| r) {
            return Ok(Resolution::Abort(AbortReason::FourRiichi));
        }
        let mut chi = None;
        for seat in ordered {
            match &self.locked[seat] {
                Some(r @ (Response::Pon { .. } | Response::Minkan { .. })) => {
                    return Ok(Resolution::Call(seat, r.to_owned()));
                }
                Some(r @ Response::Chi { .. }) => chi = Some(Resolution::Call(seat, r.to_owned())),
                _ => {}
            }
        }
        Ok(chi.unwrap_or(Resolution::Continue))
    }
}
