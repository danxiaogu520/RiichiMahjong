#![cfg(feature = "record")]

use riichi_mahjong::core::{Action, GameMode, Response, Seat, SeatMap, Wall};
use riichi_mahjong::engine::{
    remaining_invisible, Choice, ChoiceOptions, Engine, EventTracker, GameChange, GameMessage,
    NextStep, Phase, ResponseSlot, TrackedResponse,
};
use riichi_mahjong::engine_log::project_changes;
use riichi_mahjong::rules::{GameConfig, GameLength};

#[test]
fn declarations_are_public_before_replacement() {
    for mode in [GameMode::ThreePlayer, GameMode::FourPlayer] {
        let mut tracker =
            EventTracker::for_seat(GameConfig::majsoul(mode, GameLength::Tonpuu), Seat::SOUTH)
                .unwrap();
        let mut engine = Engine::new(tracker.config().clone()).unwrap();
        let NextStep::AwaitWall { window_id } = engine.next() else {
            unreachable!()
        };
        let wall = Wall::new_for_mode(mode, mode.tile_set().tiles().collect::<Vec<_>>()).unwrap();
        let changes = engine.submit(GameMessage::Wall { window_id, wall }).changes;
        for change in project_changes(&changes, Seat::SOUTH) {
            tracker.apply_visible_change(&change).unwrap();
        }
        let kind = mode
            .tile_set()
            .tile_types()
            .find(|&k| tracker.remaining_invisible(k) == Some(4))
            .unwrap();
        let before = tracker.visible_counts();
        let invalid = SeatVisibleChange::TileDiscarded {
            seat: Seat::EAST,
            discard_index: 99,
            discard: riichi_mahjong::core::Discard {
                tile: kind.with_copy(0).unwrap(),
                kind: riichi_mahjong::core::DiscardKind::Tedashi,
                called_by: None,
            },
        };
        assert!(tracker.apply_visible_change(&invalid).is_err());
        assert_eq!(tracker.visible_counts(), before);
        let tiles = std::array::from_fn(|i| kind.with_copy(i as u8).unwrap());
        use riichi_mahjong::engine_log::{SeatKan, SeatVisibleChange};
        if mode == GameMode::ThreePlayer {
            let mut kita_tracker = tracker.clone();
            let north = riichi_mahjong::core::TileType::NORTH;
            let before = tracker.remaining_invisible(north).unwrap();
            let tile = (0..4)
                .map(|i| north.with_copy(i).unwrap())
                .find(|t| {
                    !riichi_mahjong::engine::visible_tiles(engine.state(), Seat::SOUTH)
                        .unwrap()
                        .contains(t)
                })
                .unwrap();
            kita_tracker
                .apply_visible_change(&SeatVisibleChange::KitaDeclared {
                    seat: Seat::EAST,
                    tile,
                })
                .unwrap();
            assert_eq!(kita_tracker.remaining_invisible(north), Some(before - 1));
            let view = kita_tracker.view_for(Seat::SOUTH).unwrap();
            assert_eq!(
                view.remaining_invisible().unwrap()[north.index()],
                before - 1
            );
        }
        tracker
            .apply_visible_change(&SeatVisibleChange::KanDeclared {
                seat: Seat::EAST,
                proposal: SeatKan::Ankan { tiles },
            })
            .unwrap();
        assert_eq!(tracker.remaining_invisible(kind), Some(0));
        let view = tracker.view_for(Seat::SOUTH).unwrap();
        assert_eq!(view.remaining_invisible().unwrap()[kind.index()], 0);
    }
}

