use riichi_mahjong::{
    core::{GameMode, Wall},
    engine::{Engine, GameMessage, NextStep},
    engine_log::{decode_jsonl, encode_jsonl, EngineLog, LogEntry, MessageId},
    rules::{GameConfig, GameLength},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mode = GameMode::ThreePlayer;
    let config = GameConfig::majsoul(mode, GameLength::Tonpuu);
    let mut engine = Engine::new(config.clone())?;
    let mut log = EngineLog::new(config);
    let NextStep::AwaitWall { window_id } = engine.next() else {
        unreachable!()
    };
    // Use a fixed tile order for the demo.
    let message = GameMessage::Wall {
        window_id,
        wall: Wall::new(mode.tile_set().tiles().collect::<Vec<_>>())?,
    };
    let message_id = MessageId::new(1);
    log.events.push(LogEntry::MessageReceived {
        message_id,
        message: message.clone(),
    });
    let step = engine.submit(message);
    log.events.push(LogEntry::MessageProcessed {
        message_id,
        status: step.status,
        changes: step.changes,
        next: step.next,
    });
    let saved = encode_jsonl(&log)?;
    let restored = decode_jsonl(saved)?.verify_replay()?;
    assert!(restored.trailing_received.is_none());
    assert_eq!(restored.engine, engine);
    println!("Resume at {:?}", restored.engine.next());
    Ok(())
}
