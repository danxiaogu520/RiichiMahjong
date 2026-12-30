use super::apply::RoundStart;
use super::*;
use crate::engine::GameChange;

impl EventTracker {
    /// Applies an omniscient [`GameChange`] emitted by [`crate::engine::Engine`].
    pub fn apply_game_change(&mut self, change: &GameChange) -> Result<(), TrackerError> {
        let apply = |tracker: &mut Self| tracker.consume_game_change(change);
        match change {
            GameChange::TileDrawn { .. } => self.track_draw(apply),
            GameChange::TileDiscarded { seat, .. } => self.track_discard(*seat, apply),
            _ => self.track_event(apply),
        }
    }

    fn consume_game_change(&mut self, change: &GameChange) -> Result<(), TrackerError> {
        match change {
            GameChange::RoundStarted {
                round_wind,
                kyoku,
                honba,
                points,
                riichi_sticks,
                initial_hands,
                initial_dora_indicator,
            } => {
                let mode = self.mode();
                if initial_hands.mode() != mode {
                    return Err(TrackerError::InconsistentState(
                        "round start mode mismatch".into(),
                    ));
                }
                let hands = SeatMap::from_fn(mode, |seat| {
                    if self.observer.is_none_or(|obs| obs == seat) {
                        (Some(initial_hands[seat].clone()), initial_hands[seat].len())
                    } else {
                        (None, initial_hands[seat].len())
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
            GameChange::DoraIndicatorRevealed { dora_indicator } => {
                self.apply_dora_revealed(*dora_indicator)
            }
            GameChange::TileDrawn {
                seat,
                tile,
                rinshan,
            } => {
                let visible = if self.observer.is_none_or(|obs| obs == *seat) {
                    Some(*tile)
                } else {
                    None
                };
                self.apply_tile_drawn(*seat, visible, *rinshan)
            }
            GameChange::RiichiDeclared { seat, declaration } => {
                self.apply_riichi_declared(*seat, *declaration)
            }
            GameChange::TileDiscarded {
                seat,
                discard_index,
                discard,
            } => self.apply_tile_discarded(*seat, *discard_index, discard, false),
            GameChange::RiichiEstablished {
                seat,
                kind,
                declaration,
            } => self.apply_riichi_established(*seat, *kind, *declaration),
            GameChange::IppatsuEnded { seat } => self.apply_ippatsu_ended(*seat),
            GameChange::FuritenChanged { seat, furiten } => {
                self.apply_furiten_changed(*seat, *furiten)
            }
            GameChange::ChiPonEstablished {
                seat,
                meld_index,
                meld,
                called_discard,
            } => self.apply_call_established(*seat, *meld_index, meld, *called_discard),
            GameChange::KanDeclared { seat, proposal } => {
                self.apply_kan_declared(*seat, (*proposal).into())
            }
            GameChange::KanEstablished {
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
            GameChange::KitaDeclared { seat, tile } => self.apply_kita_declared(*seat, *tile),
            GameChange::KitaEstablished { seat, tile } => self.commit_kita(*seat, *tile),
            GameChange::RoundEnded { reason, result } => self.apply_round_ended(reason, result),
            GameChange::ResponseLocked {
                window_id,
                seat,
                response,
            } => self.apply_response_locked(*window_id, *seat, response),
            GameChange::RoundReady { .. } | GameChange::GameEnded { .. } => Ok(()),
        }
    }
}
