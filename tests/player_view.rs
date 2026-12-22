use riichi_mahjong::{
    bot::{EfficiencyBot, RandomBot, TsumogiriBot},
    core::{GameMode, Seat, Wall},
    engine::{Choice, Engine, EventTracker, GameMessage, LegalOptions, NextStep, SubmitStatus},
    rules::{GameConfig, GameLength},
};

#[test]
fn efficiency_bot_keeps_red_fives_and_counts_discards_as_visible() {
    use riichi_mahjong::core::{Action, Hand, SeatMap, TileType};
    use riichi_mahjong::engine::{GameChange, RiichiSticks};

    let mode = GameMode::ThreePlayer;
    let config = GameConfig::majsoul(mode, GameLength::Tonpuu);
    let mut tracker = EventTracker::for_seat(config, Seat::EAST).unwrap();
    assert!(tracker
        .view_for(Seat::EAST)
        .unwrap()
        .remaining_invisible()
        .is_none());
    let mut initial_hands = SeatMap::from_fn(mode, |_| Hand::default());
    initial_hands[Seat::EAST] = "123456p123789s0p".parse().unwrap();
    tracker
        .apply_game_change(&GameChange::RoundStarted {
            round_wind: TileType::EAST,
            kyoku: 1,
            honba: 0,
            points: SeatMap::filled(mode, 35000),
            riichi_sticks: RiichiSticks::ZERO,
            initial_hands,
            initial_dora_indicator: TileType::NORTH.with_copy(0).unwrap(),
        })
        .unwrap();
    let red = TileType::PIN_5.with_copy(0).unwrap();
    let normal = TileType::PIN_5.with_copy(1).unwrap();
    tracker
        .apply_game_change(&GameChange::TileDrawn {
            seat: Seat::EAST,
            tile: normal,
            rinshan: false,
        })
        .unwrap();
    let mut view = tracker.view_for(Seat::EAST).unwrap();
    assert_eq!(
        EfficiencyBot.choose(&view),
        Some(Choice::Action(Action::Tsumo))
    );
    let unseen = view.remaining_invisible().unwrap();
    assert_eq!(&unseen[1..8], &[0; 7]);
    assert_eq!(unseen[TileType::PIN_5.index()], 1);
    let after = view
        .discard_analysis()
        .unwrap()
        .after_discard(TileType::PIN_5)
        .unwrap();
    assert_eq!(
        after
            .remaining_ukeire(&unseen)
            .find(|(k, _)| *k == TileType::PIN_5),
        Some((TileType::PIN_5, 1))
    );

    // Limit the offers to two physically distinct copies of the same type.
    view.options = LegalOptions::Actions(vec![Action::Discard(red), Action::Discard(normal)]);
    assert_eq!(
        EfficiencyBot.choose(&view),
        Some(Choice::Action(Action::Discard(normal)))
    );
}

#[test]
fn native_views_and_bots_use_only_offered_choices() {
    for mode in [GameMode::ThreePlayer, GameMode::FourPlayer] {
        let config = GameConfig::majsoul(mode, GameLength::Tonpuu);
        let mut engine = Engine::new(config.clone()).unwrap();
        let mut tracker = EventTracker::for_seat(config, Seat::EAST).unwrap();
        assert!(tracker.view_for(Seat::SOUTH).is_err());
        let NextStep::AwaitWall { window_id } = engine.next() else {
            panic!()
        };
        let wall = Wall::new_for_mode(mode, mode.tile_set().tiles().collect::<Vec<_>>()).unwrap();
        let mut step = engine.submit(GameMessage::Wall { window_id, wall });
        let mut rng = RandomBot::new(17);
        let mut same = RandomBot::new(17);
        for _ in 0..48 {
            for change in &step.changes {
                tracker.apply_game_change(change).unwrap();
            }
            let NextStep::Choose { window_id, pending } = engine.next() else {
                break;
            };
            assert_eq!(
                engine.view_for(Seat::EAST).unwrap(),
                tracker.view_for(Seat::EAST).unwrap()
            );
            let seat = mode.seats().iter().copied().find(|&s| pending[s]).unwrap();
            let view = engine.view_for(seat).unwrap();
            let random = rng.choose(&view);
            assert_eq!(random, same.choose(&view));
            for choice in [
                random,
                EfficiencyBot.choose(&view),
                TsumogiriBot.choose(&view),
            ] {
                assert!(match (&view.options, choice.unwrap()) {
                    (LegalOptions::Actions(a), Choice::Action(c)) => a.contains(&c),
                    (LegalOptions::Responses(r), Choice::Response(c)) => r.contains(&c),
                    _ => false,
                });
            }
            step = engine.submit(GameMessage::Choose {
                seat,
                window_id,
                choice: TsumogiriBot.choose(&view).unwrap(),
            });
            assert!(!matches!(step.status, SubmitStatus::Rejected(_)));
        }
    }
}

