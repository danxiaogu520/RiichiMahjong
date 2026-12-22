use super::*;
#[cfg(feature = "record")]
use crate::core::Action;
#[cfg(feature = "record")]
use crate::engine::{Choice, ChoiceOptions, Engine, GameMessage, NextStep};
#[cfg(feature = "record")]
use crate::engine_log::project_changes;
#[cfg(feature = "record")]
use crate::record::{Event, TileFace};
use crate::rules::GameLength;

#[cfg(feature = "record")]
#[test]
fn seat_tracker_matches_engine_options_and_shanten_without_a_wall() {
    let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Tonpuu);
    let mut engine = Engine::new(config.clone()).unwrap();
    let mut omni = EventTracker::new(config.clone()).unwrap();
    let mut south_client = EventTracker::for_seat(config, Seat::SOUTH).unwrap();

    let order: [Tile; 136] = std::array::from_fn(|i| Tile::from_id(i as u8).unwrap());
    let wall = crate::core::Wall::new(order).unwrap();
    let NextStep::AwaitWall { window_id } = engine.next() else {
        unreachable!()
    };
    let step = engine.submit(GameMessage::Wall { window_id, wall });
    for c in &step.changes {
        omni.apply_game_change(c).unwrap();
    }
    for vc in project_changes(&step.changes, Seat::SOUTH) {
        south_client.apply_visible_change(&vc).unwrap();
    }

    // 前 12 步每一步都核对无牌山 tracker 的合法动作/响应与 Engine::options 完全一致！
    for _ in 0..12 {
        let NextStep::Choose { window_id, pending } = engine.next() else {
            break;
        };
        let seat = GameMode::FourPlayer
            .seats()
            .iter()
            .copied()
            .find(|&s| pending[s])
            .unwrap();
        let engine_opts = engine.options(window_id, seat).unwrap();
        let chosen = match engine_opts {
            ChoiceOptions::Actions(opts) => {
                let tracked = omni.legal_actions(seat).expect("omni legal actions");
                assert_eq!(tracked, opts);
                if seat == Seat::SOUTH {
                    assert_eq!(south_client.legal_actions(Seat::SOUTH).unwrap(), opts);
                    assert!(south_client.shanten(Seat::SOUTH).is_some());
                    assert!(south_client.shanten(Seat::EAST).is_none());
                }
                let discard = opts
                    .iter()
                    .find(|a| matches!(a, Action::Discard(_)))
                    .unwrap()
                    .clone();
                Choice::Action(discard)
            }
            ChoiceOptions::Responses(opts) => {
                let tracked = omni.legal_responses(seat).expect("omni legal responses");
                assert_eq!(tracked, opts);
                if seat == Seat::SOUTH {
                    assert_eq!(south_client.legal_responses(Seat::SOUTH).unwrap(), opts);
                }
                Choice::Response(Response::Pass)
            }
        };
        let step = engine.submit(GameMessage::Choose {
            window_id,
            seat,
            choice: chosen,
        });
        for c in &step.changes {
            omni.apply_game_change(c).unwrap();
        }
        for vc in project_changes(&step.changes, Seat::SOUTH) {
            south_client.apply_visible_change(&vc).unwrap();
        }
    }
    // 可见牌剩余计数合法且在 0..=4 范围内。
    for kind in TileType::all() {
        assert!(south_client.remaining_invisible(kind).unwrap() <= 4);
    }
}

#[test]
fn rejected_discard_keeps_partial_hand_and_all_tracker_state() {
    let mode = GameMode::FourPlayer;
    let config = GameConfig::tenhou(mode, GameLength::Tonpuu);
    let mut tracker = EventTracker::for_seat(config, Seat::EAST).unwrap();
    let tile = TileFace {
        kind: TileType::MAN_1,
        red: false,
        copy: None,
    };
    let mut hands = SeatMap::from_fn(mode, |_| vec![None; 13]);
    hands[Seat::EAST][0] = Some(tile);
    tracker
        .apply_observation(&Event::RoundStarted {
            round_wind: TileType::EAST,
            indicator: TileFace {
                kind: TileType::WEST,
                ..tile
            },
            kyoku: 1,
            honba: 0,
            riichi_sticks: 0,
            dealer: Seat::EAST,
            points: SeatMap::filled(mode, 25000),
            hands,
        })
        .unwrap();

    let discard = Event::Discard {
        seat: Seat::EAST,
        tile,
        tsumogiri: Some(false),
    };
    let before = tracker.clone();
    assert!(matches!(
        tracker.apply_observation(&discard),
        Err(TrackerError::InconsistentState(_))
    ));
    assert_eq!(tracker, before);

    tracker
        .apply_observation(&Event::Draw {
            seat: Seat::EAST,
            tile: None,
        })
        .unwrap();
    tracker.apply_observation(&discard).unwrap();
    assert!(tracker.round().unwrap().players[Seat::EAST]
        .partial
        .is_empty());
}

#[cfg(feature = "record")]
#[test]
fn observations_reject_a_fifth_copy() {
    let mode = GameMode::FourPlayer;
    let config = GameConfig::tenhou(mode, GameLength::Tonpuu);
    let mut tracker = EventTracker::new(config).unwrap();
    let tile = TileFace {
        copy: None,
        kind: TileType::MAN_1,
        red: false,
    };
    let mut hands = SeatMap::from_fn(mode, |_| vec![None; 13]);
    hands[Seat::EAST][..3].fill(Some(tile));
    tracker
        .apply_observation(&Event::RoundStarted {
            round_wind: TileType::EAST,
            indicator: tile,
            kyoku: 1,
            honba: 0,
            riichi_sticks: 0,
            dealer: Seat::EAST,
            points: SeatMap::filled(mode, 25000),
            hands,
        })
        .unwrap();
    let err = tracker
        .apply_observation(&Event::Draw {
            seat: Seat::EAST,
            tile: Some(tile),
        })
        .unwrap_err();
    assert_eq!(err, TrackerError::TileExhausted(TileType::MAN_1));
}
