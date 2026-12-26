//! Replays external logs (Tenhou, Mahjong Soul, Riichi City, MJAI) through the wall-less
//! [`crate::engine::EventTracker`] to verify tile conservation, turn flow, legal choices,
//! and round/game settlements.

use super::{Event, TileFace, TimelineAudit};
use crate::core::{Action, Meld, Response, Seat, SeatMap, Tile};
use crate::engine::{EventTracker, TrackedResponse, TrackedTurn};
use crate::rules::{AkaDora, GameConfig};

use super::game_end_audit::{audit_game_end, GameEndAudit};
use super::settlement_audit::{audit_settlement, SettlementAudit};
use super::Record;
use super::RecordError;

impl TileFace {
    pub(super) fn matches_tile(self, tile: Tile, aka: AkaDora) -> bool {
        self.kind == tile.tile_type()
            && self.red == aka.is_aka(tile)
            && self.copy.is_none_or(|c| c == tile.copy_index())
    }
}

// Match known copies first so a face-only observation cannot consume a required copy.
fn same_tiles<const N: usize>(mut faces: [TileFace; N], tiles: [Tile; N], aka: AkaDora) -> bool {
    faces.sort_by_key(|face| face.copy.is_none());
    let mut available = tiles.map(Some);
    faces.into_iter().all(|face| {
        if let Some(slot) = available
            .iter_mut()
            .find(|slot| slot.is_some_and(|t| face.matches_tile(t, aka)))
        {
            *slot = None;
            true
        } else {
            false
        }
    })
}

/// Outcome under the selected rules. Confirmed discrepancies take precedence over gaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationStatus {
    Invalid,
    Inconclusive,
    Verified,
}

/// Distinguishes an unreadable timeline from a completed audit with problems.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VerificationError {
    /// Replay stopped before a report was available.
    Audit(RecordError),
    /// A confirmed discrepancy. The error matches [`Record::audit_strict`].
    Invalid {
        error: RecordError,
        audit: Box<ReplayAudit>,
    },
    Inconclusive(Box<ReplayAudit>),
}

impl VerificationError {
    /// Returns the complete report whenever replay finished.
    pub fn report(&self) -> Option<&ReplayAudit> {
        match self {
            Self::Audit(_) => None,
            Self::Invalid { audit, .. } | Self::Inconclusive(audit) => Some(audit),
        }
    }
}

impl std::fmt::Display for VerificationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Audit(error) | Self::Invalid { error, .. } => error.fmt(f),
            Self::Inconclusive(_) => {
                f.write_str("insufficient evidence for full replay verification")
            }
        }
    }
}

impl std::error::Error for VerificationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Audit(error) | Self::Invalid { error, .. } => Some(error),
            Self::Inconclusive(_) => None,
        }
    }
}

