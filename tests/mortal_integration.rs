use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use riichi_mahjong::core::{Action, GameMode, Response, Seat, Tile, TileType, Wall};
use riichi_mahjong::engine::{Choice, Engine, GameMessage, NextStep};
use riichi_mahjong::mjai::{self, Event, Metadata};
use riichi_mahjong::mortal::{
    action_to_mjai, choice_from_mjai_action, choice_from_mjai_response,
    choice_from_mjai_riichi_discard, record_seat_to_mjai, response_to_mjai, review_mjai_events,
    MortalBackend, MortalError, MortalProcess, MortalProcessConfig, MortalReply, MortalSeat,
    ReplyMode,
};
use riichi_mahjong::record::GameRecord;
use riichi_mahjong::replay::Replay;
use riichi_mahjong::rules::{GameConfig, GameLength, RonClaims, Tobi};
use riichi_mahjong::runner::{MemoryRecordStore, Runner};

fn tile(kind: TileType, copy: u8) -> Tile {
    kind.with_copy(copy).expect("valid tile copy")
}

fn hand_ids(notation: &str, used: &mut [bool; 136]) -> Vec<u8> {
    let mut digits = Vec::new();
    let mut ids = Vec::new();
    for ch in notation.chars() {
        if let Some(n) = ch.to_digit(10) {
            digits.push(n as usize);
        } else {
            let base = match ch {
                'm' => 0,
                'p' => 9,
                's' => 18,
                'z' => 27,
                _ => unreachable!(),
            };
            for n in digits.drain(..) {
                let start = (base + n - 1) * 4;
                let id = (start..start + 4).find(|&i| !used[i]).expect("unused copy");
                used[id] = true;
                ids.push(id as u8);
            }
        }
    }
    ids
}

fn arranged_wall(hands: &[(Seat, &str)], draws: &[Tile]) -> Wall {
    let mut positions = [None; 136];
    let mut used = [false; 136];
    for (idx, &t) in draws.iter().enumerate() {
        positions[52 + idx] = Some(t.id());
        used[usize::from(t.id())] = true;
    }
    for &(seat, notation) in hands {
        let slots = (0..3)
            .flat_map(|batch| {
                let first = 16 * batch + 4 * seat.index();
                first..first + 4
            })
            .chain(std::iter::once(48 + seat.index()));
        for (slot, id) in slots.zip(hand_ids(notation, &mut used)) {
            positions[slot] = Some(id);
        }
    }
    let mut remaining = (0u8..136).filter(|&n| !used[usize::from(n)]);
    let ids: Vec<_> =
        positions.into_iter().map(|p| p.unwrap_or_else(|| remaining.next().unwrap())).collect();
    serde_json::from_value(serde_json::json!({ "tiles": ids, "front": 0, "back": 135 })).unwrap()
}

type SeenLog = Arc<Mutex<Vec<(Event, bool)>>>;

struct ScriptedBackend {
    seen: SeenLog,
    replies: VecDeque<MortalReply>,
}

impl ScriptedBackend {
    fn new(replies: impl IntoIterator<Item = MortalReply>) -> (Self, SeenLog) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Self { seen: Arc::clone(&seen), replies: replies.into_iter().collect() },
            seen,
        )
    }
}

impl MortalBackend for ScriptedBackend {
    async fn send(
        &mut self,
        event: &Event,
        can_act: bool,
    ) -> Result<Option<MortalReply>, MortalError> {
        self.seen.lock().unwrap().push((event.clone(), can_act));
        if can_act {
            Ok(Some(
                self.replies
                    .pop_front()
                    .unwrap_or_else(|| MortalReply::from(Event::None)),
            ))
        } else {
            Ok(None)
        }
    }
}

/// 简单的确定性四麻 Bot 后端：可立直时选立直，可荣/自摸时直接和，否则摸切（供多座并发 Runner 测试）。
struct SimpleMjaiBot {
    seat: u8,
    seen: SeenLog,
    last_draw: Option<String>,
    pending_riichi: bool,
    force_riichi_once: bool,
}

