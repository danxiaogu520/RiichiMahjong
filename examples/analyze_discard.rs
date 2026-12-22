use riichi_mahjong::algorithm::{shanten, DiscardAnalysis, TileCounts};
use riichi_mahjong::core::{TileSet, TileType};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let counts: TileCounts = "123m456p789s11223z".parse()?;
    assert_eq!(shanten(&counts, TileSet::FourPlayer), 0);

    let analysis = DiscardAnalysis::new(&counts, TileSet::FourPlayer).unwrap();
    for (discard, after) in analysis.discards() {
        if after.shanten() == 0 {
            println!(
                "discard {discard} -> tenpai, {} waits ({} tiles)",
                after.wait_mask().len(),
                after.theoretical_ukeire_count(),
            );
        }
    }

    assert_eq!(
        analysis
            .after_discard(TileType::WEST)
            .unwrap()
            .theoretical_ukeire_count(),
        4
    );
    Ok(())
}
