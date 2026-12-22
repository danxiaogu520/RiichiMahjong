use riichi_mahjong::algorithm::{shanten, DiscardAnalysis, DrawAnalysis, HandPattern, TileCounts};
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

    // Only our hand and two discarded East tiles are visible in this example.
    let mut unseen = counts.as_array().map(|held| 4 - held);
    unseen[TileType::EAST.index()] -= 2;
    for row in analysis.discard_reports(&unseen) {
        println!(
            "discard {} -> {} shanten, {} effective types ({} copies), {} improving types ({} copies)",
            row.discard, row.shanten.minimum(), row.ukeire.len(), row.ukeire_count,
            row.improvements.len(), row.improvement_count,
        );
    }
    let tenpai = analysis.after_discard(TileType::WEST).unwrap();
    assert_eq!(tenpai.remaining_ukeire_count(&unseen), 2);
    let one_away = analysis.after_discard(TileType::PIN_5).unwrap();
    for path in one_away.improvement_paths(&unseen) {
        println!(
            "after cutting 5p, draw {} and cut {} -> {} effective copies (+{})",
            path.draw, path.discard, path.remaining_count, path.gain,
        );
    }

    let mixed = DrawAnalysis::new(&"1122334455667m".parse()?, TileSet::FourPlayer).unwrap();
    let breakdown = mixed.shanten_breakdown();
    assert_eq!(breakdown.standard, 0);
    assert_eq!(breakdown.chiitoitsu, Some(0));
    assert_eq!(mixed.ukeire_mask_for(HandPattern::Chiitoitsu).len(), 1);
    println!("1122334455667m -> {breakdown:?}");
    Ok(())
}