impl SimpleMjaiBot {
    fn new(seat: Seat, force_riichi_once: bool) -> (Self, SeenLog) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                seat: seat.index() as u8,
                seen: Arc::clone(&seen),
                last_draw: None,
                pending_riichi: false,
                force_riichi_once,
            },
            seen,
        )
    }
}

impl MortalBackend for SimpleMjaiBot {
    async fn send(
        &mut self,
        event: &Event,
        can_act: bool,
    ) -> Result<Option<MortalReply>, MortalError> {
        self.seen.lock().unwrap().push((event.clone(), can_act));
        match event {
            Event::Tsumo { actor, pai } if *actor == self.seat => {
                self.last_draw = Some(pai.clone());
            }
            Event::Reach { actor } if *actor == self.seat => {
                self.pending_riichi = true;
            }
            _ => {}
        }
        if !can_act {
            return Ok(None);
        }
        let reply = match event {
            Event::Tsumo { actor, pai } if *actor == self.seat => {
                if self.force_riichi_once {
                    self.force_riichi_once = false;
                    Event::Reach { actor: self.seat }
                } else {
                    Event::Dahai { actor: self.seat, pai: pai.clone(), tsumogiri: Some(true) }
                }
            }
            Event::Reach { actor } if *actor == self.seat => {
                self.pending_riichi = false;
                let pai = self.last_draw.clone().unwrap_or_else(|| "1m".into());
                Event::Dahai { actor: self.seat, pai, tsumogiri: Some(true) }
            }
            Event::Dahai { actor, pai, .. } if *actor != self.seat => {
                // 让南家/西家在可荣和时直接荣和
                Event::Hora {
                    actor: self.seat,
                    target: *actor,
                    pai: Some(pai.clone()),
                    deltas: None,
                    ura_markers: None,
                }
            }
            _ => Event::None,
        };
        Ok(Some(MortalReply {
            event: reply,
            meta: Some(Metadata {
                q_values: Some(vec![0.5, -0.1]),
                mask_bits: Some(1),
                is_greedy: Some(true),
                shanten: Some(0),
                at_furiten: Some(false),
                ..Default::default()
            }),
        }))
    }
}

#[tokio::test]
async fn mortal_two_step_riichi_deduplicates_reach_and_converts_kyotaku_to_sticks() {
    let mut config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Tonpuu);
    config.end.tobi = Tobi::BelowZero;
    config.starting_points = 25_000;

    let mut engine = Engine::new(config.clone()).unwrap();
    // 东家配牌听 1p/4p：123m 456m 789m 23p 55s，首摸 9s -> 切 9s 立直。
    let draw0 = tile(TileType::SOU_9, 0);
    let draw1 = tile(TileType::MAN_1, 3);
    let wall = arranged_wall(
        &[(Seat::EAST, "123456789m23p55s"), (Seat::SOUTH, "111p222p333p444s1z")],
        &[draw0, draw1],
    );
    let wid = match engine.next() {
        NextStep::AwaitWall { window_id } => window_id,
        _ => unreachable!(),
    };
    let step = engine.submit(GameMessage::Wall { window_id: wid, wall });

    // 后端在首摸时先返回 Reach，再在收到 Reach 后返回 Dahai(9s, tsumogiri=true)。
    let (backend, seen) = ScriptedBackend::new([
        MortalReply::from(Event::Reach { actor: 0 }),
        MortalReply {
            event: Event::Dahai { actor: 0, pai: "9s".into(), tsumogiri: Some(true) },
            meta: Some(Metadata { shanten: Some(0), ..Default::default() }),
        },
    ]);
    let mut mortal = MortalSeat::new(Seat::EAST, &config, backend).await.unwrap();

    let decision = mortal
        .step_engine(&engine, &step.changes)
        .await
        .unwrap()
        .expect("east action prompt");
    assert_eq!(decision.choice, Choice::Action(Action::Riichi(draw0)));
    assert_eq!(mortal.last_meta().and_then(|m| m.shanten), Some(0));

    // 提交立直给引擎后，引擎产生 [TileDiscarded, RiichiDeclared, RiichiEstablished, TileDrawn(South)]。
    // Mortal 适配器不得再次发送重复的 `reach`！
    let step2 = engine.submit(GameMessage::Choose {
        window_id: decision.window_id,
        seat: Seat::EAST,
        choice: decision.choice,
    });
    let next = mortal.step_engine(&engine, &step2.changes).await.unwrap();
    assert!(next.is_none());

    let log = seen.lock().unwrap();
    let reach_count = log
        .iter()
        .filter(|(ev, _)| matches!(ev, Event::Reach { actor: 0 }))
        .count();
    assert_eq!(reach_count, 1, "self reach must be sent exactly once, got log: {log:?}");
    assert!(log.iter().any(|(ev, can_act)| matches!(ev, Event::Dahai { actor: 0, pai, tsumogiri: Some(true) } if pai == "9s") && !can_act));
    assert!(log.iter().any(|(ev, can_act)| matches!(ev, Event::ReachAccepted { actor: 0 }) && !can_act));
}

