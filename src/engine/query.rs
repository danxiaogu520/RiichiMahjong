use crate::core::{Seat, SeatMap, Tile, TileType};

use super::legality::{Offer, OfferKind};
use super::state::*;

/// Inspects the next step, returning `None` for internal automatic phases (useful in single-step tests).
pub fn try_next_step(state: &GameState) -> Option<NextStep> {
    let GameStage::InRound(round) = &state.stage else {
        return Some(NextStep::Finished);
    };
    match &round.play {
        RoundPlay::AwaitWall => Some(NextStep::AwaitWall {
            window_id: WindowId::new(state.next_window_id.raw().checked_sub(1)?),
        }),
        RoundPlay::Playing {
            phase: Phase::Action(action),
            ..
        } => {
            let mut pending = SeatMap::filled(state.config.mode, false);
            *pending.get_mut(action.window.seat)? = true;
            Some(NextStep::Choose {
                window_id: action.window.window_id,
                pending,
            })
        }
        RoundPlay::Playing {
            phase: Phase::Response(response),
            ..
        } => {
            if response.window.slots.mode() != state.config.mode
                || response.window.facts.mode() != state.config.mode
                || !state.config.mode.contains_seat(response.source.seat())
            {
                return None;
            }
            let pending = SeatMap::from_fn(state.config.mode, |seat| {
                matches!(response.window.slots[seat], ResponseSlot::Pending { .. })
            });
            Some(NextStep::Choose {
                window_id: response.window.window_id,
                pending,
            })
        }
        RoundPlay::Playing { .. } => None,
    }
}

/// Alias for [`try_next_step`]. Automatic phases have no external decision.
pub use try_next_step as next_step;

