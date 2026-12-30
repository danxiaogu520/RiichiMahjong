//! Application costs. Each metric is a median over seven warmed batches.
use riichi_mahjong::{
    bot::{evaluate, EfficiencyBot, StrategyBot, StrategyConfig, TsumogiriBot},
    core::{GameMode, Seat, Wall},
    engine::{Engine, EventTracker, GameMessage, NextStep, SubmitStatus},
    import,
    rules::{GameConfig, GameLength},
    runner::{MemoryLogStore, Runner},
    trace::{decode_jsonl, decode_line, encode_jsonl, LogEntry, LogLine},
};
use std::{
    hint::black_box,
    time::{Duration, Instant},
};

fn measure<T>(name: &str, units: usize, mut run: impl FnMut() -> T) {
    black_box(run());
    let mut samples = [0.0; 7];
    for sample in &mut samples {
        let start = Instant::now();
        let mut passes = 0;
        loop {
            black_box(run());
            passes += 1;
            if start.elapsed() >= Duration::from_millis(25) {
                break;
            }
        }
        *sample = start.elapsed().as_secs_f64() * 1e9 / (passes * units) as f64;
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "{name:30} median {:11.1} ns/op  min {:11.1}  max {:11.1}",
        samples[3], samples[0], samples[6]
    );
}

fn replays() {
    let opening = br#"[{"name":".lq.RecordNewRound","data":{
      "chang":0,"ju":0,"ben":0,"liqibang":0,"scores":[25000,25000,25000,25000],
      "dora":"1m","tiles0":["1m","2m","3m","4m","5m","6m","7m","8m","9m","1p","2p","3p","4p","5p"]
    }}]"#;
    measure("parse_majsoul_opening", 1, || {
        import::parse(black_box(opening)).unwrap()
    });
    let fixtures: [(&str, &[u8]); 4] = [
        (
            "tenhou_json",
            include_bytes!("../tests/fixtures/replay/tenhou-four-player-finished.json"),
        ),
        (
            "tenhou_xml",
            include_bytes!("../tests/fixtures/replay/tenhou-three-player.xml"),
        ),
        (
            "riichi_city",
            include_bytes!("../tests/fixtures/replay/riichi-city-three-player.json"),
        ),
        (
            "mjai",
            include_bytes!("../tests/fixtures/replay/majsoul-three-player.mjai.jsonl"),
        ),
    ];
    for (source, bytes) in fixtures {
        measure(&format!("parse_{source}"), 1, || {
            import::parse(black_box(bytes)).unwrap()
        });
        let game = import::parse(bytes).unwrap();
        let seat = Seat::EAST;
        println!(
            "  {source}: {} events, {} input bytes",
            game.len(),
            bytes.len()
        );
        measure(&format!("audit_{source}"), 1, || game.audit(None).unwrap());
        measure(&format!("project_{source}"), 1, || {
            game.project(seat).unwrap()
        });
        measure(&format!("stream_{source}"), 1, || {
            let mut tracker = EventTracker::for_seat(game.config.clone(), seat).unwrap();
            for event in &game.events {
                tracker.apply_observation(event).unwrap();
            }
            tracker.view_for(seat).unwrap()
        });
        if source == "tenhou_json" {
            measure("stream_tenhou_json_views", 1, || {
                let mut tracker = EventTracker::for_seat(game.config.clone(), seat).unwrap();
                let mut view = None;
                for event in &game.events {
                    // Keep the previous view until its replacement is ready.
                    tracker.apply_observation(event).unwrap();
                    view = Some(black_box(tracker.view_for(seat).unwrap()));
                }
                view
            });
            measure("export_mjai_jsonl", 1, || game.to_mjai_jsonl().unwrap());
            measure("export_mjai_seat", 1, || {
                game.seat_mjai_events(seat).unwrap()
            });
        }
        for (position, count) in [
            ("start", 2),
            ("middle", game.len() / 2),
            ("end", game.len()),
        ] {
            measure(&format!("seek_{source}_{position}"), 1, || {
                game.view_at(black_box(count), seat).unwrap()
            });
        }
    }
}