#[cfg(feature = "record")]
#[test]
fn running_native_and_projected_records_share_the_live_view() {
    use riichi_mahjong::{
        engine_log::{project_changes, EngineLog, LogEntry, MessageId},
        record::{Progress, Record},
    };
    let config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Hanchan);
    let mut engine = Engine::new(config.clone()).unwrap();
    let NextStep::AwaitWall { window_id } = engine.next() else {
        panic!()
    };
    let wall = Wall::new(config.mode.tile_set().tiles().collect::<Vec<_>>()).unwrap();
    let message = GameMessage::Wall { window_id, wall };
    let step = engine.submit(message.clone());
    let mut game = EngineLog::new(config.clone());
    let message_id = MessageId::new(1);
    game.events.push(LogEntry::MessageReceived {
        message_id,
        message,
    });
    game.events.push(LogEntry::MessageProcessed {
        message_id,
        status: step.status,
        changes: step.changes.clone(),
        next: step.next,
    });
    let native = game.to_record().unwrap();
    assert_eq!(native.progress(), Progress::Playing);
    assert!(native.view_at(0, Seat::EAST).unwrap().round.is_none());
    assert!(native.view_at(native.len() + 1, Seat::EAST).is_err());
    for &observer in config.mode.seats() {
        let projected = Record::from_visible_changes(
            config.clone(),
            observer,
            &project_changes(&step.changes, observer),
        )
        .unwrap();
        assert_eq!(native.walls[&0].positions.len(), 136);
        assert_eq!(native.project(observer).unwrap(), projected);
        assert!(projected.walls.is_empty());
        assert!(projected.project(observer.next_in(config.mode)).is_err());
        let json = serde_json::to_vec(&projected).unwrap();
        let projected: Record = serde_json::from_slice(&json).unwrap();
        let live = engine.view_for(observer).unwrap();
        assert_eq!(native.view_for(observer).unwrap(), live);
        assert_eq!(projected.view_for(observer).unwrap(), live);
        assert!(projected.view_for(observer.next_in(config.mode)).is_err());
    }
}

#[cfg(feature = "import")]
#[test]
fn post_pon_discard_counts_the_called_tile_once_and_the_indicator_as_seen() {
    use riichi_mahjong::core::{Action, TileType};
    use riichi_mahjong::import;
    use serde_json::json;

    let hidden = vec!["?"; 13];
    let log = [
        json!({
            "type": "start_kyoku", "bakaze": "E", "kyoku": 1, "honba": 0,
            "kyotaku": 0, "oya": 0, "scores": vec![25000; 4], "dora_marker": "S",
            "tehais": [hidden, ["5p","5p","1m","2m","3m","1s","2s","3s","7s","8s","9s","E","S"], hidden, hidden]
        }),
        json!({"type":"tsumo","actor":0,"pai":"?"}),
        json!({"type":"dahai","actor":0,"pai":"5pr","tsumogiri":true}),
        json!({"type":"pon","actor":1,"target":0,"pai":"5pr","consumed":["5p","5p"]}),
    ].map(|event| event.to_string()).join("\n");
    let view = import::parse(log.as_bytes())
        .unwrap()
        .view_for(Seat::SOUTH)
        .unwrap();
    let unseen = view.remaining_invisible().unwrap();
    assert_eq!(unseen[TileType::PIN_5.index()], 1);
    let analysis = view.discard_analysis().unwrap();
    let east = analysis.after_discard(TileType::EAST).unwrap();
    let south = analysis.after_discard(TileType::SOUTH).unwrap();
    assert_eq!(east.remaining_ukeire_count(&unseen), 2);
    assert_eq!(south.remaining_ukeire_count(&unseen), 3);
    assert!(matches!(EfficiencyBot.choose(&view),
        Some(Choice::Action(Action::Discard(tile))) if tile.tile_type() == TileType::SOUTH));
}

