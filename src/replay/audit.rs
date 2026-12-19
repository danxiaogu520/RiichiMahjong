//! Replays external logs (Tenhou, Mahjong Soul, Riichi City, MJAI) through the wall-less
//! [`crate::engine::EventTracker`] to verify tile conservation, turn flow, legal choices,
//! and round/game settlements.

use crate::core::{Action, Response, Seat, SeatMap};
use crate::engine::EventTracker;
use crate::mjai::{self, Event};
use crate::rules::GameConfig;

use super::game_end_audit::{audit_game_end, GameEndAudit};
use super::model::Replay;
use super::settlement_audit::{audit_settlement, SettlementAudit};
use super::ReplayError;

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

impl Replay {
    /// Replays the entire match through [`crate::engine::EventTracker`], verifying tile conservation,
    /// hand ownership, turn transitions, legal actions/responses, and settlements under `config`
    /// (defaulting to [`Self::suggested_config`]).
    pub fn audit(&self, config: Option<GameConfig>) -> Result<ReplayAudit, ReplayError> {
        let config = config.unwrap_or_else(|| self.suggested_config());
        let mode = config.mode;
        let aka = config.agari.aka_dora;
        let mut tracker =
            EventTracker::new(config.clone()).map_err(|e| ReplayError::Format(e.to_string()))?;
        let mut round_audits = Vec::with_capacity(self.rounds.len());

        for (round_index, round) in self.rounds.iter().enumerate() {
            let mut discards_checked = 0usize;
            let mut calls_checked = 0usize;
            let mut riichi_checked = 0usize;
            let mut warnings = Vec::new();
            let mut pending_reach_actor: Option<Seat> = None;
            let mut settlement = SettlementAudit::incomplete();

            for (event_index, event) in round.events.iter().enumerate() {
                if settlement.event_index.is_none()
                    && matches!(event, Event::Hora { .. } | Event::Ryukyoku { .. })
                {
                    settlement = audit_settlement(
                        &tracker, round, self.rounds.get(round_index + 1), self.platform, event_index,
                    );
                }
                match event {
                    Event::Reach { actor } => {
                        if let Some(seat) = Seat::from_index_in(usize::from(*actor), mode) {
                            pending_reach_actor = Some(seat);
                        }
                    }
                    Event::Dahai { actor, pai, .. } => {
                        if let Some(seat) = Seat::from_index_in(usize::from(*actor), mode) {
                            let is_riichi = pending_reach_actor.take() == Some(seat);
                            if let (Some(options), Some((kind, _))) =
                                (tracker.legal_actions(seat), mjai::parse_tile(pai))
                            {
                                discards_checked += 1;
                                if is_riichi {
                                    riichi_checked += 1;
                                    let legal = options.iter().any(|a| {
                                        matches!(a, Action::Riichi(t) if t.tile_type() == kind)
                                    });
                                    if !legal {
                                        warnings.push(LegalityWarning {
                                            round_index,
                                            event_index,
                                            detail: format!(
                                                "riichi discard `{pai}` by {seat:?} not in legal actions"
                                            ),
                                        });
                                    }
                                } else {
                                    let legal = options.iter().any(|a| {
                                        matches!(a, Action::Discard(t) if t.tile_type() == kind)
                                    });
                                    if !legal {
                                        warnings.push(LegalityWarning {
                                            round_index,
                                            event_index,
                                            detail: format!(
                                                "discard `{pai}` by {seat:?} not in legal actions"
                                            ),
                                        });
                                    }
                                }
                            }
                        }
                    }
                    Event::Chi { actor, consumed, .. } => {
                        if let Some(seat) = Seat::from_index_in(usize::from(*actor), mode) {
                            if let Some(options) = tracker.response_options(seat) {
                                calls_checked += 1;
                                if let (Some((a, _)), Some((b, _))) =
                                    (mjai::parse_tile(&consumed[0]), mjai::parse_tile(&consumed[1]))
                                {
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
                    }
                    Event::Pon { actor, consumed, .. } => {
                        if let Some(seat) = Seat::from_index_in(usize::from(*actor), mode) {
                            if let Some(options) = tracker.response_options(seat) {
                                calls_checked += 1;
                                if let Some((kind, _)) = mjai::parse_tile(&consumed[0]) {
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
                    }
                    Event::Daiminkan { actor, consumed, .. } => {
                        if let Some(seat) = Seat::from_index_in(usize::from(*actor), mode) {
                            if let Some(options) = tracker.response_options(seat) {
                                calls_checked += 1;
                                if let Some((kind, _)) = mjai::parse_tile(&consumed[0]) {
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
                    }
                    Event::Ankan { actor, consumed } => {
                        if let Some(seat) = Seat::from_index_in(usize::from(*actor), mode) {
                            if let (Some(options), Some((kind, _))) =
                                (tracker.legal_actions(seat), mjai::parse_tile(&consumed[0]))
                            {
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
                    }
                    Event::Kakan { actor, pai, .. } => {
                        if let Some(seat) = Seat::from_index_in(usize::from(*actor), mode) {
                            if let (Some(options), Some((kind, _))) =
                                (tracker.legal_actions(seat), mjai::parse_tile(pai))
                            {
                                calls_checked += 1;
                                let legal = options.iter().any(|a| {
                                    matches!(a, Action::Kakan { tile, .. } if tile.tile_type() == kind)
                                });
                                if !legal {
                                    warnings.push(LegalityWarning {
                                        round_index,
                                        event_index,
                                        detail: format!(
                                            "kakan `{pai}` by {seat:?} not in legal actions"
                                        ),
                                    });
                                }
                            }
                        }
                    }
                    Event::Kita { actor, .. } => {
                        if let Some(seat) = Seat::from_index_in(usize::from(*actor), mode) {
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
                    }
                    Event::Hora { actor, target, .. } => {
                        if let (Some(seat), Some(src)) = (
                            Seat::from_index_in(usize::from(*actor), mode),
                            Seat::from_index_in(usize::from(*target), mode),
                        ) {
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
                    }
                    _ => {}
                }

                tracker.apply_mjai_event(event).map_err(|e| {
                    ReplayError::Format(format!(
                        "round {round_index} event {event_index}: {e}"
                    ))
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
    pub fn audit_strict(&self, config: Option<GameConfig>) -> Result<ReplayAudit, ReplayError> {
        let audit = self.audit(config)?;
        for round in &audit.rounds {
            let action = round.legality_warnings.first().map(|w| (w.event_index, w.detail.as_str()));
            let settlement = round.settlement.event_index.zip(round.settlement.differences.first().map(String::as_str));
            if let Some((event, detail)) = action.into_iter().chain(settlement).min_by_key(|(event, _)| *event) {
                return Err(ReplayError::Format(format!("round {} event {event}: {detail}", round.round_index)));
            }
        }
        if let Some(detail) = audit.game_end.differences.first() {
            return Err(ReplayError::Format(format!("game end: {detail}")));
        }
        Ok(audit)
    }
}