// Replay the same complete hand through all observers. Prefer calls and declarations
// so this also exercises non-draw turns, replacement draws and pass inference.
#[test]
fn every_observer_agrees_at_each_decision() {
    let mut seed = 42u64;
    let mut index = |len: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize % len
    };
    for mode in [GameMode::ThreePlayer, GameMode::FourPlayer] {
        for config in [
            GameConfig::majsoul,
            GameConfig::tenhou,
            GameConfig::riichi_city,
        ]
        .into_iter()
        .cycle()
        .take(24)
        {
            let config = config(mode, GameLength::Tonpuu);
            let mut engine = Engine::new(config.clone()).unwrap();
            let mut all = EventTracker::new(config.clone()).unwrap();
            let mut clients = SeatMap::from_fn(mode, |seat| {
                EventTracker::for_seat(config.clone(), seat).unwrap()
            });
            let mut tiles = mode.tile_set().tiles().collect::<Vec<_>>();
            for i in (1..tiles.len()).rev() {
                tiles.swap(i, index(i + 1));
            }
            let wall = Wall::new_for_mode(mode, tiles).unwrap();
            let NextStep::AwaitWall { window_id } = engine.next() else {
                unreachable!()
            };
            let mut step = engine.submit(GameMessage::Wall { window_id, wall });
            for turn in 0..500 {
                for change in &step.changes {
                    all.apply_game_change(change).unwrap();
                }
                for &seat in mode.seats() {
                    for change in project_changes(&step.changes, seat) {
                        clients[seat].apply_visible_change(&change).unwrap();
                    }
                    assert_eq!(clients[seat].points(), all.points());
                }
                if step
                    .changes
                    .iter()
                    .any(|c| matches!(c, GameChange::RoundEnded { .. }))
                {
                    assert_eq!(all.points(), &engine.state().points);
                    break;
                }
                assert!(turn < 499);
                let NextStep::Choose { window_id, pending } = engine.next() else {
                    unreachable!()
                };
                let view = engine.state().round_view().unwrap();
                let mut choices = vec![];
                for &seat in mode.seats() {
                    let client = &clients[seat];
                    let unseen = remaining_invisible(engine.state(), seat).unwrap();
                    assert_eq!(
                        engine.view_for(seat).unwrap().remaining_invisible(),
                        Some(unseen)
                    );
                    for tracker in [&all, client] {
                        assert_eq!(
                            tracker.view_for(seat).unwrap().remaining_invisible(),
                            Some(unseen)
                        );
                    }
                    let counts = client.visible_counts().unwrap();
                    for kind in mode.tile_set().tile_types() {
                        assert_eq!(client.remaining_invisible(kind), Some(unseen[kind.index()]));
                        assert_eq!(
                            4 - counts[kind.index()],
                            unseen[kind.index()],
                            "{seat:?} {kind:?} turn {turn}"
                        );
                    }
                    let expected = match view.phase {
                        Phase::Response(phase) if phase.source.seat() != seat => {
                            match &phase.window.slots[seat] {
                                ResponseSlot::Ineligible => TrackedResponse::Ineligible,
                                ResponseSlot::Pending { options } => {
                                    TrackedResponse::Pending(options.clone())
                                }
                                ResponseSlot::Locked(response) => TrackedResponse::Locked {
                                    window_id,
                                    response: response.clone(),
                                },
                            }
                        }
                        _ => TrackedResponse::NotApplicable,
                    };
                    for tracker in [&all, client] {
                        assert_eq!(tracker.response_status(seat), expected);
                        let round = tracker.round().unwrap();
                        assert_eq!(round.live_remaining, view.wall.live_remaining());
                        assert_eq!(round.rinshan_remaining, view.wall.rinshan_remaining());
                        assert_eq!(tracker.points(), view.points);
                        assert_eq!(tracker.riichi_sticks(), view.riichi_sticks);
                        let p = &round.players[seat];
                        let actual = view.player(seat).unwrap();
                        assert_eq!(p.furiten, actual.furiten);
                        assert_eq!(p.riichi, actual.riichi);
                        assert_eq!(p.discards, actual.discards);
                        assert_eq!(p.melds, actual.melds);
                        assert_eq!(p.kita, actual.kita);
                        assert_eq!(p.hand.as_ref(), Some(&actual.hand));
                    }
                    if !pending[seat] {
                        continue;
                    }
                    let choice = match engine.options(window_id, seat).unwrap() {
                        ChoiceOptions::Actions(opts) => {
                            for tracker in [&all, client] {
                                assert_eq!(tracker.legal_actions(seat).unwrap(), opts);
                            }
                            let special = opts.iter().find(|a| !matches!(a, Action::Discard(_)));
                            Choice::Action(special.unwrap_or(&opts[index(opts.len())]).clone())
                        }
                        ChoiceOptions::Responses(opts) => {
                            for tracker in [&all, client] {
                                assert_eq!(tracker.legal_responses(seat).unwrap(), opts);
                            }
                            let option = if index(4) == 0 {
                                Response::Pass
                            } else {
                                opts[0].clone()
                            };
                            Choice::Response(option)
                        }
                    };
                    choices.push((seat, choice));
                }
                let (seat, choice) = choices.swap_remove(index(choices.len()));
                step = engine.submit(GameMessage::Choose {
                    window_id,
                    seat,
                    choice,
                });
            }
        }
    }
}
