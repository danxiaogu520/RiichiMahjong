use riichi_mahjong::core::{GameMode, Seat, SeatMap};
use riichi_mahjong::engine::RoundContinuation;
use riichi_mahjong::import::{mjai as replay_mjai, parse, tenhou, ReplayError};
use riichi_mahjong::record::{Event, RecordError, RecordSource, ReplaySettlement, ReplayYaku};
use riichi_mahjong::record::{VerificationError, VerificationStatus};
use riichi_mahjong::rules::{GameConfig, GameLength};

const FOUR_PLAYER: &[u8] = include_bytes!("fixtures/replay/tenhou-four-player.json");
const FOUR_PLAYER_FINISHED: &[u8] =
    include_bytes!("fixtures/replay/tenhou-four-player-finished.json");
const THREE_PLAYER: &[u8] = include_bytes!("fixtures/replay/tenhou-three-player.xml");

mod verification_regressions {
    use super::*;
    use riichi_mahjong::core::TileType;
    use riichi_mahjong::record::{Record, ReplayWinner, TileFace};

    fn changed(edit: impl FnOnce(&mut Record)) -> Record {
        let mut replay = parse(THREE_PLAYER).unwrap();
        edit(&mut replay);
        replay
    }

    #[track_caller]
    fn incomplete(replay: Record, detail: &str) {
        let audit = replay.audit_strict(None).unwrap();
        assert_eq!(
            audit.verification_status(),
            VerificationStatus::Inconclusive
        );
        assert!(
            audit
                .timeline
                .unavailable
                .iter()
                .any(|s| s.contains(detail)),
            "{:?}",
            audit.timeline
        );
        assert!(matches!(
            replay.audit_verified(None),
            Err(VerificationError::Inconclusive(_))
        ));
    }

    #[track_caller]
    fn invalid(replay: Record, detail: &str) {
        let audit = replay.audit(None).unwrap();
        assert_eq!(audit.verification_status(), VerificationStatus::Invalid);
        assert!(audit.has_discrepancies());
        let error = replay.audit_strict(None).unwrap_err();
        assert!(error.to_string().contains(detail), "{error}");
        let failure = replay.audit_verified(None).unwrap_err();
        assert_eq!(failure.report(), Some(&audit));
        assert_eq!(
            failure,
            VerificationError::Invalid {
                error,
                audit: Box::new(audit)
            }
        );
    }

    fn change_kind(face: &mut TileFace) {
        face.kind = if face.kind == TileType::EAST {
            TileType::WEST
        } else {
            TileType::EAST
        };
    }

    fn nine_terminals(r: &Record) -> usize {
        let start = r.rounds()[0].events.len();
        assert!(matches!(r.events[start + 2], Event::DrawnRound { .. }));
        start
    }

    #[test]
    fn every_opening_hand_counts_even_without_a_turn() {
        for count in [0, 12, 13, 14] {
            let replay = changed(|r| {
                let i = nine_terminals(r);
                let Event::RoundStarted { hands, .. } = &mut r.events[i] else {
                    unreachable!()
                };
                let hand = &mut hands[Seat::WEST];
                hand.resize(count, None);
                if count == 13 {
                    hand.fill(None);
                }
            });
            match count {
                0 | 13 => incomplete(replay, "opening hand"),
                _ => invalid(replay, "hand size"),
            }
        }
    }

    #[test]
    fn no_impossible_color_or_furiten_injection() {
        for opening in [true, false] {
            invalid(
                changed(|r| {
                    let i = nine_terminals(r);
                    let t = if opening {
                        let Event::RoundStarted { hands, .. } = &mut r.events[i] else {
                            unreachable!()
                        };
                        hands[Seat::WEST]
                            .iter_mut()
                            .flatten()
                            .find(|t| t.kind.ordinal() != 5)
                            .unwrap()
                    } else {
                        let Event::Draw { tile: Some(t), .. } = &mut r.events[i + 1] else {
                            unreachable!()
                        };
                        assert_eq!(t.kind, TileType::EAST);
                        t
                    };
                    t.copy = None;
                    t.red = true;
                }),
                "tile color",
            );
        }
        invalid(
            changed(|r| {
                r.events.insert(
                    nine_terminals(r) + 1,
                    Event::FuritenChanged {
                        seat: Seat::WEST,
                        furiten: riichi_mahjong::engine::FuritenState {
                            riichi: true,
                            temporary: true,
                            discard: true,
                        },
                    },
                )
            }),
            "furiten",
        );
    }