#[tokio::test]
async fn mortal_start_kyoku_sends_kyotaku_in_sticks_not_points() {
    let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Tonpuu);
    let mut state = riichi_mahjong::engine::GameState::new(config.clone()).unwrap();
    state.riichi_sticks = riichi_mahjong::engine::RiichiSticks::new(3);
    let mut engine = Engine::from_state(state).unwrap();

    let wid = match engine.next() {
        NextStep::AwaitWall { window_id } => window_id,
        _ => unreachable!(),
    };
    let wall = arranged_wall(&[], &[tile(TileType::EAST, 0)]);
    let step = engine.submit(GameMessage::Wall { window_id: wid, wall });

    let (backend, seen) = ScriptedBackend::new([]);
    let mut mortal = MortalSeat::new(Seat::SOUTH, &config, backend).await.unwrap();
    let _ = mortal.step_engine(&engine, &step.changes).await.unwrap();

    let log = seen.lock().unwrap();
    let start_kyoku = log
        .iter()
        .find_map(|(ev, _)| match ev {
            Event::StartKyoku { kyotaku, .. } => Some(*kyotaku),
            _ => None,
        })
        .expect("start_kyoku event");
    assert_eq!(start_kyoku, 3, "kyotaku 3000 points must serialize as 3 sticks in MJAI");
}

