use riichi_mahjong::core::{Action, GameMode, Meld, Response, Seat, TileType};
use riichi_mahjong::engine::{EventTracker, FuritenState, TrackedKan, TrackedTurn};
use riichi_mahjong::import::mjai as replay_mjai;
use riichi_mahjong::import::mjai::{decode_jsonl, Event};
use riichi_mahjong::record::{Event as Fact, LegalityWarning, RecordError};
use riichi_mahjong::rules::{GameConfig, GameLength};

fn apply_events(tracker: &mut EventTracker, jsonl: &str) {
    for event in decode_jsonl(jsonl).unwrap() {
        tracker
            .apply_mjai_event(&event)
            .unwrap_or_else(|error| panic!("{event:?}: {error}"));
    }
}

#[test]
fn majsoul_accepts_a_dealer_with_fourteen_tiles_and_no_separate_draw() {
    let events = r#"
{"type":"start_kyoku","bakaze":"E","dora_marker":"F","kyoku":1,"honba":0,"kyotaku":0,"oya":0,"scores":[25000,25000,25000,25000],"tehais":[["1p","1p","9p","9p","9p","9s","9s","9s","W","W","C","C","C","1p"],["?","?","?","?","?","?","?","?","?","?","?","?","?"],["?","?","?","?","?","?","?","?","?","?","?","?","?"],["?","?","?","?","?","?","?","?","?","?","?","?","?"]]}
{"type":"hora","actor":0,"target":0,"deltas":[144000,-48000,-48000,-48000]}
{"type":"end_kyoku"}
"#;
    let replay = replay_mjai::parse_jsonl(events).unwrap();
    let audit = replay.audit_strict(None).unwrap();
    let result = &audit.rounds[0].settlement;
    assert!(result.is_verified(), "{result:?}");
    let result = result.calculated.as_ref().unwrap();
    assert_eq!(result.winners[0].info.scoring_tile, Some(TileType::WEST));
    assert_eq!(result.winners[0].info.base_points(), 24_000);

    let without_deltas = events.replace(",\"deltas\":[144000,-48000,-48000,-48000]", "");
    let replay = replay_mjai::parse_jsonl(&without_deltas).unwrap();
    let audit = replay.audit_strict(None).unwrap();
    let settlement = &audit.rounds[0].settlement;
    assert!(settlement.calculated.is_some());
    assert!(settlement
        .unavailable
        .iter()
        .any(|s| s.contains("point deltas")));
    assert!(!settlement.is_verified());
    assert!(audit.is_strictly_legal());
    assert!(!audit.is_fully_verified());
    assert_eq!(audit.legality_gaps().count(), 0);
}

#[test]
fn ordinary_wait_on_an_ankan_does_not_make_the_riichi_winner_furiten() {
    let mut events = vec![Event::StartKyoku {
        bakaze: "E".into(),
        dora_marker: "3m".into(),
        kyoku: 1,
        honba: 0,
        kyotaku: 0,
        oya: 0,
        scores: vec![25_000; 4],
        tehais: vec![
            vec!["?".into(); 13],
            "2m 2m 1p 2p 3p 5p 6p 2s 2s 2s 4s 5sr 5s"
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            "4p 4p 4p 7m 8m 9m 7s 8s 9s S S F F"
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            vec!["?".into(); 13],
        ],
    }];
    events.extend(
        decode_jsonl(
            r#"
{"type":"tsumo","actor":0,"pai":"E"}
{"type":"dahai","actor":0,"pai":"E","tsumogiri":false}
{"type":"tsumo","actor":1,"pai":"2m"}
{"type":"reach","actor":1}
{"type":"dahai","actor":1,"pai":"4s","tsumogiri":false}
{"type":"reach_accepted","actor":1}
{"type":"tsumo","actor":2,"pai":"4p"}
{"type":"ankan","actor":2,"consumed":["4p","4p","4p","4p"]}
{"type":"dora","dora_marker":"5m"}
{"type":"tsumo","actor":2,"pai":"7p"}
{"type":"dahai","actor":2,"pai":"7p","tsumogiri":true}
{"type":"hora","actor":1,"target":2,"pai":"7p","deltas":[0,6200,-5200,0],"ura_markers":["7m","9s"]}
{"type":"end_kyoku"}
"#,
        )
        .unwrap(),
    );
    let replay = replay_mjai::from_events(events).unwrap();
    let audit = replay.audit_strict(None).unwrap();
    assert!(audit.rounds[0].settlement.is_verified());
    let projected = replay.project(Seat::NORTH).unwrap();
    let restricted = projected.audit_strict(None).unwrap();
    assert_eq!(
        restricted
            .legality_gaps()
            .map(|g| (g.event_index, g.seat, g.action))
            .collect::<Vec<_>>(),
        [
            (2, Seat::EAST, "discard"),
            (5, Seat::SOUTH, "riichi discard"),
            (8, Seat::WEST, "ankan"),
            (11, Seat::WEST, "discard"),
            (12, Seat::SOUTH, "ron"),
        ]
    );
    assert_eq!(restricted.rounds[0].riichi_checked, 0);
    assert_eq!(restricted.warnings().count(), 0);
    assert!(!restricted.is_fully_verified());

    let mut partial = replay;
    partial.events.truncate(5);
    let audit = partial.audit_strict(None).unwrap();
    let declaration = audit.legality_gaps().last().unwrap();
    assert_eq!(
        (
            declaration.event_index,
            declaration.seat,
            declaration.action
        ),
        (4, Seat::SOUTH, "riichi declaration")
    );
}

