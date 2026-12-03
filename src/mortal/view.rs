use crate::core::{DiscardKind, Meld, Seat, Tile};
use crate::engine::{AbortReason, EndReason, EndResult, PointAccount};
use crate::mjai::{tile_type_name, Event};
use crate::record::{SeatKan, SeatVisibleChange as Change};
use crate::rules::AkaDora;

pub(super) struct View {
    seat: Seat,
    aka_dora: AkaDora,
    pub draw: Option<Tile>,
    pub offer: Option<(u8, String)>,
    /// Self already sent `reach` during two-step riichi; skip the echo in the next engine batch.
    pending_self_reach: bool,
}

fn actor(seat: Seat) -> u8 {
    seat.index() as u8
}

impl View {
    pub fn new(seat: Seat, aka_dora: AkaDora) -> Self {
        Self {
            seat,
            aka_dora,
            draw: None,
            offer: None,
            pending_self_reach: false,
        }
    }

    pub fn tile(&self, tile: Tile) -> String {
        crate::mjai::tile_name(tile, self.aka_dora)
    }

    pub fn mark_self_reach_sent(&mut self) {
        self.pending_self_reach = true;
    }

    pub fn events(&mut self, changes: &[Change]) -> Option<Vec<Event>> {
        let mut out = Vec::new();
        for change in changes {
            match change {
                Change::RoundStarted {
                    round_wind,
                    kyoku,
                    honba,
                    points,
                    riichi_sticks,
                    hand,
                    concealed_counts,
                    initial_dora_indicator,
                } => {
                    if concealed_counts.len() != 4 {
                        return None;
                    }
                    self.draw = None;
                    self.offer = None;
                    self.pending_self_reach = false;
                    out.push(Event::StartKyoku {
                        bakaze: tile_type_name(*round_wind, false),
                        dora_marker: self.tile(*initial_dora_indicator),
                        kyoku: *kyoku,
                        honba: *honba,
                        kyotaku: riichi_sticks.sticks(),
                        oya: kyoku.checked_sub(1)?,
                        scores: points.as_slice().to_vec(),
                        tehais: concealed_counts
                            .iter()
                            .map(|(seat, count)| {
                                if seat == self.seat {
                                    hand.tiles().iter().map(|tile| self.tile(*tile)).collect()
                                } else {
                                    vec!["?".into(); *count]
                                }
                            })
                            .collect(),
                    });
                }
                Change::TileDrawn { seat, tile, .. } => {
                    self.offer = None;
                    if *seat == self.seat {
                        self.draw = *tile;
                    }
                    out.push(Event::Tsumo {
                        actor: actor(*seat),
                        pai: tile.map(|tile| self.tile(tile)).unwrap_or_else(|| "?".into()),
                    });
                }
                Change::RiichiDeclared { seat, .. } => {
                    if *seat == self.seat && self.pending_self_reach {
                        self.pending_self_reach = false;
                    } else {
                        out.push(Event::Reach { actor: actor(*seat) });
                    }
                }
                Change::TileDiscarded { seat, discard, .. } => {
                    let seat_id = actor(*seat);
                    if *seat == self.seat {
                        self.draw = None;
                    }
                    let pai = self.tile(discard.tile);
                    self.offer = Some((seat_id, pai.clone()));
                    out.push(Event::Dahai {
                        actor: seat_id,
                        pai,
                        tsumogiri: Some(discard.kind == DiscardKind::Tsumogiri),
                    });
                }
                Change::RiichiEstablished { seat, .. } => {
                    out.push(Event::ReachAccepted { actor: actor(*seat) });
                }
                Change::DoraIndicatorRevealed { dora_indicator } => {
                    out.push(Event::Dora { dora_marker: self.tile(*dora_indicator) });
                }
                Change::ChiPonEstablished { seat, meld, .. } => match meld {
                    Meld::Chi { tiles, called, from, .. } => {
                        self.offer = None;
                        out.push(Event::Chi {
                            actor: actor(*seat),
                            target: actor(*from),
                            pai: self.tile(*called),
                            consumed: tiles.map(|tile| self.tile(tile)),
                        });
                    }
                    Meld::Pon { tiles, called, from, .. } => {
                        self.offer = None;
                        out.push(Event::Pon {
                            actor: actor(*seat),
                            target: actor(*from),
                            pai: self.tile(*called),
                            consumed: tiles.map(|tile| self.tile(tile)),
                        });
                    }
                    _ => return None,
                },
                Change::KanDeclared { seat, proposal } => match proposal {
                    SeatKan::Ankan { tiles } => {
                        if *seat == self.seat {
                            self.draw = None;
                        }
                        self.offer = Some((actor(*seat), tile_type_name(tiles[0].tile_type(), false)));
                        out.push(Event::Ankan {
                            actor: actor(*seat),
                            consumed: tiles.map(|tile| self.tile(tile)),
                        });
                    }
                    SeatKan::Kakan { tile, pon_tiles, pon_called, .. } => {
                        if *seat == self.seat {
                            self.draw = None;
                        }
                        let pai = self.tile(*tile);
                        self.offer = Some((actor(*seat), pai.clone()));
                        out.push(Event::Kakan {
                            actor: actor(*seat),
                            pai,
                            consumed: [
                                self.tile(*pon_called),
                                self.tile(pon_tiles[0]),
                                self.tile(pon_tiles[1]),
                            ],
                        });
                    }
                },
                Change::KanEstablished {
                    seat,
                    meld: Meld::Minkan { tiles, called, from, .. },
                    ..
                } => {
                    self.offer = None;
                    out.push(Event::Daiminkan {
                        actor: actor(*seat),
                        target: actor(*from),
                        pai: self.tile(*called),
                        consumed: tiles.map(|tile| self.tile(tile)),
                    });
                }
                Change::RoundEnded { reason, result } => self.round_end(reason, result, &mut out)?,
                Change::GameEnded { .. } => out.push(Event::EndGame),
                Change::KitaDeclared { .. } | Change::KitaEstablished { .. } => return None,
                _ => {}
            }
        }
        Some(out)
    }