#[cfg(feature = "import")]
#[test]
fn efficiency_bot_uses_unseen_copies_in_a_tenhou_decision() {
    use riichi_mahjong::core::{Action, TileType};
    use riichi_mahjong::import;

    let record = import::parse(include_bytes!("fixtures/replay/tenhou-four-player.json")).unwrap();
    let view = record.view_at(110, Seat::NORTH).unwrap();
    let analysis = view.discard_analysis().unwrap();
    let unseen = view.remaining_invisible().unwrap();
    let cut_three = analysis.after_discard(TileType::PIN_3).unwrap();
    let cut_five = analysis.after_discard(TileType::PIN_5).unwrap();
    assert_eq!((cut_three.shanten(), cut_five.shanten()), (0, 0));
    assert_eq!(cut_three.theoretical_ukeire_count(), 9);
    assert_eq!(cut_five.theoretical_ukeire_count(), 9);
    assert_eq!(
        cut_three.remaining_ukeire(&unseen).collect::<Vec<_>>(),
        [(TileType::PIN_5, 2), (TileType::PIN_8, 1)]
    );
    assert_eq!(cut_three.remaining_ukeire_count(&unseen), 3);
    assert_eq!(cut_five.remaining_ukeire_count(&unseen), 6);

    let Some(Choice::Action(Action::Discard(tile))) = EfficiencyBot.choose(&view) else {
        panic!("expected a discard");
    };
    assert_eq!(tile.tile_type(), TileType::PIN_5);
}

#[cfg(feature = "import")]
#[test]
fn all_fifty_source_rounds_replay_without_a_wall() {
    use riichi_mahjong::{
        import,
        record::{Event, Record},
    };
    let mut rounds = 0;
    for name in [
        "tenhou-four-player.json",
        "tenhou-four-player-finished.json",
        "tenhou-three-player.xml",
        "majsoul-three-player.mjai.jsonl",
        "riichi-city-three-player.json",
    ] {
        let bytes = std::fs::read(format!("tests/fixtures/replay/{name}")).unwrap();
        let record = import::parse(&bytes).unwrap();
        let r = &record;
        assert!(r.walls.is_empty());
        rounds += r
            .events
            .iter()
            .filter(|e| matches!(e, Event::RoundStarted { .. }))
            .count();
        let encoded = serde_json::to_vec(&record).unwrap();
        let decoded: Record = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(record, decoded);
        for &seat in r.config.mode.seats() {
            let v = record
                .view_for(seat)
                .unwrap_or_else(|e| panic!("{name} {seat:?} {e}"));
            assert_eq!(v.options, LegalOptions::Idle);
        }
    }
    assert_eq!(rounds, 50);
}

