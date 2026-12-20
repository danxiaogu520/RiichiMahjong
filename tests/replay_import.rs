use riichi_mahjong::core::{GameMode, Seat, SeatMap};
use riichi_mahjong::engine::RoundContinuation;
use riichi_mahjong::import::{mjai as replay_mjai, parse, tenhou, ReplayError};
use riichi_mahjong::record::{Event, RecordError, RecordSource, ReplaySettlement, ReplayYaku};
use riichi_mahjong::rules::{GameConfig, GameLength};

const FOUR_PLAYER: &[u8] = include_bytes!("fixtures/replay/tenhou-four-player.json");
const FOUR_PLAYER_FINISHED: &[u8] =
    include_bytes!("fixtures/replay/tenhou-four-player-finished.json");
const THREE_PLAYER: &[u8] = include_bytes!("fixtures/replay/tenhou-three-player.xml");
const CITY_THREE_PLAYER: &[u8] = include_bytes!("fixtures/replay/riichi-city-three-player.json");
const MAJSOUL_THREE_PLAYER: &[u8] =
    include_bytes!("fixtures/replay/majsoul-three-player.mjai.jsonl");

#[test]
fn imports_ranked_four_player_tenhou_json_with_real_calls_and_settlements() {
    let replay = parse(FOUR_PLAYER).unwrap();
    assert_eq!(replay.source, RecordSource::TenhouJson);
    assert_eq!(replay.config.mode, GameMode::FourPlayer);
    assert_eq!(replay.config.length, GameLength::Hanchan);
    assert_eq!(replay.player_names(), ["East", "South", "West", "North"]);
    assert!(replay.config.agari.aka_dora.is_enabled());
    assert_eq!(replay.rounds().len(), 3);

    let first = &replay.rounds()[0];
    assert_eq!(first.dealer, Seat::EAST);
    assert!(
        matches!(first.events[0], Event::RoundStarted{indicator,..} if indicator.kind.index()==3 && !indicator.red)
    );
    assert_eq!(first.points.as_slice(), [25_000; 4]);
    assert!(first.events.iter().any(|event| matches!(
        event,
        Event::Pon {
            seat: Seat::EAST,
            ..
        }
    )));
    let ReplaySettlement::Agari { winners, deltas } = &first.settlement else {
        panic!("expected a ron in the first round");
    };
    assert_eq!(winners.len(), 1);
    assert_eq!(
        (winners[0].seat, winners[0].from),
        (Seat::NORTH, Seat::WEST)
    );
    assert_eq!(deltas.unwrap().as_slice(), [0, 0, -7_700, 7_700]);

    let repeat = &replay.rounds()[2];
    assert_eq!(
        (repeat.dealer, repeat.kyoku, repeat.honba),
        (Seat::SOUTH, 2, 1)
    );
    assert_eq!(repeat.points.as_slice(), [21_100, 36_700, 13_400, 28_800]);
    assert!(repeat.events.iter().any(|event| matches!(
        event,
        Event::Chi {
            seat: Seat::SOUTH,
            ..
        }
    )));
    let audit = replay.audit_strict(None).unwrap();
    assert_eq!(audit.rounds.len(), 3);
    assert!(audit.rounds.iter().all(|round| round.calls_checked > 0));
    assert!(audit
        .rounds
        .iter()
        .all(|round| round.settlement.is_verified()));
    let first = audit.rounds[0].settlement.calculated.as_ref().unwrap();
    assert_eq!(first.deltas.as_slice(), [0, 0, -7_700, 7_700]);
    assert_eq!(first.winners[0].info.han.total_han(), Some(4));
    assert!(!audit.game_end.is_verified());
    assert!(!audit.game_end.unavailable.is_empty());
}