#[tokio::test]
async fn mortal_four_seats_drive_runner_to_completion_with_riichi_and_ron() {
    let mut config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
    config.starting_points = 1_000;
    config.end.tobi = Tobi::BelowZero;
    config.play.ron = RonClaims::Multiple;
    config.play.abortive_draw.triple_ron = false;

    let store = MemoryRecordStore::default();
    let runner = Runner::start(config.clone(), store.clone()).await.unwrap();
    let handle = runner.handle();

    // 东家听牌并强制首打立直切 5p（copy 3），南家（碰 5p）与西家（荣和 5p）并发响应 -> 西家荣和直接击飞东家终局。
    let dealer_draw = tile(TileType::PIN_5, 3);
    let wall = arranged_wall(
        &[
            (Seat::EAST, "123456789m23s11z"),
            (Seat::SOUTH, "555666777s55p22z"),
            (Seat::WEST, "123456789m46p33z"),
        ],
        &[dealer_draw],
    );

    let (b0, s0) = SimpleMjaiBot::new(Seat::EAST, true);
    let (b1, _s1) = SimpleMjaiBot::new(Seat::SOUTH, false);
    let (b2, s2) = SimpleMjaiBot::new(Seat::WEST, false);
    let (b3, _s3) = SimpleMjaiBot::new(Seat::NORTH, false);

    let m0 = MortalSeat::new(Seat::EAST, &config, b0).await.unwrap();
    let m1 = MortalSeat::new(Seat::SOUTH, &config, b1).await.unwrap();
    let m2 = MortalSeat::new(Seat::WEST, &config, b2).await.unwrap();
    let m3 = MortalSeat::new(Seat::NORTH, &config, b3).await.unwrap();

    // 先在 AwaitWall 状态下启动四座监听任务，确保订阅完成后再投喂牌山。
    let h0 = handle.clone();
    let h1 = handle.clone();
    let h2 = handle.clone();
    let h3 = handle.clone();
    let t0 = tokio::spawn(async move { m0.drive_runner(h0).await });
    let t1 = tokio::spawn(async move {
        // 南家对 5p 只能碰不能荣，故给南家一个永远 Pass 的脚本后端。
        drop(m1);
        let (pass_b, _) = ScriptedBackend::new([MortalReply::from(Event::None)]);
        let seat1 = MortalSeat::new(Seat::SOUTH, &config, pass_b).await.unwrap();
        seat1.drive_runner(h1).await
    });
    let t2 = tokio::spawn(async move { m2.drive_runner(h2).await });
    let t3 = tokio::spawn(async move { m3.drive_runner(h3).await });

    // 等待四个 watch 登记完毕后再投喂牌山。
    tokio::time::sleep(Duration::from_millis(50)).await;
    let req = handle.current_request().await.unwrap();
    let NextStep::AwaitWall { window_id } = req.next else { panic!("expected AwaitWall") };
    handle.submit(GameMessage::Wall { window_id, wall }).await.unwrap();

    t0.await.unwrap().unwrap();
    t1.await.unwrap().unwrap();
    t2.await.unwrap().unwrap();
    t3.await.unwrap().unwrap();

    let final_req = handle.current_request().await.unwrap();
    assert_eq!(final_req.next, NextStep::Finished);
    runner.shutdown().await.unwrap();

    // 核对东家与西家都收到了 Hora + EndKyoku + EndGame。
    for seen in [s0, s2] {
        let log = seen.lock().unwrap();
        assert!(log.iter().any(|(e, _)| matches!(e, Event::Hora { actor: 2, target: 0, .. })));
        assert!(log.iter().any(|(e, _)| matches!(e, Event::EndKyoku)));
        assert!(log.iter().any(|(e, _)| matches!(e, Event::EndGame)));
    }

    // 核对原生 GameRecord 可以同时导出全知 Replay 与单座 Mortal MJAI 流。
    let committed = store.snapshot().expect("committed record");
    let jsonl = String::from_utf8(committed.bytes).unwrap();
    let record: GameRecord = riichi_mahjong::record::decode_jsonl(&jsonl).unwrap();
    let seat_mjai = record_seat_to_mjai(&record, Seat::WEST, vec!["E".into(), "S".into(), "W".into(), "N".into()]).unwrap();
    assert!(matches!(seat_mjai.first(), Some(Event::StartGame { .. })));
    assert!(matches!(seat_mjai.last(), Some(Event::EndGame)));

    let replay = Replay::from_game_record(&record, None).unwrap();
    assert_eq!(replay.rounds.len(), 1);
    assert_eq!(replay.mode, GameMode::FourPlayer);
}

