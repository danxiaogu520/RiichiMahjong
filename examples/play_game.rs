//! Drive one complete East match. The seeded shuffle is for repeatable demos only.
use riichi_mahjong::{
    bot::TsumogiriBot,
    core::{GameMode, Wall},
    engine::{Engine, GameChange, GameMessage, NextStep, SubmitStatus},
    rules::{GameConfig, GameLength},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mode = GameMode::FourPlayer;
    let mut engine = Engine::new(GameConfig::tenhou(mode, GameLength::Tonpuu))?;
    let mut seed = 42u64;
    loop {
        let message = match engine.next() {
            NextStep::AwaitWall { window_id } => {
                let mut tiles = mode.tile_set().tiles().collect::<Vec<_>>();
                for i in (1..tiles.len()).rev() {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    tiles.swap(i, (seed >> 32) as usize % (i + 1));
                }
                GameMessage::Wall {
                    window_id,
                    wall: Wall::new(tiles)?,
                }
            }
            NextStep::Choose { window_id, pending } => {
                let seat = *mode.seats().iter().find(|&&s| pending[s]).unwrap();
                let view = engine.view_for(seat)?;
                let choice = TsumogiriBot.choose(&view).ok_or("no legal move")?;
                GameMessage::Choose {
                    window_id,
                    seat,
                    choice,
                }
            }
            NextStep::Finished => break,
        };
        let step = engine.submit(message);
        if let SubmitStatus::Rejected(reason) = step.status {
            return Err(format!("rejected message: {reason:?}").into());
        }
        for change in step.changes {
            if let GameChange::GameEnded { result } = change {
                println!("Final points: {:?}", result.points);
            }
        }
    }
    Ok(())
}
