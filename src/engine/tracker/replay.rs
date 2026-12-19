use super::*;
use crate::algorithm::{agari_info, AgariContext};
use crate::engine::settlement::{self, RecalculatedSettlement, SettlementTable};
use crate::engine::{AgariDetails, AgariSource, DiscardRef, EndReason, WinnerDetails};
use crate::mjai;
use crate::rules::UraDora;

pub(crate) enum TrackedAgariError {
    Incomplete(&'static str),
    Invalid(String),
}

impl From<&str> for TrackedAgariError {
    fn from(detail: &str) -> Self {
        Self::Invalid(detail.into())
    }
}

impl From<String> for TrackedAgariError {
    fn from(detail: String) -> Self {
        Self::Invalid(detail)
    }
}

impl EventTracker {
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
            &table,
            (round.round_wind, round.kyoku, round.honba),
            self.points,
            self.riichi_sticks,
            reason,
            agari,
        )
    }

    pub(crate) fn tracked_exhaustive_reason(&self) -> Option<EndReason> {
        let round = self.round.as_ref()?;
        let tenpai = SeatMap::from_fn(self.mode(), |seat| self.is_tenpai(seat));
        if tenpai.values().any(Option::is_none) {
            return None;
        }
        let nagashi_mangan = SeatMap::from_fn(self.mode(), |seat| {
            self.config.settlement.nagashi_mangan
                && settlement::is_nagashi(&round.players[seat].discards)
        });
        Some(EndReason::ExhaustiveDraw {
            tenpai: tenpai.map(Option::unwrap),
            nagashi_mangan,
        })
    }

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
        let ura_indicators = ura_names
            .iter()
            .take(ura_count)
            .map(|tile| {
                let (kind, red) = mjai::parse_tile(tile)
                    .ok_or_else(|| format!("unknown ura indicator {tile}"))?;
                pool.allocate(kind, red).map_err(|error| error.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut winners = Vec::with_capacity(claims.len());
        let mut winning_tile = None;
        let mut source = None;
        for &(seat, from) in claims {
            let player = round
                .players
                .get(seat)
                .ok_or("winner is outside the game mode")?;
            let hand = player
                .hand
                .as_ref()
                .ok_or(TrackedAgariError::Incomplete("winner's hand is hidden"))?;
            if claimed[seat]
                || from != target
                || (tsumo && claims.len() != 1)
                || (!tsumo && seat == target)
            {
                return Err("inconsistent winning claims".into());
            }
            claimed[seat] = true;
            let (tile, method, claim_source) = if tsumo {
                let TrackedTurn::AfterDraw {
                    seat: actor,
                    drawn_tile,
                    rinshan,
                } = round.turn
                else {
                    return Err("tsumo outside a draw turn".into());
                };
                if actor != seat {
                    return Err("tsumo by the wrong seat".into());
                }
                let tile =
                    drawn_tile.ok_or(TrackedAgariError::Incomplete("winner's draw is hidden"))?;
                let method = crate::engine::legality::draw_method(
                    round.opening_uninterrupted && player.discards.as_slice().is_empty(),
                    round.live_remaining,
                    rinshan,
                );
                (tile, method, AgariSource::Draw { seat })
            } else {
                let offer = self.offer(round).ok_or("ron without an offered tile")?;
                let tile = offer.tile;
                let method = offer.kind.method(
                    round.live_remaining == 0,
                    seat != round.dealer
                        && round.opening_uninterrupted
                        && player.discards.as_slice().is_empty(),
                );
                if offer.seat != from {
                    return Err("ron targets the wrong seat".into());
                }
                if player.furiten.riichi || player.furiten.temporary || player.furiten.discard {
                    return Err(format!("{seat:?} is furiten").into());
                }
                let source = match round.turn {
                    TrackedTurn::OfferedDiscard { discard_index, .. } => {
                        AgariSource::Discard(DiscardRef {
                            seat: from,
                            discard_index,
                        })
                    }
                    TrackedTurn::OfferedKan {
                        proposal: TrackedKan::Kakan { meld_index, .. },
                        ..
                    } => AgariSource::Kakan {
                        seat: from,
                        meld_index,
                    },
                    TrackedTurn::OfferedKan {
                        proposal: TrackedKan::Ankan { .. },
                        ..
                    } => AgariSource::Ankan { seat: from },
                    TrackedTurn::OfferedKita { .. } => AgariSource::Kita { seat: from },
                    _ => unreachable!("response context has an offer"),
                };
                (tile, method, source)
            };
            winning_tile = Some(tile);
            source = Some(claim_source);
            let riichi = round
                .pre_commit_riichi
                .as_ref()
                .map_or(player.riichi, |states| states[seat]);
            if riichi.is_active() && ura_indicators.len() != ura_count {
                return Err(TrackedAgariError::Incomplete(
                    "ura indicators missing for a riichi winner",
                ));
            }
            let context = AgariContext {
                mode: self.mode(),
                round_wind: round.round_wind,
                seat_wind: seat.seat_wind_in(round.dealer, self.mode()),
                method,
                riichi: riichi.into(),
                kita: player.kita.as_slice().to_vec(),
                dora_indicators: round.dora_indicators.clone(),
                ura_indicators: if riichi.is_active() {
                    ura_indicators.clone()
                } else {
                    Vec::new()
                },
            };
            let info = agari_info(hand, &player.melds, tile, &context, &self.config.agari)
                .map_err(|error| format!("{seat:?}: {error}"))?;
            let pao = settlement::liabilities(
                &player.melds,
                round.suukantsu_pao[seat],
                &info,
                method,
                round.rinshan_pao,
                &self.config.settlement.pao,
            );
            winners.push(WinnerDetails {
                seat,
                method,
                info,
                pao,
            });
        }
        let reason = if tsumo {
            EndReason::Tsumo { winner: first }
        } else {
            EndReason::Ron {
                winners: winners.iter().map(|winner| winner.seat).collect(),
                source_seat: target,
            }
        };
        Ok((
            reason,
            AgariDetails {
                winning_tile: winning_tile.expect("nonempty winning claims"),
                source: source.expect("nonempty winning claims"),
                winners,
                ura_indicators,
            },
        ))
    }
}
