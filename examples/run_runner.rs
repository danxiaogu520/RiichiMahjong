use riichi_mahjong::{
    core::{GameMode, Seat, Wall},
    engine::{GameMessage, NextStep},
    rules::{GameConfig, GameLength},
    runner::{MemoryLogStore, Runner},
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mode = GameMode::FourPlayer;
    let config = GameConfig::tenhou(mode, GameLength::Tonpuu);
    let store = MemoryLogStore::new();
    let runner = Runner::start(config, store.clone()).await?;
    let handle = runner.handle();
    let mut east = handle.watch(Seat::EAST).await?;
    let NextStep::AwaitWall { window_id } = handle.current_request().await?.next else {
        unreachable!()
    };
    // The application supplies the wall. This demo uses a fixed order.
    let wall = Wall::new(mode.tile_set().tiles().collect::<Vec<_>>())?;
    let receipt = handle.submit(GameMessage::Wall { window_id, wall }).await?;
    let update = east.updates.recv().await?.ok_or("stream closed")?;
    println!("East received {} changes", update.changes.len());
    runner.shutdown().await?;
    let resumed = Runner::recover(store).await?;
    assert_eq!(resumed.handle().current_request().await?.next, receipt.next);
    resumed.shutdown().await?;
    Ok(())
}