fn matches_and_decisions() {
    for (label, mode) in [
        ("sanma", GameMode::ThreePlayer),
        ("yonma", GameMode::FourPlayer),
    ] {
        let config = GameConfig::majsoul(mode, GameLength::Tonpuu);
        // One rotation plays one full match per seat.
        measure(&format!("match_{label}"), mode.player_count(), || {
            evaluate(&config, 42, 1, |_, view| TsumogiriBot.choose(view)).unwrap()
        });
        measure(
            &format!("efficiency_match_{label}"),
            mode.player_count(),
            || evaluate(&config, 42, 1, |_, view| EfficiencyBot.choose(view)).unwrap(),
        );
        let bot = StrategyBot::default();
        measure(
            &format!("strategy_match_{label}"),
            mode.player_count(),
            || evaluate(&config, 42, 1, |_, view| bot.choose(view)).unwrap(),
        );
    }

    let mode = GameMode::FourPlayer;
    let config = GameConfig::majsoul(mode, GameLength::Tonpuu);
    let mut engine = Engine::new(config.clone()).unwrap();
    let NextStep::AwaitWall { window_id } = engine.next() else {
        unreachable!()
    };
    let mut tiles = mode.tile_set().tiles().collect::<Vec<_>>();
    let mut seed = 42u64;
    for i in (1..tiles.len()).rev() {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        tiles.swap(i, (seed >> 32) as usize % (i + 1));
    }
    let message = GameMessage::Wall {
        window_id,
        wall: Wall::new(tiles).unwrap(),
    };
    assert_eq!(
        engine.submit(message.clone()).status,
        SubmitStatus::Accepted
    );
    measure("engine_view", 1, || engine.view_for(Seat::EAST).unwrap());
    let view = engine.view_for(Seat::EAST).unwrap();
    measure("bot_efficiency", 1, || {
        EfficiencyBot.choose(black_box(&view)).unwrap()
    });
    for (name, lookahead, samples) in [
        ("strategy", false, 0),
        ("lookahead", true, 0),
        ("rollout", false, 2),
    ] {
        let bot = StrategyBot::new(StrategyConfig {
            lookahead,
            samples,
            seed: 42,
            ..Default::default()
        });
        measure(&format!("bot_{name}"), 1, || {
            bot.choose(black_box(&view)).unwrap()
        });
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    measure("runner_open_and_recover", 1, || {
        runtime.block_on(async {
            let store = MemoryLogStore::new();
            let runner = Runner::start(config.clone(), store.clone()).await.unwrap();
            let handle = runner.handle();
            let mut east = handle.watch(Seat::EAST).await.unwrap();
            handle.submit(message.clone()).await.unwrap();
            black_box(east.updates.recv().await.unwrap().unwrap());
            runner.shutdown().await.unwrap();
            Runner::recover(store)
                .await
                .unwrap()
                .shutdown()
                .await
                .unwrap();
        })
    });
    recorded_match(&runtime);
}

fn recorded_match(runtime: &tokio::runtime::Runtime) {
    let mut lines = include_str!("fixtures/kan-riichi-pon.jsonl")
        .lines()
        .map(|line| decode_line(line).unwrap());
    let Some(LogLine::Header { config }) = lines.next() else {
        panic!("expected fixture header")
    };
    let messages: Vec<_> = lines
        .map(|line| match line {
            LogLine::Event(LogEntry::MessageReceived { message, .. }) => message,
            _ => panic!("expected fixture receipt"),
        })
        .collect();
    let run = || {
        runtime.block_on(async {
            let store = MemoryLogStore::new();
            let runner = Runner::start(config.clone(), store.clone()).await.unwrap();
            let handle = runner.handle();
            for message in &messages {
                handle.submit(message.clone()).await.unwrap();
            }
            runner.shutdown().await.unwrap();
            store
        })
    };
    let store = run();
    let bytes = store.snapshot().unwrap().bytes;
    let log = decode_jsonl(&bytes).unwrap();
    log.validate_complete().unwrap();
    assert_eq!(encode_jsonl(&log).unwrap().as_bytes(), bytes.as_slice());
    let record = log.to_record().unwrap();
    measure("runner_submit_match", 1, run);
    measure("runner_recover_match", 1, || {
        runtime.block_on(async {
            let runner = Runner::recover(store.clone()).await.unwrap();
            runner.shutdown().await.unwrap();
        })
    });
    measure("engine_log_encode", 1, || encode_jsonl(&log).unwrap());
    measure("engine_log_decode", 1, || decode_jsonl(&bytes).unwrap());
    measure("engine_log_validate", 1, || log.validate().unwrap());
    measure("engine_log_history", 1, || {
        log.seat_history(Seat::EAST).unwrap()
    });
    measure("engine_log_record", 1, || log.to_record().unwrap());
    measure("project_engine_record", 1, || {
        record.project(Seat::EAST).unwrap()
    });
}

fn main() {
    if cfg!(debug_assertions) {
        return;
    }
    println!("application_perf suite v1");
    replays();
    matches_and_decisions();
}