#[tokio::test]
async fn mortal_process_subprocess_works_in_both_on_prompt_and_review_modes() {
    // 使用内联 Python 模拟官方 `python mortal.py <seat_id>` 进程协议（含 MORTAL_REVIEW_MODE=0 与 1）。
    let script = r#"
import json, os, sys
seat = int(sys.argv[-1])
review = os.environ.get("MORTAL_REVIEW_MODE", "0") == "1"
last_draw = None
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    ev = json.loads(line)
    can_act = ev.get("can_act", True)
    t = ev["type"]
    if t == "tsumo" and ev["actor"] == seat:
        last_draw = ev["pai"]
    if not can_act:
        if review:
            print(json.dumps({"type": "none", "meta": {"mask_bits": 0}}), flush=True)
        continue
    if t == "tsumo" and ev["actor"] == seat:
        out = {"type": "dahai", "actor": seat, "pai": last_draw, "tsumogiri": True, "meta": {"q_values": [0.9], "mask_bits": 1, "shanten": 2}}
        print(json.dumps(out), flush=True)
    elif t == "dahai" and ev["actor"] != seat:
        out = {"type": "hora", "actor": seat, "target": ev["actor"], "pai": ev["pai"], "meta": {"q_values": [1.0], "mask_bits": 2}}
        print(json.dumps(out), flush=True)
    else:
        print(json.dumps({"type": "none", "meta": {"mask_bits": 0}}), flush=True)
"#;

    let mut config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
    config.starting_points = 1_000;
    config.end.tobi = Tobi::BelowZero;

    for review in [false, true] {
        let mut proc_cfg = MortalProcessConfig::new("python")
            .args(["-u", "-c", script])
            .reply_timeout(Some(Duration::from_secs(10)));
        if review {
            proc_cfg = proc_cfg.review_mode(true);
        } else {
            proc_cfg = proc_cfg.reply_mode(ReplyMode::OnPrompt);
        }

        let proc_east = MortalProcess::spawn(&proc_cfg, Seat::EAST).await.unwrap();
        let proc_west = MortalProcess::spawn(&proc_cfg, Seat::WEST).await.unwrap();
        let mut seat_east = MortalSeat::new(Seat::EAST, &config, proc_east).await.unwrap();
        let mut seat_west = MortalSeat::new(Seat::WEST, &config, proc_west).await.unwrap();

        let mut engine = Engine::new(config.clone()).unwrap();
        let dealer_draw = tile(TileType::PIN_5, 3);
        let wall = arranged_wall(&[(Seat::WEST, "123456789m46p33z")], &[dealer_draw]);
        let wid = match engine.next() {
            NextStep::AwaitWall { window_id } => window_id,
            _ => unreachable!(),
        };
        let step1 = engine.submit(GameMessage::Wall { window_id: wid, wall });
        let east_dec = seat_east.step_engine(&engine, &step1.changes).await.unwrap().unwrap();
        assert_eq!(east_dec.choice, Choice::Action(Action::Discard(dealer_draw)));
        assert_eq!(east_dec.meta.as_ref().and_then(|m| m.shanten), Some(2));
        assert!(seat_west.step_engine(&engine, &step1.changes).await.unwrap().is_none());

        let step2 = engine.submit(GameMessage::Choose {
            window_id: east_dec.window_id,
            seat: Seat::EAST,
            choice: east_dec.choice,
        });
        assert!(seat_east.step_engine(&engine, &step2.changes).await.unwrap().is_none());
        let west_dec = seat_west.step_engine(&engine, &step2.changes).await.unwrap().unwrap();
        assert_eq!(west_dec.choice, Choice::Response(Response::Ron));
        assert_eq!(west_dec.meta.as_ref().and_then(|m| m.mask_bits), Some(2));

        let step3 = engine.submit(GameMessage::Choose {
            window_id: west_dec.window_id,
            seat: Seat::WEST,
            choice: west_dec.choice,
        });
        assert_eq!(step3.next, NextStep::Finished);
        let _ = seat_east.step_engine(&engine, &step3.changes).await.unwrap();
        let _ = seat_west.step_engine(&engine, &step3.changes).await.unwrap();

        seat_east.into_backend().shutdown().await.unwrap();
        seat_west.into_backend().shutdown().await.unwrap();
    }

    // 复盘模式：直接把 MJAI 事件流喂给 MortalProcess 并收集带 meta 的决策回复。
    let review_cfg = MortalProcessConfig::new("python")
        .args(["-u", "-c", script])
        .review_mode(true)
        .reply_timeout(Some(Duration::from_secs(10)));
    let mut review_proc = MortalProcess::spawn(&review_cfg, Seat::EAST).await.unwrap();
    let sample_events = vec![
        Event::StartGame { names: vec!["A".into(), "B".into(), "C".into(), "D".into()] },
        Event::Tsumo { actor: 0, pai: "5pr".into() },
        Event::EndGame,
    ];
    let replies = review_mjai_events(&mut review_proc, &sample_events).await.unwrap();
    assert_eq!(replies.len(), 3);
    assert!(matches!(&replies[1].event, Event::Dahai { actor: 0, pai, tsumogiri: Some(true) } if pai == "5pr"));
    assert_eq!(replies[1].meta.as_ref().and_then(|m| m.q_values.clone()), Some(vec![0.9]));
    review_proc.shutdown().await.unwrap();
}