    #[test]
    fn consistent_furiten_observations_do_not_change_the_verdict() {
        use riichi_mahjong::engine::EventTracker;
        let mut record = parse(FOUR_PLAYER_FINISHED).unwrap();
        let mut tracker = EventTracker::new(record.config.clone()).unwrap();
        let mut changes = 0;
        for event in std::mem::take(&mut record.events) {
            let before = tracker
                .round()
                .map(|r| SeatMap::from_fn(record.config.mode, |s| r.players[s].furiten));
            tracker.apply_observation(&event).unwrap();
            let check = matches!(event, Event::Discard { .. } | Event::Draw { .. });
            record.events.push(event);
            if check {
                let before = before.unwrap();
                for (seat, player) in tracker.round().unwrap().players.iter() {
                    if before[seat] != player.furiten {
                        record.events.push(Event::FuritenChanged {
                            seat,
                            furiten: player.furiten,
                        });
                        changes += 1;
                    }
                }
            }
        }
        assert!(changes > 0);
        record.audit_verified(None).unwrap();
    }

    #[test]
    fn dora_must_be_due_even_if_it_does_not_score() {
        for remove in [vec![197], vec![687], vec![687, 197]] {
            incomplete(
                changed(|r| {
                    for index in remove {
                        assert!(matches!(r.events.remove(index), Event::Dora { .. }));
                    }
                }),
                "kan dora",
            );
        }
        invalid(changed(|r| r.events.swap(686, 687)), "unexpected dora");
        invalid(
            changed(|r| {
                r.events.insert(
                    nine_terminals(r) + 1,
                    Event::Dora {
                        indicator: TileFace {
                            kind: TileType::WEST,
                            red: false,
                            copy: None,
                        },
                    },
                )
            }),
            "unexpected dora",
        );
    }

    #[test]
    fn omitting_one_copy_number_preserves_verification() {
        let original = parse(THREE_PLAYER).unwrap();
        for (i, event) in original.events.iter().enumerate() {
            let check = |r: &Record| {
                if let Err(error) = r.audit_verified(None) {
                    panic!("omitting copy at event {i}: {error}");
                }
            };
            if let Event::RoundStarted { hands, .. } = event {
                for (seat, hand) in hands.iter() {
                    for n in 0..hand.len() {
                        let mut r = original.clone();
                        let Event::RoundStarted { hands, .. } = &mut r.events[i] else {
                            unreachable!()
                        };
                        hands[seat][n].as_mut().unwrap().copy = None;
                        check(&r);
                    }
                }
            } else {
                let mut r = original.clone();
                match &mut r.events[i] {
                    Event::Draw { tile: Some(t), .. }
                    | Event::Discard { tile: t, .. }
                    | Event::Win { tile: Some(t), .. }
                    | Event::Dora { indicator: t }
                    | Event::Kita { tile: t, .. }
                    | Event::AddedKan { tile: t, .. }
                    | Event::Pon { called: t, .. }
                    | Event::OpenKan { called: t, .. }
                    | Event::Chi { called: t, .. } => t.copy = None,
                    _ => continue,
                }
                check(&r);
            }
        }
    }

    #[test]
    fn sparse_physical_ids_are_not_local_tracker_handles() {
        for (hands, draws) in [(true, false), (false, true), (true, true)] {
            let sparse = changed(|r| {
                for event in &mut r.events {
                    match event {
                        Event::RoundStarted { hands: initial, .. } if hands => {
                            for tile in initial.values_mut().flatten().flatten() {
                                tile.copy = None;
                            }
                        }
                        Event::Draw { tile: Some(t), .. } if draws => t.copy = None,
                        _ => {}
                    }
                }
            });
            sparse.audit_verified(None).unwrap();
        }
        for win in [68, 580] {
            let mut replay = changed(|r| {
                let Event::Draw {
                    tile: Some(tile), ..
                } = &mut r.events[win - 1]
                else {
                    unreachable!()
                };
                tile.copy = None;
            });
            replay.audit_verified(None).unwrap();
            if win == 68 {
                let Event::Win { tile, .. } = &mut replay.events[win] else {
                    unreachable!()
                };
                *tile = None;
                winner(&mut replay).winning_tile = None;
                replay.audit_verified(None).unwrap();
            }
        }
        invalid(
            changed(|r| {
                winner(r).winning_tile.as_mut().unwrap().copy = Some(1);
            }),
            "winning tile",
        );
    }

