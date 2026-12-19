use super::*;
#[cfg(feature = "record")]
use crate::core::Action;
#[cfg(feature = "record")]
use crate::engine::{Choice, ChoiceOptions, Engine, GameMessage, NextStep};
#[cfg(feature = "mjai")]
use crate::mjai::Event;
#[cfg(feature = "record")]
use crate::record::project_changes;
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

#[cfg(feature = "mjai")]
#[test]
fn mjai_tracker_detects_fifth_tile_copy_violation() {
    let config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Tonpuu);
    let mut tracker = EventTracker::new(config).unwrap();
    tracker
        .apply_mjai_event(&Event::StartKyoku {
            bakaze: "E".into(),
            dora_marker: "1m".into(),
            kyoku: 1,
            honba: 0,
            kyotaku: 0,
            oya: 0,
            scores: vec![25000; 4],
            tehais: vec![
                vec!["1m".into(), "1m".into(), "1m".into()],
                vec!["?".into(); 13],
                vec!["?".into(); 13],
                vec!["?".into(); 13],
            ],
        })
        .unwrap();
    // 1m 已出现 4 张（宝牌指示牌 1 张 + 东家 3 张），再摸第 5 张 1m 必须报错！
    let err = tracker
        .apply_mjai_event(&Event::Tsumo {
            actor: 0,
            pai: "1m".into(),
        })
        .unwrap_err();
    assert_eq!(err, TrackerError::TileExhausted(TileType::MAN_1));
}