#[tokio::test]
async fn mortal_rejects_three_player_and_handles_choice_mapping_precision() {
    let sanma = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
    let (backend, _) = ScriptedBackend::new([]);
    assert!(matches!(
        MortalSeat::new(Seat::EAST, &sanma, backend).await,
        Err(MortalError::UnsupportedMode(GameMode::ThreePlayer))
    ));

    // 同牌种两张实体牌（摸到 copy 2，手牌已有 copy 1）：tsumogiri 精准区分摸切与手切。
    let in_hand = tile(TileType::PIN_5, 1);
    let drawn = tile(TileType::PIN_5, 2);
    let red = tile(TileType::PIN_5, 0);
    let opts = vec![
        Action::Discard(red),
        Action::Discard(in_hand),
        Action::Discard(drawn),
        Action::Riichi(in_hand),
        Action::Riichi(drawn),
    ];

    let aka = riichi_mahjong::rules::AkaDora::STANDARD_FOUR_PLAYER;
    let tsumogiri_ev = Event::Dahai { actor: 0, pai: "5p".into(), tsumogiri: Some(true) };
    assert_eq!(
        choice_from_mjai_action(&tsumogiri_ev, Seat::EAST, aka, Some(drawn), &opts).unwrap(),
        Action::Discard(drawn)
    );
    let tedashi_ev = Event::Dahai { actor: 0, pai: "5p".into(), tsumogiri: Some(false) };
    assert_eq!(
        choice_from_mjai_action(&tedashi_ev, Seat::EAST, aka, Some(drawn), &opts).unwrap(),
        Action::Discard(in_hand)
    );
    let red_ev = Event::Dahai { actor: 0, pai: "5pr".into(), tsumogiri: Some(false) };
    assert_eq!(
        choice_from_mjai_action(&red_ev, Seat::EAST, aka, Some(drawn), &opts).unwrap(),
        Action::Discard(red)
    );
    assert_eq!(
        choice_from_mjai_riichi_discard(&tedashi_ev, Seat::EAST, aka, Some(drawn), &opts).unwrap(),
        Action::Riichi(in_hand)
    );

    // 吃/碰/明杠响应无视 consumed 顺序并精确区分赤五。
    let p4 = tile(TileType::PIN_4, 0);
    let p6 = tile(TileType::PIN_6, 0);
    let chi_red = Response::Chi { tiles: [p4, red] };
    let chi_norm = Response::Chi { tiles: [p4, in_hand] };
    let responses = vec![Response::Pass, chi_red.clone(), chi_norm.clone()];
    let ev_chi = Event::Chi {
        actor: 1,
        target: 0,
        pai: "6p".into(),
        consumed: ["5pr".into(), "4p".into()],
    };
    assert_eq!(
        choice_from_mjai_response(&ev_chi, Seat::SOUTH, aka, &responses).unwrap(),
        chi_red
    );

    // 反向转换 action_to_mjai / response_to_mjai
    let riichi_events = action_to_mjai(&Action::Riichi(red), Seat::EAST, aka, Some(drawn), None);
    assert_eq!(
        riichi_events,
        vec![
            Event::Reach { actor: 0 },
            Event::Dahai { actor: 0, pai: "5pr".into(), tsumogiri: Some(false) },
        ]
    );
    let pon_ev = response_to_mjai(&chi_red, Seat::SOUTH, Seat::EAST, p6, aka);
    assert!(matches!(pon_ev, Event::Chi { actor: 1, target: 0, .. }));
    assert_eq!(mjai::parse_tile("5pr"), Some((TileType::PIN_5, true)));
}