    #[test]
    fn draw_aliases_and_wind_parameters_preserve_semantics() {
        for both in [false, true] {
            changed(|r| {
                let i = nine_terminals(r);
                let Event::DrawnRound {
                    reason, declarer, ..
                } = &mut r.events[i + 2]
                else {
                    unreachable!()
                };
                *reason = Some("kyushu_kyuhai".into());
                *declarer = Some(Seat::SOUTH);
                if both {
                    let ReplaySettlement::Draw { reason, .. } = r.settlements.get_mut(&1).unwrap()
                    else {
                        unreachable!()
                    };
                    *reason = Some("kyushu_kyuhai".into());
                }
            })
            .audit_verified(None)
            .unwrap();
        }
        for name in ["SeatWindNorth", "SeatWindWrong"] {
            invalid(
                changed(|r| {
                    let ReplaySettlement::Agari { winners, .. } =
                        r.settlements.get_mut(&5).unwrap()
                    else {
                        unreachable!()
                    };
                    winners[0]
                        .yaku
                        .iter_mut()
                        .find(|y| y.name == "SeatWindSouth")
                        .unwrap()
                        .name = name.into();
                }),
                "wind",
            );
        }
        invalid(changed(|r| winner(r).fu = Some(0)), "fu");
        changed(|r| winner(r).fu = None)
            .audit_verified(None)
            .unwrap();
        invalid(
            changed(|r| {
                let ReplaySettlement::Draw {
                    tenpai: Some(flags),
                    ..
                } = r.settlements.get_mut(&1).unwrap()
                else {
                    unreachable!()
                };
                flags[Seat::WEST] = true;
            }),
            "revealed",
        );
    }

    #[test]
    fn suffixes_and_missing_end_markers_are_incomplete() {
        for last_only in [false, true] {
            incomplete(
                changed(|r| {
                    let rounds = r.rounds();
                    let skip = if last_only { rounds.len() - 1 } else { 1 };
                    let count: usize = rounds[..skip].iter().map(|round| round.events.len()).sum();
                    r.events.drain(..count);
                    r.settlements = r
                        .settlements
                        .split_off(&skip)
                        .into_iter()
                        .map(|(k, v)| (k - skip, v))
                        .collect();
                }),
                "opening",
            );
        }
        incomplete(
            changed(|r| {
                assert_eq!(r.events.pop(), Some(Event::GameEnded));
            }),
            "GameEnded",
        );
        incomplete(
            changed(|r| r.events.retain(|e| !matches!(e, Event::RoundEnded))),
            "RoundEnded",
        );
        incomplete(
            changed(|r| {
                r.events
                    .retain(|e| !matches!(e, Event::RoundEnded | Event::GameEnded))
            }),
            "GameEnded",
        );
        incomplete(
            changed(|r| {
                r.events
                    .retain(|e| !matches!(e, Event::RiichiDeclared { .. }))
            }),
            "without a declared discard",
        );
    }

    #[test]
    fn impossible_settlement_sequences_are_invalid() {
        invalid(
            changed(|r| {
                let win = r
                    .events
                    .iter()
                    .position(|e| matches!(e, Event::Win { .. }))
                    .unwrap();
                r.events.insert(
                    win + 1,
                    Event::DrawnRound {
                        declarer: None,
                        reason: Some("four_kans".into()),
                        deltas: Some(SeatMap::filled(r.config.mode, 0)),
                    },
                );
            }),
            "win combined",
        );
        invalid(
            changed(|r| {
                r.settlements.insert(999, ReplaySettlement::Incomplete);
            }),
            "absent round 999",
        );
        invalid(
            changed(|r| {
                r.events.insert(
                    r.events.len() - 1,
                    Event::ResponseSubmitted { seat: Seat::EAST },
                );
            }),
            "after RoundEnded",
        );
        invalid(
            changed(|r| {
                let draw = r
                    .events
                    .iter()
                    .position(|e| matches!(e, Event::DrawnRound { .. }))
                    .unwrap();
                r.events.insert(draw, r.events[draw].clone());
            }),
            "multiple settlements",
        );
    }

    #[test]
    fn check_the_offered_tile_and_original_pon() {
        invalid(
            changed(|r| {
                r.events
                    .insert(1, Event::ResponseSubmitted { seat: Seat::WEST });
            }),
            "outside an eligible window",
        );
        invalid(
            changed(|r| {
                let called = r
                    .events
                    .iter_mut()
                    .find_map(|e| match e {
                        Event::Pon { called, .. } => Some(called),
                        _ => None,
                    })
                    .unwrap();
                change_kind(called);
            }),
            "called tile",
        );
        invalid(
            changed(|r| {
                let consumed = r
                    .events
                    .iter_mut()
                    .find_map(|e| match e {
                        Event::AddedKan { consumed, .. } => Some(consumed),
                        _ => None,
                    })
                    .unwrap();
                change_kind(&mut consumed[0]);
            }),
            "kakan",
        );
    }

    fn winner(r: &mut Record) -> &mut ReplayWinner {
        let ReplaySettlement::Agari { winners, .. } = r.settlements.get_mut(&0).unwrap() else {
            unreachable!()
        };
        &mut winners[0]
    }

