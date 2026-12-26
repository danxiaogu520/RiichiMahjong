#![cfg(feature = "record")]

use riichi_mahjong::{
    bot::{RandomBot, TsumogiriBot},
    core::{GameMode, Seat, SeatMap, Wall},
    engine::{Engine, EventTracker, GameChange, GameMessage, NextStep, SubmitStatus},
    record::Record,
    rules::{GameConfig, GameLength},
    trace::{decode_jsonl, encode_jsonl, try_project_changes, EngineLog, LogEntry, MessageId},
};

#[test]
fn resume_v020_opening() {
    let log = decode_jsonl(include_bytes!("fixtures/v0.2.0/engine.jsonl")).unwrap();
    let record: Record =
        serde_json::from_slice(include_bytes!("fixtures/v0.2.0/record.json")).unwrap();
    let replay = log.verify_replay().unwrap();
    assert!(replay.trailing_received.is_none());
    assert_eq!(log.to_record().unwrap(), record);
    let NextStep::Choose { window_id, pending } = replay.engine.next() else {
        panic!("expected opening draw")
    };
    assert_eq!(window_id.raw(), 2);
    assert!(pending[Seat::EAST]);
    let view = record.view_for(Seat::EAST).unwrap();
    assert_eq!(
        view.remaining_invisible(),
        replay
            .engine
            .view_for(Seat::EAST)
            .unwrap()
            .remaining_invisible()
    );
    assert!(TsumogiriBot.choose(&view).is_some());
}

fn play(seed: u64, log: &mut EngineLog) {
    let mode = log.config.mode;
    let mut engine = Engine::new(log.config.clone()).unwrap();
    let mut clients = SeatMap::from_fn(mode, |s| {
        EventTracker::for_seat(log.config.clone(), s).unwrap()
    });
    let mut bot = RandomBot::new(seed);
    let mut rng = seed;
    let mut result = None;
    for id in 1..=50_000 {
        let message = match engine.next() {
            NextStep::AwaitWall { window_id } => {
                let mut tiles = mode.tile_set().tiles().collect::<Vec<_>>();
                for i in (1..tiles.len()).rev() {
                    rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                    tiles.swap(i, (rng >> 32) as usize % (i + 1));
                }
                GameMessage::Wall {
                    window_id,
                    wall: Wall::new(tiles).unwrap(),
                }
            }
            NextStep::Choose { window_id, pending } => {
                let seat = *mode.seats().iter().find(|&&s| pending[s]).unwrap();
                let view = engine.view_for(seat).unwrap();
                let streamed = clients[seat].view_for(seat).unwrap();
                assert_eq!(view.points, streamed.points);
                assert_eq!(view.remaining_invisible(), streamed.remaining_invisible());
                let choice = if seed.is_multiple_of(5) {
                    TsumogiriBot.choose(&view)
                } else {
                    bot.choose(&view)
                }
                .unwrap();
                GameMessage::Choose {
                    window_id,
                    seat,
                    choice,
                }
            }
            NextStep::Finished => break,
        };
        let message_id = MessageId::new(id);
        log.events.push(LogEntry::MessageReceived {
            message_id,
            message: message.clone(),
        });
        let step = engine.submit(message);
        log.events.push(LogEntry::MessageProcessed {
            message_id,
            status: step.status.clone(),
            changes: step.changes.clone(),
            next: step.next,
        });
        assert!(!matches!(step.status, SubmitStatus::Rejected(_)));
        for &seat in mode.seats() {
            for change in try_project_changes(&step.changes, seat, mode).unwrap() {
                clients[seat].apply_visible_change(&change).unwrap();
            }
            assert_eq!(clients[seat].points(), &engine.state().points);
        }
        for change in step.changes {
            if let GameChange::GameEnded {
                result: final_scores,
            } = change
            {
                result = Some(final_scores);
            }
        }
    }
    assert_eq!(engine.next(), NextStep::Finished);
    assert_eq!(log.verify_replay().unwrap().engine, engine);
    let record = log.to_record().unwrap();
    assert_eq!(
        record.result.as_ref(),
        Some(&result.expect("missing final scores"))
    );
    record.audit_verified(None).unwrap();
    for &seat in mode.seats() {
        let end = record.view_for(seat).unwrap();
        assert_eq!(end.points, Some(engine.state().points));
        assert!(end.round.is_none());
    }
}

fn parameter(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .map(|n| n.parse().expect("expected an unsigned integer"))
        .unwrap_or(default)
}

#[test]
fn seeded_full_matches() {
    let start = parameter("MATCH_SEED", 42);
    let count = parameter("MATCH_COUNT", 6);
    assert!(count > 0);
    for offset in 0..count {
        let seed = start.wrapping_add(offset);
        let mode = if seed.is_multiple_of(2) {
            GameMode::ThreePlayer
        } else {
            GameMode::FourPlayer
        };
        let preset = [
            GameConfig::majsoul,
            GameConfig::tenhou,
            GameConfig::riichi_city,
        ][(seed / 2 % 3) as usize];
        let length = if (seed / 6).is_multiple_of(2) {
            GameLength::Hanchan
        } else {
            GameLength::Tonpuu
        };
        let mut log = EngineLog::new(preset(mode, length));
        if let Err(error) =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(seed, &mut log)))
        {
            eprintln!("Reproduce with MATCH_SEED={seed} MATCH_COUNT=1 cargo test --release --test full_matches seeded_full_matches");
            if let Ok(path) = std::env::var("MATCH_FAILURE_DIR") {
                let path = std::path::Path::new(&path);
                // A validation failure can prevent normal log encoding.
                let (extension, data) = match encode_jsonl(&log) {
                    Ok(data) => ("jsonl", data),
                    Err(_) => (
                        "raw.json",
                        serde_json::to_string(&(&log.config, &log.events)).unwrap(),
                    ),
                };
                if let Err(err) = std::fs::create_dir_all(path).and_then(|_| {
                    std::fs::write(path.join(format!("seed-{seed}.{extension}")), data)
                }) {
                    eprintln!("Could not save failure log: {err}");
                }
            }
            std::panic::resume_unwind(error);
        }
    }
}
