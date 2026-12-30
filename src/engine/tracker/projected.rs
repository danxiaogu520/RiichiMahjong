use super::apply::RoundStart;
use super::*;
use crate::trace::{SeatKan, SeatVisibleChange};

impl From<SeatKan> for TrackedKan {
    fn from(value: SeatKan) -> Self {
        match value {
            SeatKan::Ankan { tiles } => Self::Ankan { tiles },
            SeatKan::Kakan {
                tile,
                meld_index,
                pon_tiles,
                pon_called,
            } => Self::Kakan {
                tile,
                meld_index,
                pon_tiles,
                pon_called,
            },
        }
    }
}

impl EventTracker {
    /// Applies a projected single-seat [`SeatVisibleChange`] without needing a wall
    /// (ideal for network clients and `RunnerHandle::watch`).
    pub fn apply_visible_change(&mut self, change: &SeatVisibleChange) -> Result<(), TrackerError> {
        let apply = |tracker: &mut Self| tracker.consume_visible_change(change);
        match change {
            SeatVisibleChange::TileDrawn { .. } => self.track_draw(apply),
            SeatVisibleChange::TileDiscarded { seat, .. } => self.track_discard(*seat, apply),
            _ => self.track_event(apply),
        }
    }

    fn consume_visible_change(&mut self, change: &SeatVisibleChange) -> Result<(), TrackerError> {
        match change {
            SeatVisibleChange::RoundStarted {
                round_wind,
                kyoku,
                honba,
                points,
                riichi_sticks,
                hand,
                concealed_counts,
                initial_dora_indicator,
            } => {
                let observer = self.observer().ok_or_else(|| {
                    TrackerError::InconsistentState(
                        "SeatVisibleChange requires an EventTracker::for_seat observer".into(),
                    )
                })?;
                let mode = self.config().mode;
                if concealed_counts.mode() != mode {
                    return Err(TrackerError::InconsistentState(
                        "round start mode mismatch".into(),
                    ));
                }
                let hands = SeatMap::from_fn(mode, |seat| {
                    if seat == observer {
                        (Some(hand.clone()), concealed_counts[seat])
                    } else {
                        (None, concealed_counts[seat])
                    }
                });
                self.start_round(RoundStart {
                    round_wind: *round_wind,
                    kyoku: *kyoku,
                    honba: *honba,
                    points: *points,
                    riichi_sticks: *riichi_sticks,
                    hands,
                    initial_dora_indicator: *initial_dora_indicator,
                    dealer: None,
                    turn: TrackedTurn::Start,
                })
            }
            SeatVisibleChange::DoraIndicatorRevealed { dora_indicator } => {
                self.apply_dora_revealed(*dora_indicator)
            }
            SeatVisibleChange::TileDrawn {
                seat,
                tile,
                rinshan,
            } => self.apply_tile_drawn(*seat, *tile, *rinshan),
            SeatVisibleChange::RiichiDeclared { seat, declaration } => {
                self.apply_riichi_declared(*seat, *declaration)
            }
            SeatVisibleChange::TileDiscarded {
                seat,
                discard_index,
                discard,
            } => self.apply_tile_discarded(*seat, *discard_index, discard, false),
            SeatVisibleChange::RiichiEstablished {
                seat,
                kind,
                declaration,
            } => self.apply_riichi_established(*seat, *kind, *declaration),
            SeatVisibleChange::IppatsuEnded { seat } => self.apply_ippatsu_ended(*seat),
            SeatVisibleChange::FuritenChanged { seat, furiten } => {
                self.apply_furiten_changed(*seat, *furiten)
            }
            SeatVisibleChange::ChiPonEstablished {
                seat,
                meld_index,
                meld,
                called_discard,
            } => self.apply_call_established(*seat, *meld_index, meld, *called_discard),
            SeatVisibleChange::KanDeclared { seat, proposal } => {
                self.apply_kan_declared(*seat, (*proposal).into())
            }
            SeatVisibleChange::KanEstablished {
                seat,
                meld_index,
                meld,
                called_discard,
            } => {
                if let Some(reference) = called_discard {
                    self.apply_call_established(*seat, *meld_index, meld, *reference)
                } else {
                    self.commit_own_kan(*seat, *meld_index, meld)
                }
            }
            SeatVisibleChange::KitaDeclared { seat, tile } => {
                self.apply_kita_declared(*seat, *tile)
            }
            SeatVisibleChange::KitaEstablished { seat, tile } => self.commit_kita(*seat, *tile),
            SeatVisibleChange::RoundEnded { reason, result } => {
                self.apply_round_ended(reason, result)
            }
            SeatVisibleChange::ResponseLocked {
                window_id,
                seat,
                response,
            } => self.apply_response_locked(*window_id, *seat, response),
            SeatVisibleChange::RoundReady { .. } | SeatVisibleChange::GameEnded { .. } => Ok(()),
        }
    }
}