fn sanma_opening() -> Event {
    Event::StartKyoku {
        bakaze: "E".into(),
        dora_marker: "C".into(),
        kyoku: 1,
        honba: 0,
        kyotaku: 0,
        oya: 0,
        scores: vec![35_000; 3],
        tehais: [
            "1m 9m 1p 2p 3p 4p 6p 7p 8p 9p E S W",
            "5p 5p 1s 1s 2s 3s 4s 5s 6s 7s 8s 9s P",
            "9m 9m 2p 3p 4p 6p 7p 8p 1s 2s 3s F F",
        ]
        .map(|hand| hand.split_whitespace().map(str::to_owned).collect())
        .into(),
    }
}

const RED_FIVE_DISCARD: &str = r#"
{"type":"tsumo","actor":0,"pai":"5pr"}
{"type":"dahai","actor":0,"pai":"5pr","tsumogiri":true}
"#;

const RED_FIVE_PON: &str = r#"
{"type":"pon","actor":1,"target":0,"pai":"5pr","consumed":["5p","5p"]}
"#;

#[test]
fn visible_copies_follow_seat_knowledge_and_reset_each_round() {
    let config = GameConfig::tenhou(GameMode::ThreePlayer, GameLength::Tonpuu);
    let mut tracker = EventTracker::for_seat(config, Seat::WEST).unwrap();
    assert_eq!(tracker.visible_counts(), None);
    tracker.apply_mjai_event(&sanma_opening()).unwrap();
    let opening = tracker.visible_counts().unwrap();
    assert_eq!(opening.iter().sum::<u8>(), 14);
    let mut discard = decode_jsonl(RED_FIVE_DISCARD).unwrap().into_iter();
    tracker.apply_mjai_event(&discard.next().unwrap()).unwrap();
    assert_eq!(tracker.visible_counts(), Some(opening));
    tracker.apply_mjai_event(&discard.next().unwrap()).unwrap();
    assert_eq!(tracker.remaining_invisible(TileType::PIN_5), Some(3));
    apply_events(&mut tracker, RED_FIVE_PON);
    assert_eq!(tracker.remaining_invisible(TileType::PIN_5), Some(1));
    tracker.apply_mjai_event(&sanma_opening()).unwrap();
    assert_eq!(tracker.visible_counts(), Some(opening));
}