#[test]
fn imports_three_player_tenhou_xml_with_kita_and_abortive_draw() {
    let replay = parse(THREE_PLAYER).unwrap();
    assert_eq!(replay.source, RecordSource::TenhouXml);
    assert_eq!(replay.config.mode, GameMode::ThreePlayer);
    assert_eq!(replay.config.length, GameLength::Hanchan);
    assert_eq!(replay.player_names(), ["East", "South", "West"]);
    assert!(replay.config.agari.aka_dora.is_enabled());
    assert_eq!(replay.rounds().len(), 11);

    let first = &replay.rounds()[0];
    assert_eq!(first.points.as_slice(), [35_000; 3]);
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| matches!(event, Event::Kita { .. }))
            .count(),
        2
    );
    let ReplaySettlement::Agari { winners, deltas } = &first.settlement else {
        panic!("expected a tsumo in the first round");
    };
    assert_eq!(winners.len(), 1);
    assert_eq!(
        (winners[0].seat, winners[0].from),
        (Seat::SOUTH, Seat::SOUTH)
    );
    assert_eq!(deltas.unwrap().as_slice(), [-6_000, 10_000, -3_000]);

    let second = &replay.rounds()[1];
    assert_eq!(
        (second.dealer, second.kyoku, second.honba),
        (Seat::SOUTH, 2, 0)
    );
    assert_eq!(second.points.as_slice(), [28_000, 45_000, 32_000]);
    let ReplaySettlement::Draw { reason, deltas, .. } = &second.settlement else {
        panic!("expected an abortive draw in the second round");
    };
    assert_eq!(reason.as_deref(), Some("kyuushu_kyuuhai"));
    assert_eq!(deltas.unwrap().as_slice(), [0; 3]);

    let audit = replay.audit_strict(None).unwrap();
    assert_eq!(audit.rounds[0].calls_checked, 3);
    assert_eq!(audit.rounds[0].riichi_checked, 1);
    assert!(audit
        .rounds
        .iter()
        .all(|round| round.settlement.is_verified()));
    let first = audit.rounds[0].settlement.calculated.as_ref().unwrap();
    assert_eq!(first.deltas.as_slice(), [-6_000, 10_000, -3_000]);
    assert_eq!(first.riichi_sticks_after.sticks(), 0);
    assert_eq!(replay.players[Seat::EAST].final_points, Some(900));
    assert_eq!(
        replay.players[Seat::EAST].final_score.as_deref(),
        Some("-59.1")
    );
    assert_eq!(
        (audit.game_end.points_checked, audit.game_end.scores_checked),
        (3, 3)
    );
    assert!(audit.game_end.is_verified());
    let exported = replay.to_mjai_jsonl().unwrap();
    let imported = replay_mjai::parse_jsonl(&exported).unwrap();
    assert_eq!(imported.to_mjai_events(), replay.to_mjai_events());
}

#[test]
fn tenhou_json_imports_final_points_and_placement_scores() {
    let replay = parse(FOUR_PLAYER_FINISHED).unwrap();
    assert_eq!(replay.players[Seat::SOUTH].final_points, Some(28_900));
    assert_eq!(
        replay.players[Seat::NORTH].final_score.as_deref(),
        Some("-44.6")
    );
    let audit = replay.audit_strict(None).unwrap();
    assert_eq!(audit.rounds.len(), 12);
    assert!(audit
        .rounds
        .iter()
        .all(|round| round.settlement.is_verified()));
    assert_eq!(
        (audit.game_end.points_checked, audit.game_end.scores_checked),
        (4, 4)
    );
    assert!(audit.game_end.is_verified());

    let mut json: serde_json::Value = serde_json::from_slice(FOUR_PLAYER_FINISHED).unwrap();
    json["sc"].as_array_mut().unwrap().pop();
    assert!(
        matches!(tenhou::parse_json(&json.to_string()), Err(ReplayError::Format(message))
        if message.contains("`sc`"))
    );
}

#[test]
fn riichi_city_sanma_matches_the_official_final_points_and_places() {
    let mut replay = parse(CITY_THREE_PLAYER).unwrap();
    assert_eq!(replay.config.mode, GameMode::ThreePlayer);
    assert_eq!(replay.config.length, GameLength::Hanchan);

    // CityLogs 提供动作，官网回放库按起始座位提供终局素点和名次。
    for (player, points) in replay.players.values_mut().zip([14_700, 53_800, 36_500]) {
        assert_eq!(player.final_points, None);
        player.final_points = Some(points);
    }
    let config = GameConfig::riichi_city(replay.config.mode, GameLength::Hanchan);
    let audit = replay.audit_strict(Some(config)).unwrap();
    assert_eq!(audit.rounds.len(), 14);
    assert!(audit
        .rounds
        .iter()
        .all(|round| round.settlement.is_verified()));
    assert!(audit.game_end.is_verified());
    assert_eq!(
        (audit.game_end.points_checked, audit.game_end.scores_checked),
        (3, 0)
    );
    let settlement = &audit.rounds.last().unwrap().settlement;
    let continuation = &settlement.calculated.as_ref().unwrap().continuation;
    let RoundContinuation::Finished(result) = continuation else {
        panic!("expected terminal result");
    };
    assert!(result
        .rankings
        .values()
        .map(|ranking| ranking.place)
        .eq([3, 1, 2]));
}

