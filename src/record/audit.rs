//! Replays external logs (Tenhou, Mahjong Soul, Riichi City, MJAI) through the wall-less
//! [`crate::engine::EventTracker`] to verify tile conservation, turn flow, legal choices,
//! and round/game settlements.

use super::Event;
use crate::core::{Action, Response, Seat, SeatMap};
use crate::engine::EventTracker;
use crate::rules::GameConfig;

use super::game_end_audit::{audit_game_end, GameEndAudit};
use super::settlement_audit::{audit_settlement, SettlementAudit};
use super::Record;
use super::RecordError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegalityWarning {
    pub round_index: usize,
    pub event_index: usize,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundAudit {
    pub round_index: usize,
    pub events_applied: usize,
    pub discards_checked: usize,
    pub calls_checked: usize,
    pub riichi_checked: usize,
    pub tenpai_at_end: SeatMap<Option<bool>>,
    pub legality_warnings: Vec<LegalityWarning>,
    pub settlement: SettlementAudit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayAudit {
    pub config: GameConfig,
    pub rounds: Vec<RoundAudit>,
    pub game_end: GameEndAudit,
}

impl ReplayAudit {
    pub fn total_events(&self) -> usize {
        self.rounds.iter().map(|r| r.events_applied).sum()
    }

    pub fn warnings(&self) -> impl Iterator<Item = &LegalityWarning> {
        self.rounds.iter().flat_map(|r| r.legality_warnings.iter())
    }

    pub fn is_strictly_legal(&self) -> bool {
        self.game_end.differences.is_empty()
            && self.rounds.iter().all(|round| {
                round.legality_warnings.is_empty() && round.settlement.differences.is_empty()
            })
    }
}

impl Record {
    /// Replays the entire match through [`crate::engine::EventTracker`], verifying tile conservation,
    /// hand ownership, turn transitions, legal actions/responses, and settlements under `config`
    /// (defaulting to the recorded configuration).
    pub fn audit(&self, config: Option<GameConfig>) -> Result<ReplayAudit, RecordError> {
        let config = config.unwrap_or_else(|| self.config.clone());
        let mode = config.mode;
        let aka = config.agari.aka_dora;
        let mut tracker = match self.observer {
            Some(seat) => EventTracker::for_seat(config.clone(), seat),
            None => EventTracker::new(config.clone()),
        }
        .map_err(|e| RecordError::invalid(e.to_string()))?;
        let rounds = self.rounds();
        if rounds.iter().map(|r| r.events.len()).sum::<usize>()
            + usize::from(matches!(self.events.last(), Some(Event::GameEnded)))
            != self.events.len()
        {
            return Err(RecordError::invalid("events outside a round"));
        }
        let mut round_audits = Vec::with_capacity(rounds.len());

        for (round_index, round) in rounds.iter().enumerate() {
            let mut discards_checked = 0usize;
            let mut calls_checked = 0usize;
            let mut riichi_checked = 0usize;
            let mut warnings = Vec::new();
            let mut pending_reach_actor: Option<Seat> = None;
            let mut settlement = SettlementAudit::incomplete();

            for (event_index, event) in round.events.iter().enumerate() {
                if settlement.event_index.is_none()
                    && matches!(event, Event::Win { .. } | Event::DrawnRound { .. })
                {
                    settlement = audit_settlement(
                        &tracker,
                        round,
                        rounds.get(round_index + 1),
                        self.source,
                        event_index,
                    );
                }
                match event {
                    Event::RiichiDeclared { seat: actor } => {
                        let seat = *actor;
                        pending_reach_actor = Some(seat);
                    }
                    Event::Discard {
                        seat: actor,
                        tile: pai,
                        ..
                    } => {
                        let seat = *actor;
                        let is_riichi = pending_reach_actor.take() == Some(seat);
                        if let Some(options) = tracker.legal_actions(seat) {
                            let kind = pai.kind;
                            discards_checked += 1;
                            if is_riichi {
                                riichi_checked += 1;
                                let legal = options.iter().any(
                                    |a| matches!(a, Action::Riichi(t) if t.tile_type() == kind),
                                );
                                if !legal {
                                    warnings.push(LegalityWarning {
                                            round_index,
                                            event_index,
                                            detail: format!(
                                                "riichi discard `{pai:?}` by {seat:?} not in legal actions"
                                            ),
                                        });
                                }
                            } else {
                                let legal = options.iter().any(
                                    |a| matches!(a, Action::Discard(t) if t.tile_type() == kind),
                                );
                                if !legal {
                                    warnings.push(LegalityWarning {
                                        round_index,
                                        event_index,
                                        detail: format!(
                                            "discard `{pai:?}` by {seat:?} not in legal actions"
                                        ),
                                    });
                                }
                            }
                        }
                    }
                    Event::Chi {
                        seat: actor,
                        consumed,
                        ..
                    } => {
                        let seat = *actor;
                        if let Some(options) = tracker.response_options(seat) {
                            calls_checked += 1;
                            {
                                let [a, b] = consumed.map(|t| t.kind);
                                let mut want = [a, b];
                                want.sort_unstable();
                                let legal = options.iter().any(|r| match r {
                                    Response::Chi { tiles } => {
                                        let mut got = tiles.map(|t| t.tile_type());
                                        got.sort_unstable();
                                        got == want
                                    }
                                    _ => false,
                                });
                                if !legal {
                                    warnings.push(LegalityWarning {
                                        round_index,
                                        event_index,
                                        detail: format!(
                                            "chi {consumed:?} by {seat:?} not in legal responses"
                                        ),
                                    });
                                }
                            }
                        }
                    }
                    Event::Pon {
                        seat: actor,
                        consumed,
                        ..
                    } => {
                        let seat = *actor;
                        if let Some(options) = tracker.response_options(seat) {
                            calls_checked += 1;
                            {
                                let kind = consumed[0].kind;
                                let legal = options.iter().any(|r| {
                                        matches!(r, Response::Pon { tiles } if tiles[0].tile_type() == kind)
                                    });
                                if !legal {
                                    warnings.push(LegalityWarning {
                                        round_index,
                                        event_index,
                                        detail: format!(
                                            "pon {consumed:?} by {seat:?} not in legal responses"
                                        ),
                                    });
                                }
                            }
                        }
                    }
                    Event::OpenKan {
                        seat: actor,
                        consumed,
                        ..
                    } => {
                        let seat = *actor;
                        if let Some(options) = tracker.response_options(seat) {
                            calls_checked += 1;
                            {
                                let kind = consumed[0].kind;
                                let legal = options.iter().any(|r| {
                                        matches!(r, Response::Minkan { tiles } if tiles[0].tile_type() == kind)
                                    });
                                if !legal {
                                    warnings.push(LegalityWarning {
                                            round_index,
                                            event_index,
                                            detail: format!(
                                                "daiminkan {consumed:?} by {seat:?} not in legal responses"
                                            ),
                                        });
                                }
                            }
                        }
                    }
                    Event::ConcealedKan {
                        seat: actor,
                        consumed,
                    } => {
                        let seat = *actor;
                        if let Some(options) = tracker.legal_actions(seat) {
                            let kind = consumed[0].kind;
                            calls_checked += 1;
                            if !options.contains(&Action::Ankan(kind)) {
                                warnings.push(LegalityWarning {
                                    round_index,
                                    event_index,
                                    detail: format!(
                                        "ankan {kind} by {seat:?} not in legal actions"
                                    ),
                                });
                            }
                        }
                    }
                    Event::AddedKan {
                        seat: actor,
                        tile: pai,
                        ..
                    } => {
                        let seat = *actor;
                        if let Some(options) = tracker.legal_actions(seat) {
                            let kind = pai.kind;
                            calls_checked += 1;
                            let legal = options.iter().any(|a| {
                                    matches!(a, Action::Kakan { tile, .. } if tile.tile_type() == kind)
                                });
                            if !legal {
                                warnings.push(LegalityWarning {
                                    round_index,
                                    event_index,
                                    detail: format!(
                                        "kakan `{pai:?}` by {seat:?} not in legal actions"
                                    ),
                                });
                            }
                        }
                    }
                    Event::Kita { seat: actor, .. } => {
                        let seat = *actor;
                        if let Some(options) = tracker.legal_actions(seat) {
                            calls_checked += 1;
                            if !options.iter().any(|a| matches!(a, Action::Kita(_))) {
                                warnings.push(LegalityWarning {
                                    round_index,
                                    event_index,
                                    detail: format!("kita by {seat:?} not in legal actions"),
                                });
                            }
                        }
                    }
                    Event::Win {
                        seat: actor,
                        from: target,
                        ..
                    } => {
                        let (seat, src) = (*actor, *target);
                        if seat == src {
                            if let Some(options) = tracker.legal_actions(seat) {
                                if !options.contains(&Action::Tsumo) {
                                    warnings.push(LegalityWarning {
                                        round_index,
                                        event_index,
                                        detail: format!(
                                            "tsumo by {seat:?} not in legal actions (aka={aka:?})"
                                        ),
                                    });
                                }
                            }
                        } else if let Some(options) = tracker.response_options(seat) {
                            if !options.contains(&Response::Ron) {
                                warnings.push(LegalityWarning {
                                    round_index,
                                    event_index,
                                    detail: format!("ron by {seat:?} not in legal responses"),
                                });
                            }
                        }
                    }
                    _ => {}
                }

                tracker.apply_observation(event).map_err(|e| {
                    RecordError::invalid(format!("round {round_index} event {event_index}: {e}"))
                })?;
            }

            let tenpai_at_end = SeatMap::from_fn(mode, |seat| tracker.is_tenpai(seat));
            round_audits.push(RoundAudit {
                round_index,
                events_applied: round.events.len(),
                discards_checked,
                calls_checked,
                riichi_checked,
                tenpai_at_end,
                legality_warnings: warnings,
                settlement,
            });
        }

        let continuation = round_audits
            .last()
            .and_then(|round| round.settlement.calculated.as_ref())
            .map(|settlement| &settlement.continuation);
        let game_end = audit_game_end(self, continuation);
        Ok(ReplayAudit {
            config,
            rounds: round_audits,
            game_end,
        })
    }

    /// Strict audit that returns an error on any illegal move or definitive round/game settlement mismatch;
    /// unverifiable fields due to missing source data remain listed in `unavailable`.
    pub fn audit_strict(&self, config: Option<GameConfig>) -> Result<ReplayAudit, RecordError> {
        let audit = self.audit(config)?;
        for round in &audit.rounds {
            let action = round
                .legality_warnings
                .first()
                .map(|w| (w.event_index, w.detail.as_str()));
            let settlement = round
                .settlement
                .event_index
                .zip(round.settlement.differences.first().map(String::as_str));
            if let Some((event, detail)) = action
                .into_iter()
                .chain(settlement)
                .min_by_key(|(event, _)| *event)
            {
                return Err(RecordError::invalid(format!(
                    "round {} event {event}: {detail}",
                    round.round_index
                )));
            }
        }
        if let Some(detail) = audit.game_end.differences.first() {
            return Err(RecordError::invalid(format!("game end: {detail}")));
        }
        Ok(audit)
    }
}