#[test]
fn sanma_replay_preserves_pon_identity_through_kakan_and_kita() {
    let config = GameConfig::tenhou(GameMode::ThreePlayer, GameLength::Tonpuu);
    let aka = config.agari.aka_dora;
    let mut tracker = EventTracker::new(config).unwrap();
    tracker.apply_mjai_event(&sanma_opening()).unwrap();
    apply_events(&mut tracker, RED_FIVE_DISCARD);

    let called = tracker.round().unwrap().players[Seat::EAST]
        .discards
        .as_slice()[0]
        .tile;
    assert!(aka.is_aka(called));
    let responses = tracker.legal_responses(Seat::SOUTH).unwrap();
    let tiles = responses
        .iter()
        .find_map(|response| match response {
            Response::Pon { tiles } => Some(*tiles),
            _ => None,
        })
        .expect("the discarded red five can be called");
    let pon = Meld::pon(tiles, called, Seat::EAST).unwrap();

    apply_events(&mut tracker, RED_FIVE_PON);
    let round = tracker.round().unwrap();
    assert_eq!(
        round.players[Seat::SOUTH].melds.as_slice(),
        std::slice::from_ref(&pon)
    );
    assert_eq!(round.players[Seat::SOUTH].concealed_count, 11);
    let reference = round.players[Seat::EAST].discards.as_slice()[0]
        .called_by
        .unwrap();
    assert_eq!((reference.seat, reference.meld_index), (Seat::SOUTH, 0));
    assert!(matches!(
        round.turn,
        TrackedTurn::AfterCall {
            seat: Seat::SOUTH,
            ..
        }
    ));

    apply_events(
        &mut tracker,
        r#"
{"type":"dahai","actor":1,"pai":"P","tsumogiri":false}
{"type":"tsumo","actor":2,"pai":"1s"}
{"type":"dahai","actor":2,"pai":"1s","tsumogiri":true}
{"type":"pon","actor":1,"target":2,"pai":"1s","consumed":["1s","1s"]}
{"type":"dahai","actor":1,"pai":"9s","tsumogiri":false}
{"type":"tsumo","actor":2,"pai":"8s"}
{"type":"dahai","actor":2,"pai":"8s","tsumogiri":true}
{"type":"tsumo","actor":0,"pai":"W"}
{"type":"dahai","actor":0,"pai":"W","tsumogiri":true}
{"type":"tsumo","actor":1,"pai":"5p"}
"#,
    );
    let round = tracker.round().unwrap();
    let other_pon = round.players[Seat::SOUTH].melds.as_slice()[1].clone();
    let TrackedTurn::AfterDraw {
        drawn_tile: Some(added),
        rinshan: false,
        ..
    } = round.turn
    else {
        panic!("expected the fourth five to be a regular draw");
    };
    assert_eq!(added.tile_type(), TileType::PIN_5);
    assert!(tracker
        .legal_actions(Seat::SOUTH)
        .unwrap()
        .contains(&Action::Kakan {
            meld_index: 0,
            tile: added,
        }));

    apply_events(
        &mut tracker,
        r#"
{"type":"kakan","actor":1,"pai":"5p","consumed":["5p","5p","5pr"]}
{"type":"dora","dora_marker":"7s"}
"#,
    );
    let round = tracker.round().unwrap();
    let south = &round.players[Seat::SOUTH];
    assert_eq!(
        south.melds.as_slice(),
        [pon.upgrade_to_kakan(added).unwrap(), other_pon]
    );
    assert_eq!(round.kan_count(), 1);
    assert_eq!(south.concealed_count, 7);
    assert_eq!(south.hand.as_ref().unwrap().len(), 7);
    assert_eq!(
        round.players[Seat::EAST].discards.as_slice()[0].called_by,
        Some(reference)
    );
    assert_eq!(round.dora_indicators.len(), 2);
    assert!(matches!(
        round.turn,
        TrackedTurn::OfferedKan {
            seat: Seat::SOUTH,
            proposal: TrackedKan::Kakan { tile, meld_index: 0, .. },
            committed: true,
        } if tile == added
    ));
    let live_before_replacements = round.live_remaining;

    apply_events(&mut tracker, r#"{"type":"tsumo","actor":1,"pai":"N"}"#);
    let round = tracker.round().unwrap();
    let TrackedTurn::AfterDraw {
        seat: Seat::SOUTH,
        drawn_tile: Some(north),
        rinshan: true,
    } = round.turn
    else {
        panic!("the kan must be followed by a replacement draw");
    };
    assert_eq!(north.tile_type(), TileType::NORTH);
    assert!(tracker
        .legal_actions(Seat::SOUTH)
        .unwrap()
        .contains(&Action::Kita(north)));

    apply_events(&mut tracker, r#"{"type":"kita","actor":1,"pai":"N"}"#);
    let round = tracker.round().unwrap();
    let south = &round.players[Seat::SOUTH];
    assert_eq!(south.kita.as_slice(), [north]);
    assert_eq!(south.concealed_count, 7);
    assert!(!south.hand.as_ref().unwrap().contains(north));
    assert_eq!(round.kan_count(), 1);
    assert!(matches!(round.turn, TrackedTurn::OfferedKita {
        seat: Seat::SOUTH, tile, committed: true,
    } if tile == north));

    apply_events(&mut tracker, r#"{"type":"tsumo","actor":1,"pai":"E"}"#);
    let round = tracker.round().unwrap();
    assert!(matches!(
        round.turn,
        TrackedTurn::AfterDraw {
            seat: Seat::SOUTH,
            rinshan: true,
            ..
        }
    ));
    assert_eq!(
        round.rinshan_remaining,
        GameMode::ThreePlayer.rinshan_count() - 2
    );
    assert_eq!(round.live_remaining, live_before_replacements - 2);
    assert_eq!(round.players[Seat::SOUTH].concealed_count, 8);
    assert_eq!(round.dora_indicators.len(), 2);
}

#[test]
fn seat_replay_tracks_passed_ron_and_own_discard_furiten() {
    let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Tonpuu);
    let mut tracker = EventTracker::for_seat(config, Seat::SOUTH).unwrap();
    tracker
        .apply_mjai_event(&Event::StartKyoku {
            bakaze: "E".into(),
            dora_marker: "N".into(),
            kyoku: 3,
            honba: 0,
            kyotaku: 0,
            oya: 2,
            scores: vec![25_000; 4],
            tehais: (0..4)
                .map(|seat| {
                    if seat == 1 {
                        "2m 3m 1p 2p 3p 1s 2s 3s P P P 5s 5s"
                            .split_whitespace()
                            .map(str::to_owned)
                            .collect()
                    } else {
                        vec!["?".into(); 13]
                    }
                })
                .collect(),
        })
        .unwrap();

    apply_events(
        &mut tracker,
        r#"
{"type":"tsumo","actor":2,"pai":"?"}
{"type":"dahai","actor":2,"pai":"1m","tsumogiri":true}
"#,
    );
    let waits = tracker.waits(Seat::SOUTH).unwrap();
    assert_eq!(
        waits.iter().collect::<Vec<_>>(),
        [TileType::MAN_1, TileType::MAN_4]
    );
    assert!(tracker.round().unwrap().players[Seat::WEST].hand.is_none());
    assert!(tracker
        .legal_responses(Seat::SOUTH)
        .unwrap()
        .contains(&Response::Ron));

    apply_events(
        &mut tracker,
        r#"
{"type":"tsumo","actor":3,"pai":"?"}
{"type":"dahai","actor":3,"pai":"4m","tsumogiri":true}
"#,
    );
    assert_eq!(
        tracker.round().unwrap().players[Seat::SOUTH].furiten,
        FuritenState {
            temporary: true,
            ..FuritenState::default()
        }
    );
    assert!(tracker.legal_responses(Seat::SOUTH).is_none());

    apply_events(
        &mut tracker,
        r#"
{"type":"tsumo","actor":0,"pai":"?"}
{"type":"dahai","actor":0,"pai":"8m","tsumogiri":true}
{"type":"tsumo","actor":1,"pai":"1m"}
"#,
    );
    assert_eq!(
        tracker.round().unwrap().players[Seat::SOUTH].furiten,
        FuritenState::default()
    );
    assert!(tracker
        .legal_actions(Seat::SOUTH)
        .unwrap()
        .contains(&Action::Tsumo));

    apply_events(
        &mut tracker,
        r#"
{"type":"dahai","actor":1,"pai":"1m","tsumogiri":true}
{"type":"tsumo","actor":2,"pai":"?"}
{"type":"dahai","actor":2,"pai":"4m","tsumogiri":true}
"#,
    );
    assert_eq!(tracker.waits(Seat::SOUTH), Some(waits));
    assert_eq!(
        tracker.round().unwrap().players[Seat::SOUTH].furiten,
        FuritenState {
            discard: true,
            ..FuritenState::default()
        }
    );
    assert!(tracker.legal_responses(Seat::SOUTH).is_none());
}

#[test]
fn double_ron_checks_each_payment_even_when_totals_match() {
    let start = Event::StartKyoku {
        bakaze: "E".into(),
        dora_marker: "1s".into(),
        kyoku: 1,
        honba: 0,
        kyotaku: 0,
        oya: 0,
        scores: vec![25_000; 4],
        tehais: [
            "? ? ? ? ? ? ? ? ? ? ? ? ?",
            "1m 2m 3p 4p 5p 7s 8s 9s P P P 9p 9p",
            "1m 2m 3p 4p 5p 7s 8s 9s F F F 9p 9p",
            "? ? ? ? ? ? ? ? ? ? ? ? ?",
        ]
        .map(|hand| hand.split_whitespace().map(str::to_owned).collect())
        .into(),
    };
    let mut events = vec![start];
    events.extend(
        decode_jsonl(
            r#"
{"type":"tsumo","actor":0,"pai":"3m"}
{"type":"dahai","actor":0,"pai":"3m","tsumogiri":true}
{"type":"hora","actor":1,"target":0,"pai":"3m","deltas":[-1300,1300,0,0]}
{"type":"hora","actor":2,"target":0,"pai":"3m","deltas":[-1300,0,1300,0]}
{"type":"end_kyoku"}
"#,
        )
        .unwrap(),
    );
    let replay = replay_mjai::from_events(events.clone()).unwrap();
    let audit = replay.audit_strict(None).unwrap();
    assert!(audit.rounds[0].settlement.is_verified());
    let (left, right) = events.split_at_mut(4);
    let (Event::Hora { deltas: a, .. }, Event::Hora { deltas: b, .. }) =
        (&mut left[3], &mut right[0])
    else {
        unreachable!()
    };
    std::mem::swap(a, b);
    let forged = replay_mjai::from_events(events).unwrap();
    assert!(forged
        .audit_strict(None)
        .unwrap_err()
        .to_string()
        .contains("individual payment"));
}

#[test]
fn audit_orders_legality_warnings_and_locates_a_broken_call() {
    let mut events = vec![sanma_opening()];
    events.extend(decode_jsonl(RED_FIVE_DISCARD).unwrap());
    events.extend(decode_jsonl(RED_FIVE_PON).unwrap());
    events.extend(
        decode_jsonl(
            r#"
{"type":"reach","actor":1}
{"type":"dahai","actor":1,"pai":"P","tsumogiri":false}
{"type":"tsumo","actor":2,"pai":"8s"}
{"type":"hora","actor":2,"target":2,"pai":"8s"}
{"type":"end_kyoku"}
"#,
        )
        .unwrap(),
    );
    let replay = replay_mjai::from_events(events).unwrap();
    let audit = replay.audit(None).unwrap();
    assert_eq!(audit.total_events(), 9);
    assert_eq!(audit.rounds[0].calls_checked, 1);
    assert_eq!(audit.rounds[0].riichi_checked, 1);
    assert!(!audit.is_strictly_legal());
    let warning = LegalityWarning {
        round_index: 0,
        event_index: 5,
        detail: format!(
            "riichi discard `{:?}` by {:?} not in legal actions",
            riichi_mahjong::record::TileFace {
                copy: None,
                kind: riichi_mahjong::core::TileType::from_index(31).unwrap(),
                red: false
            },
            Seat::SOUTH
        ),
    };
    let warnings = audit.warnings().collect::<Vec<_>>();
    assert_eq!(warnings.len(), 2);
    assert_eq!(warnings[0], &warning);
    assert_eq!((warnings[1].round_index, warnings[1].event_index), (0, 7));
    assert!(warnings[1]
        .detail
        .starts_with(&format!("tsumo by {:?} not in legal actions", Seat::WEST)));
    assert_eq!(
        replay.audit_strict(None),
        Err(RecordError::InvalidRecord {
            detail: format!("round 0 event 5: {}", warning.detail)
        })
    );

    let mut broken = replay;
    let Fact::Pon { from: target, .. } = &mut broken.events[3] else {
        panic!("expected a pon at event 3");
    };
    *target = Seat::WEST;
    let error = broken.audit(None).unwrap_err();
    let tracker = riichi_mahjong::engine::TrackerError::InconsistentState(format!(
        "open call target {:?} differs from last discarder {:?}",
        Seat::WEST,
        Seat::EAST,
    ));
    assert_eq!(error.to_string(), format!("round 0 event 3: {tracker}"));
    assert_eq!(
        std::error::Error::source(&error).unwrap().downcast_ref(),
        Some(&tracker)
    );
    assert_eq!(
        error,
        RecordError::AtEvent {
            round_index: 0,
            event_index: 3,
            source: tracker
        }
    );
    let failure = broken.audit_verified(None).unwrap_err();
    assert!(failure.report().is_none());
    assert_eq!(
        failure,
        riichi_mahjong::record::VerificationError::Audit(error)
    );
}

#[test]
fn audit_warns_when_known_hand_has_no_response() {
    let mut events = vec![sanma_opening()];
    events.extend(decode_jsonl(RED_FIVE_DISCARD).unwrap());
    events.extend(
        decode_jsonl(
            r#"
{"type":"hora","actor":2,"target":0,"pai":"5pr"}
{"type":"end_kyoku"}
"#,
        )
        .unwrap(),
    );
    let audit = replay_mjai::from_events(events)
        .unwrap()
        .audit(None)
        .unwrap();
    assert!(audit
        .warnings()
        .any(|w| w.event_index == 3 && w.detail.contains("ron")));
}