#[test]
fn majsoul_sanma_recalculates_real_rounds_and_game_end() {
    let mut replay = parse(MAJSOUL_THREE_PLAYER).unwrap();
    assert_eq!(replay.config.mode, GameMode::ThreePlayer);
    assert_eq!(replay.rounds().len(), 10);
    assert!(replay
        .rounds()
        .iter()
        .flat_map(|round| round.events)
        .any(|event| { matches!(event, Event::Kita { .. }) }));

    // 复盘报告中的和牌明细和荒牌听牌。MJAI 事件保留行动和点差。
    let agari: [(usize, u32, u32, &[&str]); 7] = [
        (1, 3, 30, &["Haku", "Dora", "AkaDora"]),
        (2, 3, 40, &["Haku", "AkaDora", "Kita"]),
        (
            4,
            7,
            30,
            &[
                "MenzenTsumo",
                "RoundWind",
                "Riichi",
                "Ippatsu",
                "UraDora",
                "Kita",
            ],
        ),
        (6, 3, 40, &["Riichi", "Ippatsu", "AkaDora"]),
        (
            7,
            8,
            30,
            &[
                "MenzenTsumo",
                "Haku",
                "Riichi",
                "Dora",
                "AkaDora",
                "UraDora",
            ],
        ),
        (8, 3, 30, &["Hatsu", "AkaDora", "Kita"]),
        (9, 3, 30, &["RoundWind", "Dora", "Kita"]),
    ];
    for (round_index, han, fu, yaku) in agari {
        let ReplaySettlement::Agari { winners, .. } =
            replay.settlements.get_mut(&round_index).unwrap()
        else {
            panic!("expected agari at round {round_index}");
        };
        let [winner] = winners.as_mut_slice() else {
            panic!("expected one winner at round {round_index}");
        };
        winner.han = Some(han);
        winner.fu = Some(fu);
        winner.yaku = yaku
            .iter()
            .map(|&name| ReplayYaku {
                name: name.into(),
                han: None,
            })
            .collect();
    }
    for round_index in [0, 5] {
        let ReplaySettlement::Draw { tenpai, .. } =
            replay.settlements.get_mut(&round_index).unwrap()
        else {
            panic!("expected exhaustive draw at round {round_index}");
        };
        *tenpai = Some(SeatMap::new_three([true, false, true]));
    }

    // 终局参照取末局开局素点加报告点差，顺位分按雀魂段位战三麻规则计算。
    for (player, (points, score)) in
        replay
            .players
            .values_mut()
            .zip([(52_900, "32.9"), (26_300, "-8.7"), (25_800, "-24.2")])
    {
        player.final_points = Some(points);
        player.final_score = Some(score.into());
    }
    let config = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
    let audit = replay.audit_strict(Some(config)).unwrap();
    for round in &audit.rounds {
        assert!(
            round.settlement.is_verified(),
            "round {}: {:?}",
            round.round_index,
            round.settlement
        );
    }
    assert_eq!(
        (audit.game_end.points_checked, audit.game_end.scores_checked),
        (3, 3)
    );
    assert!(audit.game_end.is_verified());
}

#[test]
fn game_end_audit_rejects_tampered_results_and_premature_end() {
    let mut replay = parse(THREE_PLAYER).unwrap();
    replay.players[Seat::EAST].final_points = Some(1_000);
    replay.players[Seat::WEST].final_score = Some("50.8".into());
    let audit = replay.audit(None).unwrap();
    assert!(audit
        .rounds
        .iter()
        .all(|round| round.settlement.is_verified()));
    assert!(!audit.is_strictly_legal());
    assert!(!audit.game_end.is_verified());
    assert_eq!(audit.game_end.differences.len(), 2);
    assert!(audit.game_end.differences[0].contains("final points"));
    assert!(audit.game_end.differences[1].contains("final placement score"));
    assert!(
        matches!(replay.audit_strict(None), Err(RecordError::InvalidRecord{detail:message,..})
        if message.starts_with("game end: final points"))
    );

    let end = replay
        .events
        .iter()
        .rposition(|e| matches!(e, Event::RoundStarted { .. }))
        .unwrap();
    replay.events.truncate(end);
    assert!(
        matches!(replay.audit_strict(None), Err(RecordError::InvalidRecord{detail:message,..})
        if message.starts_with("game end:") && message.contains("another round"))
    );
}

