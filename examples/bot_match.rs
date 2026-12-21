//! Compare default StrategyBot in slot zero with EfficiencyBot in every other seat.
//! Arguments are rotation cycles, trials per candidate, and optional "lookahead".
use riichi_mahjong::{
    bot::{evaluate, EfficiencyBot, StrategyBot, StrategyConfig},
    rules::{GameConfig, GameLength, GameMode},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let cycles = args.next().as_deref().unwrap_or("1").parse::<u32>()?;
    let samples = args.next().as_deref().unwrap_or("0").parse::<u16>()?;
    let bot = StrategyBot::new(StrategyConfig {
        samples,
        seed: 42,
        lookahead: args.next().as_deref() == Some("lookahead"),
        ..Default::default()
    });
    for mode in [GameMode::ThreePlayer, GameMode::FourPlayer] {
        let cfg = GameConfig::majsoul(mode, GameLength::Tonpuu);
        let stats = evaluate(&cfg, 42, cycles, |slot, view| {
            if slot == 0 {
                bot.choose(view)
            } else {
                EfficiencyBot.choose(view)
            }
        })?;
        println!("{mode:?} {stats:#?}");
    }
    Ok(())
}
