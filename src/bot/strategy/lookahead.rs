use crate::algorithm::{DiscardAnalysis, DrawAnalysis};
use crate::core::{Action, Tile};
use crate::engine::PlayerView;

/// Sum of shanten reductions over ordered pairs of unseen physical tiles.
/// After the first draw, prefer lower shanten and then the widest second draw.
/// Includes sideways improvements. Assumes two uninterrupted draws, with no calls.
fn progress(hand: &DrawAnalysis, mut unseen: [u8; 34]) -> u32 {
    let n: u32 = unseen.iter().copied().map(u32::from).sum();
    if n < 2 {
        return 0;
    }
    let mut total = 0;
    for kind in hand.tile_set().tile_types() {
        let copies = u32::from(unseen[kind.index()]);
        if copies == 0 {
            continue;
        }
        let mut counts = *hand.counts();
        if counts.add(kind).is_none() {
            continue;
        }
        unseen[kind.index()] -= 1;
        if let Some(draw) = DiscardAnalysis::new(&counts, hand.tile_set()) {
            let target = draw.shanten();
            let outs = draw
                .discards()
                .filter(|(_, child)| child.shanten() == target)
                .map(|(_, child)| child.remaining_ukeire_count(&unseen))
                .max()
                .unwrap_or(0);
            total += copies * (u32::from(target < hand.shanten()) * (n - 1) + u32::from(outs));
        }
        unseen[kind.index()] += 1;
    }
    total
}

pub(super) fn best(v: &PlayerView, actions: &[Action], baseline: Tile) -> Option<Tile> {
    let r = v.round.as_ref()?;
    if r.live_remaining <= v.config.mode.player_count()
        || r.players.get(v.observer)?.riichi.is_active()
    {
        return None;
    }
    let analysis = v.discard_analysis()?;
    let target = analysis.after_discard(baseline.tile_type())?.shanten();
    if target <= 0 {
        return None;
    }
    let unseen = v.remaining_invisible()?;
    let mut cache = [None; 34];
    actions
        .iter()
        .filter_map(|a| {
            let Action::Discard(t) = *a else {
                return None;
            };
            let kind = t.tile_type();
            let child = analysis.after_discard(kind)?;
            if child.shanten() != target {
                return None;
            }
            let score = *cache[kind.index()].get_or_insert_with(|| progress(&child, unseen));
            Some((
                (
                    score,
                    child.remaining_ukeire_count(&unseen),
                    !v.config.agari.is_aka(t),
                    t == baseline,
                ),
                t,
            ))
        })
        .max_by_key(|(key, _)| *key)
        .map(|(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithm::TileCounts;
    use crate::core::{GameMode, Hand, TileType};
    #[test]
    fn second_draw_consumes_first_copy() {
        let hand: Hand = "1123z".parse().unwrap();
        let d = DrawAnalysis::new(
            &TileCounts::from_hand(&hand).unwrap(),
            GameMode::FourPlayer.tile_set(),
        )
        .unwrap();
        assert_eq!(d.shanten(), 1);
        let mut unseen = [0; 34];
        unseen[TileType::SOUTH.index()] = 1;
        unseen[TileType::NORTH.index()] = 1;
        // S,N reaches tenpai on the first draw. N,S reaches it on the second.
        assert_eq!(progress(&d, unseen), 2);
        unseen[TileType::NORTH.index()] = 0;
        assert_eq!(progress(&d, unseen), 0);
        unseen[TileType::SOUTH.index()] = 2;
        // Both permutations reach tenpai and then win.
        assert_eq!(progress(&d, unseen), 4);
    }
    #[test]
    fn only_uses_offered_discards() {
        let v =
            super::super::tests::turn(GameMode::FourPlayer, "147m258p369s1122z", TileType::WEST);
        let t = TileType::WEST.with_copy(0).unwrap();
        assert_eq!(best(&v, &[Action::Discard(t)], t), Some(t));
        assert_eq!(best(&v, &[], t), None);
    }
}