#[test]
fn game_end_audit_reports_partial_or_unavailable_results() {
    let mut replay = parse(THREE_PLAYER).unwrap();
    replay.players[Seat::WEST].final_score = None;
    let audit = replay.audit_strict(None).unwrap();
    assert_eq!(
        (audit.game_end.points_checked, audit.game_end.scores_checked),
        (3, 2)
    );
    assert!(!audit.game_end.is_verified());
    assert!(audit.game_end.unavailable[0].contains("some seats"));

    replay.events.clear();
    let audit = replay.audit_strict(None).unwrap();
    assert_eq!(
        (audit.game_end.points_checked, audit.game_end.scores_checked),
        (0, 0)
    );
    assert!(!audit.game_end.is_verified());
    assert!(audit.game_end.unavailable[0].contains("last round settlement"));
}

#[test]
fn settlement_audit_detects_balanced_score_forgery_yaku_and_round_rollover() {
    let mut replay = parse(FOUR_PLAYER).unwrap();
    let ReplaySettlement::Agari { winners, deltas } = replay.settlements.get_mut(&0).unwrap()
    else {
        panic!("expected ron");
    };
    let deltas = deltas.as_mut().unwrap();
    winners[0].yaku[0].name = "役牌 白(1飜)".into();
    deltas[Seat::WEST] -= 1_000;
    deltas[Seat::NORTH] += 1_000;
    let len = replay.rounds()[0].events.len();
    for event in &mut replay.events[..len] {
        if let Event::Win {
            deltas: Some(deltas),
            ..
        } = event
        {
            deltas[Seat::WEST] -= 1_000;
            deltas[Seat::NORTH] += 1_000;
        }
    }
    if let Event::RoundStarted {
        honba,
        riichi_sticks,
        ..
    } = &mut replay.events[len]
    {
        *honba += 1;
        *riichi_sticks += 1;
    } else {
        panic!()
    }
    let audit = replay.audit(None).unwrap();
    let result = &audit.rounds[0].settlement;
    assert!(!result.is_verified());
    assert!(!audit.is_strictly_legal());
    for field in [
        "yaku",
        "settlement point deltas",
        "next round riichi_sticks",
        "next round position",
    ] {
        assert!(
            result
                .differences
                .iter()
                .any(|detail| detail.contains(field)),
            "{field}: {result:?}"
        );
    }
    assert!(
        matches!(replay.audit_strict(None), Err(RecordError::InvalidRecord{detail:message,..})
        if message.starts_with("round 0 event "))
    );
}

#[test]
fn a_redacted_round_is_reported_as_unavailable() {
    let replay = parse(FOUR_PLAYER).unwrap();
    let events = replay.seat_mjai_events(Seat::EAST).unwrap();
    let redacted = replay_mjai::from_events(events).unwrap();
    let audit = redacted.audit(Some(replay.config.clone())).unwrap();
    let first = &audit.rounds[0].settlement;
    assert!(!first.is_verified());
    assert!(first.differences.is_empty());
    assert!(first
        .unavailable
        .iter()
        .any(|reason| reason.contains("hidden")));
}

#[test]
fn rejects_truncated_replays_and_invalid_tiles() {
    assert!(matches!(
        parse(&[0x1f, 0x8b, 0x08, 0]),
        Err(ReplayError::Io(_))
    ));
    assert!(matches!(
        parse(br#"<mjloggm><GO type="185""#),
        Err(ReplayError::Xml(_))
    ));
    assert!(matches!(
        tenhou::parse_json(r#"{"log":["#),
        Err(ReplayError::Json(_))
    ));

    let xml = r#"<mjloggm><GO type="185"/><INIT seed="0,0,0,0,0,136"/></mjloggm>"#;
    assert_eq!(
        parse(xml.as_bytes()),
        Err(ReplayError::InvalidTile("136".into()))
    );
    let err =
        replay_mjai::parse_jsonl("{\"type\":\"start_game\"}\n{\"type\":\"tsumo\",").unwrap_err();
    assert!(matches!(err, ReplayError::Json(detail) if detail.contains("line 2")));
}

#[test]
fn rejects_malformed_platform_envelopes_after_format_detection() {
    for (input, detail) in [
        (r#"{"log":[]}"#, "tenhou.net/6 log has no rounds"),
        (r#"{"actions":{}}"#, "expected majsoul JSON action array"),
        (
            r#"{"data":{"handRecord":[]}}"#,
            "Riichi City `handRecord` is empty",
        ),
    ] {
        let error = parse(input.as_bytes()).unwrap_err();
        assert!(
            matches!(&error, ReplayError::Format(message) if message.contains(detail)),
            "{input}: {error}"
        );
    }
    assert!(matches!(
        parse(br#"{"unknown":true}"#),
        Err(ReplayError::UnsupportedFormat(_))
    ));
}