#[tokio::test]
async fn mortal_reorders_delayed_kan_dora_before_dahai_and_reports_process_errors() {
    // 雀魂规则：大明杠的杠宝牌延迟到岭上摸牌后打牌时翻开（engine 顺序：TileDiscarded -> DoraIndicatorRevealed）。
    // Mortal 适配器必须重排为 [Dora(can_act=false), Dahai(can_act=true)]，确保 libriichi 保留响应候选。
    let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
    let mut engine = Engine::new(config.clone()).unwrap();

    // 东家首摸 1z 打出 1z；南家持三张 1z 大明杠；岭上摸牌后打出 9m；西家持 9m 对子可碰。
    let e0 = tile(TileType::EAST, 0);
    let wall = arranged_wall(
        &[
            (Seat::SOUTH, "111z234m567m234p9m"),
            (Seat::WEST, "99m123p456p789p22z"),
        ],
        &[e0],
    );
    let wid = match engine.next() {
        NextStep::AwaitWall { window_id } => window_id,
        _ => unreachable!(),
    };
    let step_deal = engine.submit(GameMessage::Wall { window_id: wid, wall });

    // 西家挂载 Mortal 观察者
    let (west_b, west_seen) = ScriptedBackend::new([MortalReply::from(Event::None)]);
    let mut west_mortal = MortalSeat::new(Seat::WEST, &config, west_b).await.unwrap();
    let _ = west_mortal.step_engine(&engine, &step_deal.changes).await.unwrap();

    // 东家切 1z
    let wid = match engine.next() {
        NextStep::Choose { window_id, .. } => window_id,
        _ => unreachable!(),
    };
    let step_e = engine.submit(GameMessage::Choose {
        window_id: wid,
        seat: Seat::EAST,
        choice: Choice::Action(Action::Discard(e0)),
    });
    let _ = west_mortal.step_engine(&engine, &step_e.changes).await.unwrap();

    // 南家大明杠 1z
    let wid = match engine.next() {
        NextStep::Choose { window_id, .. } => window_id,
        _ => unreachable!(),
    };
    let minkan = match engine.options(wid, Seat::SOUTH).unwrap() {
        riichi_mahjong::engine::ChoiceOptions::Responses(list) => list
            .iter()
            .find(|r| matches!(r, Response::Minkan { .. }))
            .unwrap()
            .clone(),
        _ => unreachable!(),
    };
    let step_kan = engine.submit(GameMessage::Choose {
        window_id: wid,
        seat: Seat::SOUTH,
        choice: Choice::Response(minkan),
    });
    let _ = west_mortal.step_engine(&engine, &step_kan.changes).await.unwrap();

    // 南家岭上后切 9m（触发延迟杠宝牌 + 西家碰 9m 响应窗）
    let wid = match engine.next() {
        NextStep::Choose { window_id, .. } => window_id,
        _ => unreachable!(),
    };
    let discard_9m = match engine.options(wid, Seat::SOUTH).unwrap() {
        riichi_mahjong::engine::ChoiceOptions::Actions(list) => list
            .iter()
            .find(|a| matches!(a, Action::Discard(t) if t.tile_type() == TileType::MAN_9))
            .unwrap()
            .clone(),
        _ => unreachable!(),
    };
    let step_after_kan = engine.submit(GameMessage::Choose {
        window_id: wid,
        seat: Seat::SOUTH,
        choice: Choice::Action(discard_9m),
    });
    let west_dec = west_mortal
        .step_engine(&engine, &step_after_kan.changes)
        .await
        .unwrap()
        .expect("west should be prompted to pon 9m");
    assert_eq!(west_dec.choice, Choice::Response(Response::Pass));

    {
        let log = west_seen.lock().unwrap();
        let dora_pos = log
            .iter()
            .position(|(ev, can_act)| matches!(ev, Event::Dora { .. }) && !can_act)
            .expect("dora event before dahai");
        let dahai_pos = log
            .iter()
            .rposition(|(ev, can_act)| matches!(ev, Event::Dahai { actor: 1, pai, .. } if pai == "9m") && *can_act)
            .expect("prompted dahai 9m");
        assert!(
            dora_pos < dahai_pos,
            "delayed kan dora must precede dahai for Mortal: dora={dora_pos}, dahai={dahai_pos}"
        );
    }

    // 验证子进程异常退出时准确捕获 stderr，以及超时保护。
    let crash_cfg = MortalProcessConfig::new("python")
        .args(["-c", "import sys; sys.stderr.write('boom-mortal\\n'); sys.exit(2)"])
        .reply_mode(ReplyMode::EveryEvent)
        .reply_timeout(Some(Duration::from_secs(5)));
    let mut crash_proc = MortalProcess::spawn(&crash_cfg, Seat::EAST).await.unwrap();
    let err = crash_proc
        .send(&Event::StartGame { names: vec![] }, false)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, MortalError::ProcessExited { stderr, .. } if stderr.contains("boom-mortal"))
            || matches!(&err, MortalError::Io(_)),
        "unexpected error: {err:?}"
    );

    let hang_cfg = MortalProcessConfig::new("python")
        .args(["-c", "import time; time.sleep(0.5)"])
        .reply_mode(ReplyMode::EveryEvent)
        .reply_timeout(Some(Duration::from_millis(120)));
    let mut hang_proc = MortalProcess::spawn(&hang_cfg, Seat::EAST).await.unwrap();
    let timeout_err = hang_proc
        .send(&Event::StartGame { names: vec![] }, false)
        .await
        .unwrap_err();
    assert!(matches!(timeout_err, MortalError::Timeout(_)));
    hang_proc.shutdown().await.unwrap();
}

