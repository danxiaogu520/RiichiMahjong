use riichi_mahjong::{core::Seat, engine::EventTracker, import};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let game = import::parse(include_bytes!(
        "../tests/fixtures/replay/tenhou-three-player.xml"
    ))?;
    println!("{:?}, {} events", game.source, game.len());
    let mut tracker = EventTracker::for_seat(game.config.clone(), Seat::EAST)?;
    for event in &game.events {
        tracker.apply_observation(event)?;
    }
    println!("Points after playback: {:?}", tracker.points());
    Ok(())
}