    fn round_end(&self, reason: &EndReason, result: &EndResult, out: &mut Vec<Event>) -> Option<()> {
        let target = match reason {
            EndReason::Tsumo { winner } => Some(*winner),
            EndReason::Ron { source_seat, .. } => Some(*source_seat),
            _ => None,
        };
        if let Some(target) = target {
            let agari = result.agari.as_ref()?;
            let ura_markers = (!agari.ura_indicators.is_empty())
                .then(|| agari.ura_indicators.iter().map(|tile| self.tile(*tile)).collect());
            for winner in &agari.winners {
                out.push(Event::Hora {
                    actor: actor(winner.seat),
                    target: actor(target),
                    pai: Some(self.tile(agari.winning_tile)),
                    deltas: Some(deltas(result, Some(winner.seat))?),
                    ura_markers: ura_markers.clone(),
                });
            }
        } else {
            let (declarer, reason_name) = match reason {
                EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { seat }) => {
                    (Some(actor(*seat)), Some("kyuushu_kyuuhai".into()))
                }
                EndReason::AbortiveDraw(AbortReason::FourWindDiscards) => {
                    (None, Some("four_wind_discards".into()))
                }
                EndReason::AbortiveDraw(AbortReason::FourRiichi) => {
                    (None, Some("four_riichi".into()))
                }
                EndReason::AbortiveDraw(AbortReason::FourKans) => (None, Some("four_kans".into())),
                EndReason::AbortiveDraw(AbortReason::TripleRon { .. }) => {
                    (None, Some("triple_ron".into()))
                }
                EndReason::ExhaustiveDraw { nagashi_mangan, .. } => {
                    let name = if nagashi_mangan.values().any(|&v| v) {
                        "nagashi_mangan"
                    } else {
                        "exhaustive_draw"
                    };
                    (None, Some(name.into()))
                }
                EndReason::Tsumo { .. } | EndReason::Ron { .. } => unreachable!(),
            };
            out.push(Event::Ryukyoku {
                actor: declarer,
                reason: reason_name,
                deltas: Some(deltas(result, None)?),
            });
        }
        out.push(Event::EndKyoku);
        Some(())
    }
}

fn deltas(result: &EndResult, winner: Option<Seat>) -> Option<Vec<i32>> {
    let mut delta = [0i64; 4];
    for transfer in &result.transfers {
        if winner.is_some_and(|seat| transfer.to != PointAccount::Seat(seat)) {
            continue;
        }
        if let PointAccount::Seat(seat) = transfer.from {
            delta[seat.index()] -= i64::from(transfer.points);
        }
        if let PointAccount::Seat(seat) = transfer.to {
            delta[seat.index()] += i64::from(transfer.points);
        }
    }
    delta.into_iter().map(|value| i32::try_from(value).ok()).collect()
}