#[cfg(feature = "import")]
#[test]
fn partial_hand_unknown_draw_and_eof_do_not_invent_information() {
    use riichi_mahjong::{
        core::DiscardKind,
        import,
        record::{Event, Progress, WallEvidence},
    };
    let input = concat!(
        r#"{"type":"start_kyoku","bakaze":"E","kyoku":1,"honba":0,"kyotaku":0,"oya":0,"scores":[25000,25000,25000,25000],"dora_marker":"1s","tehais":[["5p","?","?","?","?","?","?","?","?","?","?","?","?"],["?","?","?","?","?","?","?","?","?","?","?","?","?"],["?","?","?","?","?","?","?","?","?","?","?","?","?"],["?","?","?","?","?","?","?","?","?","?","?","?","?"]]}"#,
        "\n",
        r#"{"type":"tsumo","actor":0,"pai":"?"}"#
    );
    let mut record = import::parse(input.as_bytes()).unwrap();
    assert_eq!(record.progress(), Progress::Playing);
    assert_eq!(record.len(), 2);
    let east = record.view_for(Seat::EAST).unwrap();
    assert_eq!(east.options, LegalOptions::Unknown);
    assert!(EfficiencyBot.choose(&east).is_none());
    assert!(east.discard_analysis().is_none());
    let unseen = east.remaining_invisible().unwrap();
    assert_eq!(unseen[riichi_mahjong::core::TileType::PIN_5.index()], 3);
    assert_eq!(unseen[riichi_mahjong::core::TileType::SOU_1.index()], 3);
    let round = east.round.as_ref().unwrap();
    assert!(round.hand.is_none() && round.drawn.is_none());
    assert_eq!(round.partial.len(), 1);
    assert!(record
        .view_for(Seat::SOUTH)
        .unwrap()
        .round
        .unwrap()
        .partial
        .is_empty());
    let data = &mut record;
    let Event::RoundStarted { hands, .. } = &data.events[0] else {
        panic!()
    };
    let tile = hands[Seat::EAST][0].unwrap();
    let mut evidence = WallEvidence::default();
    evidence.positions.insert(60, tile);
    data.walls.insert(0, evidence);
    data.events.push(Event::Discard {
        seat: Seat::EAST,
        tile,
        tsumogiri: None,
    });
    data.events.push(Event::DrawnRound {
        declarer: None,
        reason: None,
        deltas: None,
    });
    assert_eq!(record.view_at(2, Seat::EAST).unwrap(), east);
    let after = record.view_at(3, Seat::EAST).unwrap().round.unwrap();
    assert!(after.partial.is_empty());
    assert_eq!(
        after.players[Seat::EAST].discards.as_slice()[0].kind,
        DiscardKind::Unknown
    );
    assert_eq!(record.progress(), Progress::BetweenRounds);
    assert!(record.view_for(Seat::EAST).unwrap().points.is_none());
}

#[cfg(feature = "record")]
#[test]
fn seeking_and_streaming_agree_at_settlement_and_end_markers() {
    use riichi_mahjong::{
        core::{SeatMap, TileType},
        engine::VisibleTurn,
        record::{Event, Record, TileFace},
    };

    let mode = GameMode::ThreePlayer;
    let mut record = Record::new(GameConfig::majsoul(mode, GameLength::Hanchan));
    let mut tracker = EventTracker::for_seat(record.config.clone(), Seat::EAST).unwrap();
    let start = Event::RoundStarted {
        round_wind: TileType::EAST,
        kyoku: 1,
        honba: 0,
        riichi_sticks: 0,
        dealer: Seat::EAST,
        points: SeatMap::filled(mode, 35000),
        hands: SeatMap::from_fn(mode, |_| vec![None; 13]),
        indicator: TileFace {
            kind: TileType::WEST,
            red: false,
            copy: None,
        },
    };
    let settlement = Event::DrawnRound {
        declarer: None,
        reason: None,
        deltas: None,
    };
    for event in [start, settlement, Event::RoundEnded, Event::GameEnded] {
        tracker.apply_observation(&event).unwrap();
        record.events.push(event);
        let streamed = tracker.view_for(Seat::EAST).unwrap();
        assert_eq!(streamed, record.view_at(record.len(), Seat::EAST).unwrap());
        match record.events.last().unwrap() {
            Event::RoundStarted { .. } => assert!(streamed.round.is_some()),
            Event::DrawnRound { .. } => {
                assert_eq!(streamed.round.unwrap().turn, VisibleTurn::End);
            }
            _ => {
                assert!(streamed.round.is_none());
                assert!(streamed.points.is_none());
                assert_eq!(streamed.options, LegalOptions::Idle);
                assert!(tracker.round().is_some());
            }
        }
    }
}