#[tokio::test]
async fn mortal_mid_round_attach_and_recover_replays_round_history() {
    let mut config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Tonpuu);
    config.starting_points = 1_000;
    config.end.tobi = Tobi::BelowZero;

    let store = MemoryRecordStore::new();
    let runner = Runner::start(config.clone(), store.clone()).await.unwrap();
    let handle = runner.handle();

    // 东家摸切 5p#3，西家可直接荣和结束整场（飞人）。
    let p5_3 = tile(TileType::PIN_5, 3);
    let wall = arranged_wall(&[(Seat::WEST, "123456789m46p22z")], &[p5_3]);
    let NextStep::AwaitWall { window_id } = handle.current_request().await.unwrap().next else {
        unreachable!();
    };
    handle.submit(GameMessage::Wall { window_id, wall }).await.unwrap();
    let NextStep::Choose { window_id, .. } = handle.current_request().await.unwrap().next else {
        unreachable!();
    };
    handle
        .submit(GameMessage::Choose {
            window_id,
            seat: Seat::EAST,
            choice: Choice::Action(Action::Discard(p5_3)),
        })
        .await
        .unwrap();

    // 停机并通过 Runner::recover 在行牌中途恢复，再让西家 Mortal 中途挂载！
    runner.shutdown().await.unwrap();
    let recovered = Runner::recover(store).await.unwrap();
    let rec_handle = recovered.handle();

    // 验证 watch.round_history 完整包含本局自 RoundStarted 起的增量批。
    let probe = rec_handle.watch(Seat::WEST).await.unwrap();
    assert!(!probe.round_history.is_empty());
    assert!(matches!(
        probe.round_history[0].changes.first(),
        Some(riichi_mahjong::record::SeatVisibleChange::RoundStarted { .. })
    ));
    drop(probe);

    let (west_backend, west_seen) = ScriptedBackend::new([MortalReply {
        event: Event::Hora {
            actor: 2,
            target: 0,
            pai: Some("5p".into()),
            deltas: None,
            ura_markers: None,
        },
        meta: None,
    }]);
    let west_mortal = MortalSeat::new(Seat::WEST, &config, west_backend).await.unwrap();
    let driver = tokio::spawn(west_mortal.drive_runner(rec_handle.clone()));
    driver.await.unwrap().unwrap();

    assert_eq!(rec_handle.current_request().await.unwrap().next, NextStep::Finished);
    // 结束后再次 watch，round_history 应为空。
    assert!(rec_handle.watch(Seat::WEST).await.unwrap().round_history.is_empty());
    recovered.shutdown().await.unwrap();

    let log = west_seen.lock().unwrap();
    assert!(matches!(log[0], (Event::StartGame { .. }, false)));
    assert!(matches!(log[1], (Event::StartKyoku { .. }, false)));
    assert!(matches!(log[2], (Event::Tsumo { actor: 0, .. }, false)));
    assert!(matches!(log[3], (Event::Dahai { actor: 0, .. }, true)));
    assert!(log.iter().any(|(ev, _)| matches!(ev, Event::EndGame)));
}