    #[test]
    fn check_win_tile_in_both_sources_and_each_winner_payment() {
        invalid(
            changed(|r| {
                let tile = r
                    .events
                    .iter_mut()
                    .find_map(|e| match e {
                        Event::Win { tile, .. } => tile.as_mut(),
                        _ => None,
                    })
                    .unwrap();
                change_kind(tile);
            }),
            "event winning tile",
        );
        invalid(
            changed(|r| change_kind(winner(r).winning_tile.as_mut().unwrap())),
            "reported winning tile",
        );
        invalid(changed(|r| winner(r).points = Some(-999)), "winner points");
        invalid(changed(|r| winner(r).points = Some(9100)), "winner points");
        invalid(
            changed(|r| winner(r).deltas = Some(SeatMap::filled(r.config.mode, 999))),
            "winner deltas",
        );
    }

    #[test]
    fn draw_facts_must_match_the_reconstructed_draw() {
        for wrong_reason in [false, true] {
            invalid(
                changed(|r| {
                    let event = r
                        .events
                        .iter_mut()
                        .find(|e| matches!(e, Event::DrawnRound { .. }))
                        .unwrap();
                    let Event::DrawnRound {
                        reason, declarer, ..
                    } = event
                    else {
                        unreachable!()
                    };
                    if wrong_reason {
                        *reason = Some("four_kans".into());
                    } else {
                        *declarer = Some(Seat::EAST);
                    }
                }),
                if wrong_reason {
                    "draw reason"
                } else {
                    "wrong seat"
                },
            );
        }
    }

    #[test]
    fn final_result_and_player_slots_must_agree() {
        invalid(
            changed(|r| r.players[Seat::EAST].seat = Seat::WEST),
            "player identity",
        );
        invalid(
            changed(|r| {
                let audit = r.audit_verified(None).unwrap();
                let RoundContinuation::Finished(mut result) = audit
                    .rounds
                    .last()
                    .unwrap()
                    .settlement
                    .calculated
                    .as_ref()
                    .unwrap()
                    .continuation
                    .clone()
                else {
                    unreachable!()
                };
                result.points[Seat::EAST] += 100;
                r.result = Some(*result);
            }),
            "recorded game result",
        );
    }
}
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
    let audit = replay.audit_verified(None).unwrap();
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
fn full_verification_requires_decision_coverage_even_with_verified_results() {
    let mut replay = parse(THREE_PLAYER).unwrap();
    let full = replay.audit_verified(None).unwrap();
    assert_eq!(full.verification_status(), VerificationStatus::Verified);
    assert!(full.is_fully_verified());
    assert!(!full.has_discrepancies());
    assert_eq!(full.legality_gaps().count(), 0);

    // Hide a non-winner's starting hand. The winning hand remains available.
    let Event::RoundStarted { hands, .. } = &mut replay.events[0] else {
        unreachable!()
    };
    hands[Seat::WEST].fill(None);
    let audit = replay.audit_strict(None).unwrap();
    assert!(audit.is_strictly_legal());
    assert!(audit.rounds.iter().all(|r| r.settlement.is_verified()));
    assert!(audit.game_end.is_verified());
    let gap = audit
        .legality_gaps()
        .find(|g| g.action == "discard")
        .unwrap();
    assert_eq!((gap.round_index, gap.seat), (0, Seat::WEST));
    assert!(matches!(
        replay.events[gap.event_index],
        Event::Discard {
            seat: Seat::WEST,
            ..
        }
    ));
    assert_eq!(
        audit.verification_status(),
        VerificationStatus::Inconclusive
    );
    assert_eq!(
        replay.audit_verified(None),
        Err(VerificationError::Inconclusive(Box::new(audit)))
    );

    replay.players[Seat::EAST].final_points = Some(1_000);
    let invalid = replay.audit(None).unwrap();
    assert!(invalid.has_discrepancies());
    assert_eq!(invalid.verification_status(), VerificationStatus::Invalid);
    assert_eq!(
        replay.audit_verified(None),
        Err(VerificationError::Invalid {
            error: replay.audit_strict(None).unwrap_err(),
            audit: Box::new(invalid),
        })
    );
}

#[test]
fn full_verification_requires_both_final_fields() {
    for omit_points in [true, false] {
        let mut replay = parse(THREE_PLAYER).unwrap();
        for (_, player) in replay.players.iter_mut() {
            if omit_points {
                player.final_points = None;
            } else {
                player.final_score = None;
            }
        }
        let audit = replay.audit_strict(None).unwrap();
        assert!(audit.game_end.is_verified());
        assert!(!audit.is_fully_verified());
        assert_eq!(
            audit.verification_status(),
            VerificationStatus::Inconclusive
        );
    }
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
    replay.settlements.pop_last();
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
    replay.settlements.clear();
    let audit = replay.audit_strict(None).unwrap();
    assert_eq!(
        audit.verification_status(),
        VerificationStatus::Inconclusive
    );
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
