use crate::core::{Seat, SeatMap, Tile, TileType};

use super::state::*;

/// Inspects the next step, returning `None` for internal automatic phases (useful in single-step tests).
pub fn try_next_step(state: &GameState) -> Option<NextStep> {
    let GameStage::InRound(round) = &state.stage else { return Some(NextStep::Finished) };
    match &round.play {
        RoundPlay::AwaitWall => Some(NextStep::AwaitWall {
            window_id: WindowId::new(state.next_window_id.raw().checked_sub(1)?),
        }),
        RoundPlay::Playing { phase: Phase::Action(action), .. } => {
            let mut pending = SeatMap::filled(state.config.mode, false);
            pending[action.window.seat] = true;
            Some(NextStep::Choose { window_id: action.window.window_id, pending })
        }
        RoundPlay::Playing { phase: Phase::Response(response), .. } => {
            let pending = SeatMap::from_fn(state.config.mode, |seat| {
                matches!(response.window.slots[seat], ResponseSlot::Pending { .. })
            });
            Some(NextStep::Choose { window_id: response.window.window_id, pending })
        }
        RoundPlay::Playing { .. } => None,
    }
}

/// Returns the next external decision required from a stable state after initialization or [`super::Engine::submit`].
pub fn next_step(state: &GameState) -> NextStep {
    try_next_step(state).expect("automatic engine phases must advance before querying next_step")
}

