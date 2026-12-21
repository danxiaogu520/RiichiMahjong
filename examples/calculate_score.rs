use riichi_mahjong::algorithm::{agari_info, AgariContext, AgariMethod, AgariRiichi};
use riichi_mahjong::core::{GameMode, Hand, Melds, TileType};
use riichi_mahjong::rules::{GameConfig, GameLength};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
    let hand: Hand = "234m406p345s678s6m".parse()?;
    let win_tile = TileType::MAN_6.with_copy(1).unwrap();
    let dora_indicator = TileType::MAN_1.with_copy(0).unwrap();

    let ctx = AgariContext {
        mode: GameMode::FourPlayer,
        round_wind: TileType::EAST,
        seat_wind: TileType::SOUTH,
        method: AgariMethod::Tsumo,
        riichi: AgariRiichi::Normal { ippatsu: false },
        kita: Vec::new(),
        dora_indicators: vec![dora_indicator],
        ura_indicators: Vec::new(),
    };

    let info = agari_info(&hand, &Melds::default(), win_tile, &ctx, &config.agari)?;
    println!(
        "han={:?}, fu={:?}, base_points={}",
        info.han,
        info.fu,
        info.base_points()
    );
    Ok(())
}