#[cfg(feature = "import")]
#[test]
fn later_red_tiles_and_game_end_do_not_change_previous_views() {
    use riichi_mahjong::{import, record::Progress};
    let log = include_str!("fixtures/replay/majsoul-three-player.mjai.jsonl");
    let prefix = log.lines().take(2).collect::<Vec<_>>().join("\n");
    let early = import::parse(prefix.as_bytes()).unwrap();
    let full = import::parse(log.as_bytes()).unwrap();
    assert_eq!(early.progress(), Progress::Playing);
    assert_eq!(full.progress(), Progress::Finished);
    assert_eq!(
        early.view_for(Seat::EAST).unwrap(),
        full.view_at(early.len(), Seat::EAST).unwrap()
    );
}

#[cfg(feature = "import")]
#[test]
fn majsoul_missing_hands_preserve_mode_and_live_wall() {
    use riichi_mahjong::import;
    use serde_json::json;

    for (scores, hint, supplied, mode, live) in [
        (vec![25000; 4], None, 3, GameMode::FourPlayer, 70),
        (vec![25000; 4], None, 1, GameMode::FourPlayer, 70),
        (vec![35000; 3], None, 0, GameMode::ThreePlayer, 55),
        (
            vec![35000, 35000, 35000, 0],
            Some(12),
            1,
            GameMode::ThreePlayer,
            55,
        ),
    ] {
        let mut data = json!({
            "chang": 0, "ju": 0, "ben": 0, "liqibang": 0, "scores": scores, "doras": ["1z"]
        });
        for seat in 0..supplied {
            data[format!("tiles{seat}")] = json!(vec!["?"; 13]);
        }
        let input = json!({
            "head": {"config": {"mode": {"mode": hint}}},
            "actions": [
                {"name": "RecordNewRound", "data": data},
                {"name": "RecordDealTile", "data": {"seat": 0, "tile": "1p"}}
            ]
        });
        let record = import::parse(input.to_string().as_bytes()).unwrap();
        assert_eq!(record.config.mode, mode);
        let start = record.view_at(1, Seat::EAST).unwrap().round.unwrap();
        assert!(start.hand.is_none() && start.partial.is_empty());
        assert!(start.players.values().all(|p| p.concealed_count == 13));
        assert_eq!(start.live_remaining, live);
        let draw = record.view_at(2, Seat::EAST).unwrap().round.unwrap();
        assert_eq!(draw.live_remaining, live - 1);
        assert_eq!(draw.players[Seat::EAST].concealed_count, 14);
    }
}

#[cfg(feature = "import")]
#[test]
fn majsoul_preserves_red_tiles_and_unknown_discard_origin() {
    use riichi_mahjong::{
        import,
        record::{Event, RecordSource},
    };
    let log = serde_json::json!({"actions":[
        {"name":"RecordNewRound","data":{"chang":0,"ju":0,"ben":0,"liqibang":0,
         "scores":[25000,25000,25000,25000],"doras":["1z"],"tiles0":vec!["?";13]}},
        {"name":"RecordDealTile","data":{"seat":0,"tile":"0p"}},
        {"name":"RecordDiscardTile","data":{"seat":0,"tile":"0p"}}
    ]});
    let r = import::parse(log.to_string().as_bytes()).unwrap();
    assert_eq!(r.source, RecordSource::MajsoulJson);
    let [Event::RoundStarted {
        hands, indicator, ..
    }, Event::Draw {
        tile: Some(drawn), ..
    }, Event::Discard {
        tile,
        tsumogiri: None,
        ..
    }] = r.events.as_slice()
    else {
        panic!("{:?}", r.events)
    };
    assert_eq!(indicator.kind, riichi_mahjong::core::TileType::EAST);
    assert_eq!(hands[Seat::EAST], vec![None; 13]);
    assert!(drawn.red);
    assert_eq!(drawn, tile);
}