pub fn options(state: &GameState, window_id: WindowId, seat: Seat) -> Option<ChoiceOptions<'_>> {
    let view = state.round_view()?;
    if !view.mode().contains_seat(seat) {
        return None;
    }
    match view.phase {
        Phase::Action(action) if action.window.window_id == window_id && action.window.seat == seat => {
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

fn visible_set(round: &RoundView<'_>, observer: Seat) -> [bool; 136] {
    let mut seen = [false; 136];
    let mut mark = |tile: Tile| seen[usize::from(tile.id())] = true;

    for &tile in round.player(observer).hand.tiles() {
        mark(tile);
    }
    for player in round.players.values() {
        for discard in player.discards.as_slice() {
            mark(discard.tile);
        }
        for meld in player.melds.as_slice() {
            for tile in meld.all_tiles() {
                mark(tile);
            }
        }
        for &tile in player.kita.as_slice() {
            mark(tile);
        }
    }
    for index in 0..usize::from(round.revealed_indicator_count) {
        if let Some(tile) = round.wall.dora_indicator(index) {
            mark(tile);
        }
    }

    match round.phase {
        Phase::Action(ActionPhase {
            turn: ActionTurn::AfterDraw { drawn_tile, .. }, window,
        }) if window.seat == observer => mark(*drawn_tile),
        Phase::Response(ResponsePhase {
            source: ResponseSource::Kan { seat, drawn_tile, proposal, .. }, ..
        }) => {
            if *seat == observer {
                mark(*drawn_tile);
            }
            match proposal {
                KanProposal::Kakan { tile, .. } => mark(*tile),
                // 宣告暗杠已公开牌种，该牌种的四个副本均可确定。
                KanProposal::Ankan { tiles, .. } => {
                    for &tile in tiles {
                        mark(tile);
                    }
                }
            }
        }
        Phase::Response(ResponsePhase {
            source: ResponseSource::Kita { seat, drawn_tile, tile, .. }, ..
        }) => {
            if *seat == observer {
                mark(*drawn_tile);
            }
            mark(*tile);
        }
        Phase::End { result, .. } => {
            if let Some(details) = &result.agari {
                mark(details.winning_tile);
                for &tile in &details.ura_indicators {
                    mark(tile);
                }
            }
            for hand in result.revealed_hands.values().flatten() {
                for &tile in hand.tiles() {
                    mark(tile);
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
    Some((0u8..136).filter(|&id| seen[usize::from(id)]).filter_map(Tile::from_id).collect())
}

/// Counts remaining unseen tiles per [`TileType::index()`] from `seat`'s perspective,
/// including opponents' concealed hands, unrevealed dead wall, and live wall.
/// Excluded `2m..=8m` slots in 3-player mode are always `0`.
pub fn remaining_invisible(state: &GameState, observer: Seat) -> Option<[u8; 34]> {
    let view = state.round_view()?;
    if !view.mode().contains_seat(observer) {
        return None;
    }
    let tile_set = view.mode().tile_set();
    let visible = visible_tiles(state, observer)?;
    let mut remaining = std::array::from_fn(|index| {
        let kind = TileType::from_index(index as u8).expect("valid tile type index");
        if tile_set.contains_type(kind) { 4 } else { 0 }
    });
    for tile in visible {
        remaining[tile.tile_type().index()] -= 1;
    }
    Some(remaining)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Action, Discard, DiscardKind, GameMode, Meld, MeldRef, Response, TileType};
    use crate::engine::lock_response;
    use crate::engine::test_support::*;
    use crate::rules::{GameConfig, GameLength};

    #[test]
    fn options_use_window_and_seat_and_stop_after_lock() {
        let mut game = playing();
        assert_eq!(try_next_step(&game), None);
        let id = WindowId::new(17);
        let mut window = ResponseWindow {
            window_id: id,
            facts: SeatMap::filled(GameMode::FourPlayer, ResponseFacts::default()),
            slots: SeatMap::from_fn(GameMode::FourPlayer, |_| ResponseSlot::Ineligible),
        };
        for seat in [Seat::SOUTH, Seat::WEST] {
            window.slots[seat] = ResponseSlot::Pending { options: vec![Response::Ron, Response::Pass] };
        }
        lock_response(&mut window, Seat::SOUTH, Response::Pass).unwrap();
        set_phase(&mut game, Phase::Response(ResponsePhase {
            source: ResponseSource::Discard {
                seat: Seat::EAST, discard_index: 0, origin: DiscardOrigin::AfterCall, pending_riichi: None,
            },
            window,
        }));
        assert_eq!(
            next_step(&game),
            NextStep::Choose { window_id: id, pending: SeatMap::new_four([false, false, true, false]) }
        );
        assert_eq!(options(&game, id, Seat::SOUTH), None);
        assert_eq!(options(&game, WindowId::new(16), Seat::WEST), None);
        assert_eq!(options(&game, id, Seat::WEST), Some(ChoiceOptions::Responses(&[Response::Ron, Response::Pass])));
    }

    #[test]
    fn called_tile_is_counted_once_and_private_draw_is_only_visible_to_owner() {
        let mut game = playing();
        let kind = TileType::MAN_5;
        let called = tile(kind, 0);
        let discard = Discard {
            tile: called, kind: DiscardKind::Tedashi,
            called_by: Some(MeldRef { seat: Seat::SOUTH, meld_index: 0 }),
        };
        set_player(&mut game, Seat::EAST, player("1p", vec![], vec![discard]));
        let pon = Meld::Pon { tiles: [tile(kind, 1), tile(kind, 2)], called, from: Seat::EAST };
        set_player(&mut game, Seat::SOUTH, player("2s", vec![pon], vec![]));
        let drawn = tile(kind, 3);
        let id = WindowId::new(30);
        set_phase(&mut game, Phase::Action(ActionPhase {
            turn: ActionTurn::AfterDraw { drawn_tile: drawn, rinshan: false, rinshan_pao: None },
            window: ActionWindow { window_id: id, seat: Seat::SOUTH, options: vec![Action::Discard(drawn)] },
        }));

        let east = visible_tiles(&game, Seat::EAST).unwrap();
        let south = visible_tiles(&game, Seat::SOUTH).unwrap();
        assert_eq!(east.iter().filter(|&&t| t == called).count(), 1);
        assert!(!east.contains(&drawn));
        assert!(south.contains(&drawn));
        assert!(!east.contains(&tile(TileType::SOU_2, 0)));
        assert!(!south.contains(&tile(TileType::PIN_1, 0)));
        assert_eq!(remaining_invisible(&game, Seat::EAST).unwrap()[kind.index()], 1);
        assert_eq!(remaining_invisible(&game, Seat::SOUTH).unwrap()[kind.index()], 0);

        let view = game.round_view().unwrap();
        assert!(east.contains(&view.wall.dora_indicator(0).unwrap()));
        assert!(!east.contains(&view.wall.dora_indicator(1).unwrap()));
        assert!(!east.contains(&view.wall.ura_indicator(0).unwrap()));
        assert_eq!(options(&game, id, Seat::EAST), None);
        assert_eq!(options(&game, id, Seat::SOUTH), Some(ChoiceOptions::Actions(&[Action::Discard(drawn)])));
    }

    #[test]
    fn pending_kakan_exposes_the_added_tile_and_keeps_an_unrelated_draw_private() {
        let mut game = playing();
        let added = tile(TileType::MAN_6, 3);
        let drawn = tile(TileType::PIN_2, 1);
        set_phase(&mut game, Phase::Response(ResponsePhase {
            source: ResponseSource::Kan {
                seat: Seat::SOUTH, drawn_tile: drawn, rinshan: false,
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
        }));
        let west = visible_tiles(&game, Seat::WEST).unwrap();
        assert!(west.contains(&added));
        assert!(!west.contains(&drawn));
        assert!(visible_tiles(&game, Seat::SOUTH).unwrap().contains(&drawn));
    }

    #[test]
    fn sanma_visibility_hides_unrelated_draw_exposes_kita_and_zeroes_excluded_manzu() {
        let mut game = playing_sanma();
        let kita_tile = tile(TileType::NORTH, 0);
        let drawn = tile(TileType::PIN_2, 1);
        set_phase(&mut game, Phase::Response(ResponsePhase {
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
        }));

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
        let game = GameState::new(GameConfig::tenhou(GameMode::FourPlayer, GameLength::Hanchan))
            .unwrap();
        assert!(visible_tiles(&game, Seat::EAST).is_none());
        assert!(remaining_invisible(&game, Seat::EAST).is_none());
        assert!(options(&game, WindowId::new(1), Seat::EAST).is_none());
    }
}