pub fn options(state: &GameState, window_id: WindowId, seat: Seat) -> Option<ChoiceOptions<'_>> {
    let view = state.round_view()?;
    if !view.mode().contains_seat(seat) {
        return None;
    }
    match view.phase {
        Phase::Action(action)
            if action.window.window_id == window_id && action.window.seat == seat =>
        {
            Some(ChoiceOptions::Actions(&action.window.options))
        }
        Phase::Response(response) if response.window.window_id == window_id => {
            match response.window.slots.get(seat)? {
                ResponseSlot::Pending { options } => Some(ChoiceOptions::Responses(options)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Deduplicate physical tiles shared by discards, melds and pending offers.
/// Each tile type uses four bits, one per physical copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VisibleTiles([u8; 34]);

impl VisibleTiles {
    pub fn new() -> Self {
        Self([0; 34])
    }

    pub fn mark(&mut self, tile: Tile) {
        self.0[tile.tile_type().index()] |= 1 << tile.copy_index();
    }

    pub fn contains(&self, tile: Tile) -> bool {
        self.0[tile.tile_type().index()] & (1 << tile.copy_index()) != 0
    }

    #[cfg(feature = "record")]
    pub fn remove(&mut self, tile: Tile) -> Option<()> {
        let copies = &mut self.0[tile.tile_type().index()];
        let bit = 1 << tile.copy_index();
        let held = *copies & bit != 0;
        *copies &= !bit;
        held.then_some(())
    }

    pub fn player(
        &mut self,
        hand: Option<&crate::core::Hand>,
        melds: &crate::core::Melds,
        discards: &crate::core::Discards,
        kita: &crate::core::KitaTiles,
    ) {
        if let Some(hand) = hand {
            for &tile in hand.tiles() {
                self.mark(tile);
            }
        }
        for d in discards.as_slice() {
            self.mark(d.tile);
        }
        for meld in melds.as_slice() {
            for tile in meld.all_tiles() {
                self.mark(tile);
            }
        }
        for &tile in kita.as_slice() {
            self.mark(tile);
        }
    }

    pub(super) fn offer(&mut self, offer: Offer) {
        if let OfferKind::Ankan(tiles) = offer.kind {
            for tile in tiles {
                self.mark(tile);
            }
        } else {
            self.mark(offer.tile);
        }
    }

    fn tiles(&self) -> impl Iterator<Item = Tile> + '_ {
        TileType::all().flat_map(|kind| {
            let mask = self.0[kind.index()];
            (0..4).filter_map(move |copy| {
                if mask & (1 << copy) != 0 {
                    kind.with_copy(copy)
                } else {
                    None
                }
            })
        })
    }

    pub fn remaining(&self, tile_set: crate::core::TileSet) -> [u8; 34] {
        let mut remaining = [0; 34];
        for kind in tile_set.tile_types() {
            remaining[kind.index()] = 4 - self.count(kind);
        }
        remaining
    }

    pub fn counts(&self) -> [u8; 34] {
        self.0.map(|mask| mask.count_ones() as u8)
    }

    pub fn count(&self, kind: TileType) -> u8 {
        self.0[kind.index()].count_ones() as u8
    }
}

fn visible_set(round: &RoundView<'_>, observer: Seat) -> VisibleTiles {
    let mut seen = VisibleTiles::new();
    for &seat in round.mode().seats() {
        let p = &round.players[seat];
        seen.player(
            (seat == observer).then_some(&p.hand),
            &p.melds,
            &p.discards,
            &p.kita,
        );
    }
    for index in 0..usize::from(round.revealed_indicator_count) {
        if let Some(tile) = round.wall.dora_indicator(index) {
            seen.mark(tile);
        }
    }
    match round.phase {
        Phase::Action(ActionPhase {
            turn: ActionTurn::AfterDraw { drawn_tile, .. },
            window,
        }) if window.seat == observer => seen.mark(*drawn_tile),
        Phase::Response(response) => {
            if let Some(offer) = response.source.offer(round) {
                seen.offer(offer);
            }
            match response.source {
                ResponseSource::Kan {
                    seat, drawn_tile, ..
                }
                | ResponseSource::Kita {
                    seat, drawn_tile, ..
                } if seat == observer => seen.mark(drawn_tile),
                _ => {}
            }
        }
        Phase::End { result, .. } => {
            if let Some(details) = &result.agari {
                seen.mark(details.winning_tile);
                for &tile in &details.ura_indicators {
                    seen.mark(tile);
                }
            }
            for hand in result.revealed_hands.values().flatten() {
                for &tile in hand.tiles() {
                    seen.mark(tile);
                }
            }
        }
        _ => {}
    }
    seen
}

/// Returns all tiles visible to `seat`, sorted by physical tile ID.
/// Returns `None` while awaiting a wall, after match end, or if `seat` is inactive in this mode.
pub fn visible_tiles(state: &GameState, observer: Seat) -> Option<Vec<Tile>> {
    let view = state.round_view()?;
    if !view.mode().contains_seat(observer) {
        return None;
    }
    let seen = visible_set(&view, observer);
    Some(seen.tiles().collect())
}

/// Counts remaining unseen tiles per [`TileType::index()`] from `seat`'s perspective,
/// including opponents' concealed hands, unrevealed dead wall, and live wall.
/// Excluded `2m..=8m` slots in 3-player mode are always `0`.
pub fn remaining_invisible(state: &GameState, observer: Seat) -> Option<[u8; 34]> {
    let view = state.round_view()?;
    if !view.mode().contains_seat(observer) {
        return None;
    }
    Some(visible_set(&view, observer).remaining(view.mode().tile_set()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Action, Discard, DiscardKind, GameMode, Meld, MeldRef, Response, TileType};
    use crate::engine::lock_response;
    use crate::engine::test_support::*;
    use crate::rules::{GameConfig, GameLength};

    #[test]
    fn visible_copies_are_unique_and_sorted_by_physical_id() {
        let mut seen = VisibleTiles::new();
        let mut expected = Vec::new();
        for kind in TileType::all() {
            for copy in 0..4 {
                if (kind.index() + usize::from(copy)) % 3 != 0 {
                    expected.push(kind.with_copy(copy).unwrap());
                }
            }
        }
        for &tile in expected.iter().rev() {
            seen.mark(tile);
            seen.mark(tile);
        }
        assert_eq!(seen.tiles().collect::<Vec<_>>(), expected);
        let counts = seen.counts();
        for kind in TileType::all() {
            let n = expected.iter().filter(|t| t.tile_type() == kind).count() as u8;
            assert_eq!(counts[kind.index()], n);
            assert_eq!(seen.count(kind), n);
        }
        #[cfg(feature = "record")]
        for tile in expected {
            assert_eq!(seen.remove(tile), Some(()));
            assert_eq!(seen.remove(tile), None);
            assert!(!seen.contains(tile));
        }
    }

    #[test]
    fn options_use_window_and_seat_and_stop_after_lock() {
        let mut game = playing();
        assert_eq!(next_step(&game), None);
        assert_eq!(try_next_step(&game), None);
        let id = WindowId::new(17);
        let mut window = ResponseWindow {
            window_id: id,
            facts: SeatMap::filled(GameMode::FourPlayer, ResponseFacts::default()),
            slots: SeatMap::from_fn(GameMode::FourPlayer, |_| ResponseSlot::Ineligible),
        };
        for seat in [Seat::SOUTH, Seat::WEST] {
            window.slots[seat] = ResponseSlot::Pending {
                options: vec![Response::Ron, Response::Pass],
            };
        }
        lock_response(&mut window, Seat::SOUTH, Response::Pass).unwrap();
        set_phase(
            &mut game,
            Phase::Response(ResponsePhase {
                source: ResponseSource::Discard {
                    seat: Seat::EAST,
                    discard_index: 0,
                    origin: DiscardOrigin::AfterCall,
                    pending_riichi: None,
                },
                window,
            }),
        );
        assert_eq!(
            next_step(&game).unwrap(),
            NextStep::Choose {
                window_id: id,
                pending: SeatMap::new_four([false, false, true, false])
            }
        );
        assert_eq!(options(&game, id, Seat::SOUTH), None);
        assert_eq!(options(&game, WindowId::new(16), Seat::WEST), None);
        assert_eq!(
            options(&game, id, Seat::WEST),
            Some(ChoiceOptions::Responses(&[Response::Ron, Response::Pass]))
        );
    }

    #[test]
    fn called_tile_is_counted_once_and_private_draw_is_only_visible_to_owner() {
        let mut game = playing();
        let kind = TileType::MAN_5;
        let called = tile(kind, 0);
        let discard = Discard {
            tile: called,
            kind: DiscardKind::Tedashi,
            called_by: Some(MeldRef {
                seat: Seat::SOUTH,
                meld_index: 0,
            }),
        };
        set_player(&mut game, Seat::EAST, player("1p", vec![], vec![discard]));
        let pon = Meld::Pon {
            tiles: [tile(kind, 1), tile(kind, 2)],
            called,
            from: Seat::EAST,
        };
        set_player(&mut game, Seat::SOUTH, player("2s", vec![pon], vec![]));
        let drawn = tile(kind, 3);
        let id = WindowId::new(30);
        set_phase(
            &mut game,
            Phase::Action(ActionPhase {
                turn: ActionTurn::AfterDraw {
                    drawn_tile: drawn,
                    rinshan: false,
                    rinshan_pao: None,
                },
                window: ActionWindow {
                    window_id: id,
                    seat: Seat::SOUTH,
                    options: vec![Action::Discard(drawn)],
                },
            }),
        );

        let east = visible_tiles(&game, Seat::EAST).unwrap();
        let south = visible_tiles(&game, Seat::SOUTH).unwrap();
        assert_eq!(east.iter().filter(|&&t| t == called).count(), 1);
        assert!(!east.contains(&drawn));
        assert!(south.contains(&drawn));
        assert!(!east.contains(&tile(TileType::SOU_2, 0)));
        assert!(!south.contains(&tile(TileType::PIN_1, 0)));
        assert_eq!(
            remaining_invisible(&game, Seat::EAST).unwrap()[kind.index()],
            1
        );
        assert_eq!(
            remaining_invisible(&game, Seat::SOUTH).unwrap()[kind.index()],
            0
        );

        let view = game.round_view().unwrap();
        assert!(east.contains(&view.wall.dora_indicator(0).unwrap()));
        assert!(!east.contains(&view.wall.dora_indicator(1).unwrap()));
        assert!(!east.contains(&view.wall.ura_indicator(0).unwrap()));
        assert_eq!(options(&game, id, Seat::EAST), None);
        assert_eq!(
            options(&game, id, Seat::SOUTH),
            Some(ChoiceOptions::Actions(&[Action::Discard(drawn)]))
        );
    }

    #[test]
    fn pending_kakan_exposes_the_added_tile_and_keeps_an_unrelated_draw_private() {
        let mut game = playing();
        let added = tile(TileType::MAN_6, 3);
        let drawn = tile(TileType::PIN_2, 1);
        set_phase(
            &mut game,
            Phase::Response(ResponsePhase {
                source: ResponseSource::Kan {
                    seat: Seat::SOUTH,
                    drawn_tile: drawn,
                    rinshan: false,
                    proposal: KanProposal::Kakan {
                        tile: added,
                        meld_index: 0,
                        pon_tiles: [tile(TileType::MAN_6, 0), tile(TileType::MAN_6, 1)],
                        pon_called: tile(TileType::MAN_6, 2),
                    },
                },
                window: ResponseWindow {
                    window_id: WindowId::new(8),
                    slots: SeatMap::from_fn(GameMode::FourPlayer, |_| ResponseSlot::Ineligible),
                    facts: SeatMap::filled(GameMode::FourPlayer, ResponseFacts::default()),
                },
            }),
        );
        let west = visible_tiles(&game, Seat::WEST).unwrap();
        assert!(west.contains(&added));
        assert!(!west.contains(&drawn));
        assert!(visible_tiles(&game, Seat::SOUTH).unwrap().contains(&drawn));
    }

    #[test]
    fn malformed_round_and_inactive_seats_return_none() {
        use crate::algorithm::AgariMethod;
        use crate::engine::{action_window, agari_context, response_window};

        let mut game = playing_sanma();
        let view = game.round_view().unwrap();
        let turn = ActionTurn::AfterCall { forbidden: vec![] };
        let id = WindowId::new(9);
        assert!(view.player(Seat::NORTH).is_none());
        assert!(action_window(&view, id, Seat::NORTH, &turn).is_none());
        assert!(agari_context(&view, Seat::NORTH, AgariMethod::Ron).is_none());
        let source = ResponseSource::Kita {
            seat: Seat::NORTH,
            tile: tile(TileType::NORTH, 0),
            drawn_tile: tile(TileType::PIN_1, 0),
            rinshan: false,
        };
        assert!(response_window(&view, id, &source).is_none());
        assert!(source.agari_method(&view, Seat::EAST).is_none());
        set_phase(
            &mut game,
            Phase::Action(ActionPhase {
                turn,
                window: ActionWindow {
                    window_id: id,
                    seat: Seat::NORTH,
                    options: vec![],
                },
            }),
        );
        assert_eq!(next_step(&game), None);
        let GameStage::InRound(round) = &mut game.stage else {
            unreachable!()
        };
        round.kyoku = 0;
        assert!(game.round_view().is_none());
    }

    #[test]
    fn sanma_visibility_hides_unrelated_draw_exposes_kita_and_zeroes_excluded_manzu() {
        let mut game = playing_sanma();
        let kita_tile = tile(TileType::NORTH, 0);
        let drawn = tile(TileType::PIN_2, 1);
        set_phase(
            &mut game,
            Phase::Response(ResponsePhase {
                source: ResponseSource::Kita {
                    seat: Seat::SOUTH,
                    drawn_tile: drawn,
                    rinshan: false,
                    tile: kita_tile,
                },
                window: ResponseWindow {
                    window_id: WindowId::new(9),
                    slots: SeatMap::from_fn(GameMode::ThreePlayer, |_| ResponseSlot::Ineligible),
                    facts: SeatMap::filled(GameMode::ThreePlayer, ResponseFacts::default()),
                },
            }),
        );

        assert!(visible_tiles(&game, Seat::NORTH).is_none());
        assert!(remaining_invisible(&game, Seat::NORTH).is_none());
        assert!(options(&game, WindowId::new(9), Seat::NORTH).is_none());

        let west = visible_tiles(&game, Seat::WEST).unwrap();
        assert!(west.contains(&kita_tile));
        assert!(!west.contains(&drawn));
        assert!(visible_tiles(&game, Seat::SOUTH).unwrap().contains(&drawn));

        let rem = remaining_invisible(&game, Seat::WEST).unwrap();
        for &count in &rem[1..8] {
            assert_eq!(count, 0, "2m..8m must have 0 remaining in 3P");
        }
        assert_eq!(rem[TileType::NORTH.index()], 3);
    }

    #[test]
    fn awaiting_wall_has_no_visible_table() {
        let game = GameState::new(GameConfig::tenhou(
            GameMode::FourPlayer,
            GameLength::Hanchan,
        ))
        .unwrap();
        assert!(visible_tiles(&game, Seat::EAST).is_none());
        assert!(remaining_invisible(&game, Seat::EAST).is_none());
        assert!(options(&game, WindowId::new(1), Seat::EAST).is_none());
    }
}
