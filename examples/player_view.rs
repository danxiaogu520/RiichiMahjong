use riichi_mahjong::{bot::EfficiencyBot, core::Seat, import};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let game = import::parse(include_bytes!(
        "../tests/fixtures/replay/tenhou-four-player-finished.json"
    ))?;
    let east = game.project(Seat::EAST)?;
    assert!(east.view_for(Seat::SOUTH).is_err());
    // Even East's timeline contains future events. Give the bot only the current view.
    for count in 1..=east.len() {
        let view = east.view_at(count, Seat::EAST)?;
        if let Some(choice) = EfficiencyBot.choose(&view) {
            println!("East after {count} observations: {choice:?}");
            return Ok(());
        }
    }
    Err("no decision found".into())
}