#[cfg(feature = "record")]
#[test]
fn every_live_seat_can_replay_the_same_timeline() {
    use riichi_mahjong::engine_log::{project_changes, EngineLog, LogEntry, MessageId};
    use riichi_mahjong::record::Record;
    for mode in [GameMode::ThreePlayer, GameMode::FourPlayer] {
        let config = GameConfig::majsoul(mode, GameLength::Tonpuu);
        let mut engine = Engine::new(config.clone()).unwrap();
        let mut log = EngineLog::new(config.clone());
        let mut views = riichi_mahjong::core::SeatMap::from_fn(mode, |seat| {
            Record::for_seat(config.clone(), seat).unwrap()
        });
        let mut bot = RandomBot::new(13);
        for i in 1..=64 {
            let message = match engine.next() {
                NextStep::AwaitWall { window_id } if i == 1 => GameMessage::Wall {
                    window_id,
                    wall: Wall::new_for_mode(mode, mode.tile_set().tiles().collect::<Vec<_>>())
                        .unwrap(),
                },
                NextStep::Choose { window_id, pending } => {
                    let seat = mode.seats().iter().copied().find(|&s| pending[s]).unwrap();
                    let choice = bot.choose(&engine.view_for(seat).unwrap()).unwrap();
                    GameMessage::Choose {
                        window_id,
                        seat,
                        choice,
                    }
                }
                _ => break,
            };
            let message_id = MessageId::new(i);
            log.events.push(LogEntry::MessageReceived {
                message_id,
                message: message.clone(),
            });
            let step = engine.submit(message);
            for (seat, view) in views.iter_mut() {
                for change in project_changes(&step.changes, seat) {
                    view.push_visible(&change).unwrap();
                }
            }
            log.events.push(LogEntry::MessageProcessed {
                message_id,
                status: step.status,
                changes: step.changes,
                next: step.next,
            });
            let record = log.to_record().unwrap();
            for (seat, view) in views.iter() {
                let live = engine.view_for(seat).unwrap();
                assert_eq!(
                    view.view_for(seat).unwrap(),
                    live,
                    "projected {mode:?} {seat:?} step {i}"
                );
                assert_eq!(
                    record.view_for(seat).unwrap(),
                    live,
                    "native {mode:?} {seat:?} step {i}"
                );
            }
        }
    }
}

#[cfg(feature = "import")]
#[test]
fn seek_matches_streaming_across_seats_and_rejects_invalid_suffixes() {
    use riichi_mahjong::{import, record::Event};

    let mut game =
        import::parse(include_bytes!("fixtures/replay/tenhou-three-player.xml")).unwrap();
    for &seat in game.config.mode.seats() {
        let mut stream = EventTracker::for_seat(game.config.clone(), seat).unwrap();
        for (i, event) in game.events.iter().enumerate() {
            stream.apply_observation(event).unwrap();
            if i % 37 == 0 || matches!(event, Event::RoundEnded | Event::GameEnded) {
                assert_eq!(
                    game.view_at(i + 1, seat).unwrap(),
                    stream.view_for(seat).unwrap()
                );
            }
        }
    }

    // North cannot draw in a three-player game. A seek must reject this
    // event only when it is inside the requested prefix.
    game.events.truncate(2);
    let mut stream = EventTracker::for_seat(game.config.clone(), Seat::EAST).unwrap();
    for event in &game.events {
        stream.apply_observation(event).unwrap();
    }
    let before = stream.view_for(Seat::EAST).unwrap();
    let invalid = Event::Draw {
        seat: Seat::NORTH,
        tile: None,
    };
    let error = stream.apply_observation(&invalid).unwrap_err();
    game.events.push(invalid);
    assert_eq!(
        game.view_for(Seat::EAST).unwrap_err().to_string(),
        error.to_string()
    );
    assert_eq!(stream.view_for(Seat::EAST).unwrap(), before);
    assert_eq!(game.view_at(2, Seat::EAST).unwrap(), before);
}