/// A recorded decision whose legal options could not be checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegalityGap {
    pub round_index: usize,
    pub event_index: usize,
    pub seat: Seat,
    pub action: &'static str,
}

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
    pub legality_gaps: Vec<LegalityGap>,
    pub settlement: SettlementAudit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayAudit {
    pub timeline: TimelineAudit,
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

    pub fn legality_gaps(&self) -> impl Iterator<Item = &LegalityGap> {
        self.rounds.iter().flat_map(|r| &r.legality_gaps)
    }

    /// Includes timeline conflicts, legality warnings and confirmed result mismatches.
    pub fn has_discrepancies(&self) -> bool {
        !self.timeline.differences.is_empty()
            || !self.game_end.differences.is_empty()
            || self.rounds.iter().any(|round| {
                !round.legality_warnings.is_empty() || !round.settlement.differences.is_empty()
            })
    }

    /// Compatibility predicate for strict audit. Missing evidence is allowed.
    pub fn is_strictly_legal(&self) -> bool {
        !self.has_discrepancies()
    }

    pub fn verification_status(&self) -> VerificationStatus {
        let seats = self.config.mode.player_count();
        if self.has_discrepancies() {
            VerificationStatus::Invalid
        } else if !self.timeline.unavailable.is_empty()
            || self.rounds.is_empty()
            || self
                .rounds
                .iter()
                .any(|r| !r.legality_gaps.is_empty() || !r.settlement.is_verified())
            || !self.game_end.is_verified()
            || self.game_end.points_checked != seats
            || self.game_end.scores_checked != seats
        {
            VerificationStatus::Inconclusive
        } else {
            VerificationStatus::Verified
        }
    }

    /// Requires a complete timeline, checked decisions, verified settlements and both final
    /// points and placement scores for every seat under the audit configuration.
    pub fn is_fully_verified(&self) -> bool {
        self.verification_status() == VerificationStatus::Verified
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
        }?;
        let mut rounds = self.rounds();
        let observations: Vec<_> = rounds
            .iter()
            .map(|round| super::evidence::observations(round, self.source, &config))
            .collect();
        for (round, events) in rounds.iter_mut().zip(&observations) {
            round.events = events;
        }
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
            let mut gaps = Vec::new();
            let mut pending_riichi = None;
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
                let gap = |seat, action| LegalityGap {
                    round_index,
                    event_index,
                    seat,
                    action,
                };
                match event {
                    Event::FuritenChanged { seat, furiten } if mode.contains_seat(*seat) => {
                        let next = round.events[event_index + 1..].iter().find(|event| {
                            !matches!(
                                event,
                                Event::FuritenChanged { .. }
                                    | Event::Dora { .. }
                                    | Event::RiichiEstablished { .. }
                                    | Event::ResponseSubmitted { .. }
                            )
                        });
                        match tracker.check_observed_furiten(*seat, *furiten, next) {
                            Some(true) => {}
                            Some(false) => warnings.push(LegalityWarning {
                                round_index,
                                event_index,
                                detail: format!("inconsistent furiten state for {seat:?}"),
                            }),
                            None => gaps.push(gap(*seat, "furiten change")),
                        }
                        // Replay the actual play independently of private state assertions.
                        continue;
                    }
                    Event::ResponseSubmitted { seat } if settlement.event_index.is_none() => {
                        match tracker.response_status(*seat) {
                            TrackedResponse::Pending(_) => {}
                            TrackedResponse::Unknown => {
                                gaps.push(gap(*seat, "response submission"))
                            }
                            _ => warnings.push(LegalityWarning {
                                round_index,
                                event_index,
                                detail: format!("response by {seat:?} outside an eligible window"),
                            }),
                        }
                    }
                    Event::RiichiDeclared { seat: actor } => {
                        if !matches!(tracker.round().map(|r| &r.turn),
                            Some(TrackedTurn::AfterDraw { seat, .. } | TrackedTurn::AfterCall { seat, .. }) if actor == seat)
                        {
                            warnings.push(LegalityWarning {
                                round_index,
                                event_index,
                                detail: format!("riichi declaration outside {actor:?}'s turn"),
                            });
                        }
                        if let Some(previous) =
                            pending_riichi.replace(gap(*actor, "riichi declaration"))
                        {
                            gaps.push(previous);
                        }
                    }
                    Event::Discard {
                        seat: actor,
                        tile: pai,
                        tsumogiri,
                    } => {
                        let seat = *actor;
                        let is_riichi = match pending_riichi.take() {
                            Some(declaration) if declaration.seat == seat => true,
                            unmatched => {
                                gaps.extend(unmatched);
                                false
                            }
                        };
                        if let Some(options) = tracker.legal_actions(seat) {
                            let matches_discard = |t: Tile| {
                                if !pai.matches_tile(t, aka) {
                                    return false;
                                }
                                let state = tracker.round().expect("legal actions require a round");
                                match &state.turn {
                                    TrackedTurn::AfterDraw {
                                        drawn_tile,
                                        rinshan,
                                        ..
                                    } => match tsumogiri {
                                        Some(true) => Some(t) == *drawn_tile,
                                        Some(false)
                                            if !tracker
                                                .deals_initial_fourteen(state, seat, *rinshan) =>
                                        {
                                            Some(t) != *drawn_tile
                                        }
                                        _ => true,
                                    },
                                    _ => *tsumogiri != Some(true),
                                }
                            };
                            discards_checked += 1;
                            if is_riichi {
                                riichi_checked += 1;
                                let legal = options
                                    .iter()
                                    .any(|a| matches!(a, Action::Riichi(t) if matches_discard(*t)));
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
                                    |a| matches!(a, Action::Discard(t) if matches_discard(*t)),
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
                        } else {
                            gaps.push(gap(
                                seat,
                                if is_riichi {
                                    "riichi discard"
                                } else {
                                    "discard"
                                },
                            ));
                        }
                    }
                    Event::Chi {
                        seat, from, called, ..
                    }
                    | Event::Pon {
                        seat, from, called, ..
                    }
                    | Event::OpenKan {
                        seat, from, called, ..
                    } => {
                        let action = match event {
                            Event::Chi { .. } => "chi",
                            Event::Pon { .. } => "pon",
                            _ => "daiminkan",
                        };
                        let offered = matches!(tracker.round().map(|r| &r.turn),
                            Some(TrackedTurn::OfferedDiscard { seat: src, tile, .. })
                            if src == from && called.matches_tile(*tile, aka));
                        if !offered {
                            warnings.push(LegalityWarning {
                                round_index,
                                event_index,
                                detail: format!(
                                    "{action} called tile or source differs from offered discard"
                                ),
                            });
                        }
                        if let Some(options) = tracker.response_options(*seat) {
                            calls_checked += 1;
                            let legal = options.iter().any(|r| match (event, r) {
                                (Event::Chi { consumed, .. }, Response::Chi { tiles })
                                | (Event::Pon { consumed, .. }, Response::Pon { tiles }) => {
                                    same_tiles(*consumed, *tiles, aka)
                                }
                                (Event::OpenKan { consumed, .. }, Response::Minkan { tiles }) => {
                                    same_tiles(*consumed, *tiles, aka)
                                }
                                _ => false,
                            });
                            if !legal {
                                warnings.push(LegalityWarning {
                                    round_index,
                                    event_index,
                                    detail: format!("{action} by {seat:?} not in legal responses"),
                                });
                            }
                        } else {
                            gaps.push(gap(*seat, action));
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
                            // An ankan necessarily consumes all four physical copies.
                            let tiles = [0, 1, 2, 3].map(|id| kind.with_copy(id).unwrap());
                            if !options.contains(&Action::Ankan(kind))
                                || !same_tiles(*consumed, tiles, aka)
                            {
                                warnings.push(LegalityWarning {
                                    round_index,
                                    event_index,
                                    detail: format!(
                                        "ankan {kind} by {seat:?} not in legal actions"
                                    ),
                                });
                            }
                        } else {
                            gaps.push(gap(seat, "ankan"));
                        }
                    }
                    Event::AddedKan {
                        seat: actor,
                        tile: pai,
                        consumed,
                    } => {
                        let seat = *actor;
                        if let Some(options) = tracker.legal_actions(seat) {
                            calls_checked += 1;
                            let state = tracker.round().expect("legal actions require a round");
                            let melds = state.players[seat].melds.as_slice();
                            let legal = options.iter().any(|a| {
                                let Action::Kakan { tile, meld_index } = a else {
                                    return false;
                                };
                                let Some(Meld::Pon { tiles, called, .. }) = melds.get(*meld_index)
                                else {
                                    return false;
                                };
                                pai.matches_tile(*tile, aka)
                                    && same_tiles(*consumed, [*called, tiles[0], tiles[1]], aka)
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
                        } else {
                            gaps.push(gap(seat, "kakan"));
                        }
                    }
                    Event::Kita { seat: actor, tile } => {
                        let seat = *actor;
                        if let Some(options) = tracker.legal_actions(seat) {
                            calls_checked += 1;
                            if !options
                                .iter()
                                .any(|a| matches!(a, Action::Kita(t) if tile.matches_tile(*t,aka)))
                            {
                                warnings.push(LegalityWarning {
                                    round_index,
                                    event_index,
                                    detail: format!("kita by {seat:?} not in legal actions"),
                                });
                            }
                        } else {
                            gaps.push(gap(seat, "kita"));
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
                            } else {
                                gaps.push(gap(seat, "tsumo"));
                            }
                        } else if let Some(options) = tracker.response_options(seat) {
                            if !options.contains(&Response::Ron) {
                                warnings.push(LegalityWarning {
                                    round_index,
                                    event_index,
                                    detail: format!("ron by {seat:?} not in legal responses"),
                                });
                            }
                        } else {
                            gaps.push(gap(seat, "ron"));
                        }
                    }
                    _ => {}
                }

                tracker
                    .apply_observation(event)
                    .map_err(|source| RecordError::AtEvent {
                        round_index,
                        event_index,
                        source,
                    })?;
            }

            gaps.extend(pending_riichi);
            let tenpai_at_end = SeatMap::from_fn(mode, |seat| tracker.is_tenpai(seat));
            round_audits.push(RoundAudit {
                round_index,
                events_applied: round.events.len(),
                discards_checked,
                calls_checked,
                riichi_checked,
                tenpai_at_end,
                legality_warnings: warnings,
                legality_gaps: gaps,
                settlement,
            });
        }

        let continuation = round_audits
            .last()
            .and_then(|round| round.settlement.calculated.as_ref())
            .map(|settlement| &settlement.continuation);
        let game_end = audit_game_end(self, continuation);
        Ok(ReplayAudit {
            timeline: TimelineAudit::check(self, &rounds, &config),
            config,
            rounds: round_audits,
            game_end,
        })
    }

    /// Rejects timeline conflicts, legality warnings and confirmed result mismatches.
    /// Missing evidence is allowed. See [`ReplayAudit::legality_gaps`] and the
    /// settlement and game-end reports, or require [`Self::audit_verified`].
    pub fn audit_strict(&self, config: Option<GameConfig>) -> Result<ReplayAudit, RecordError> {
        let audit = self.audit(config)?;
        audit.check_strict()?;
        Ok(audit)
    }

    /// Requires full verification. Use [`VerificationError::report`] to inspect
    /// all discrepancies or missing evidence without replaying the game again.
    pub fn audit_verified(
        &self,
        config: Option<GameConfig>,
    ) -> Result<ReplayAudit, VerificationError> {
        let audit = self.audit(config).map_err(VerificationError::Audit)?;
        if let Err(error) = audit.check_strict() {
            return Err(VerificationError::Invalid {
                error,
                audit: Box::new(audit),
            });
        }
        if audit.is_fully_verified() {
            Ok(audit)
        } else {
            Err(VerificationError::Inconclusive(Box::new(audit)))
        }
    }
}

impl ReplayAudit {
    fn check_strict(&self) -> Result<(), RecordError> {
        for round in &self.rounds {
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
        if let Some(detail) = self.timeline.differences.first() {
            return Err(RecordError::invalid(detail.clone()));
        }
        if let Some(detail) = self.game_end.differences.first() {
            return Err(RecordError::invalid(format!("game end: {detail}")));
        }
        Ok(())
    }
}
