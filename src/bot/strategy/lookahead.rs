use crate::algorithm::{DrawAnalysis, TileMask};
use crate::core::{Action, Tile, TileType};
use crate::engine::PlayerView;

// Compare only first discards tied at the same shanten, with the same
// unseen counts. Cutting A then B or B then A gives the same concealed
// hand and consumes the same draw X. The target shanten also has to match,
// so store effective and sideways draws separately.
struct Exchanges {
    sideways: [TileMask; 34],
    effective: [TileMask; 34],
    widths: [[[u8; 2]; 34]; 34],
}

impl Exchanges {
    fn new() -> Self {
        Self {
            sideways: [TileMask::EMPTY; 34],
            effective: [TileMask::EMPTY; 34],
            widths: [[[0; 2]; 34]; 34],
        }
    }

    /// Sum of shanten reductions over ordered pairs of unseen physical tiles.
    /// After the first draw, prefer lower shanten and then the widest second draw.
    /// Includes sideways improvements. Assumes two uninterrupted draws, with no calls.
    fn progress(&mut self, cut: TileType, hand: &DrawAnalysis, unseen: &[u8; 34]) -> u32 {
        let n: u32 = unseen.iter().copied().map(u32::from).sum();
        if n < 2 {
            return 0;
        }
        let effective = hand.ukeire_mask();
        // One effective width is bounded by the 136 physical tiles.
        let baseline = hand.remaining_ukeire_count(unseen) as u8;
        // Store each bit of the unseen count as a separate tile mask.
        let mut copies = [0u64; 3];
        let mut capped = TileMask::EMPTY;
        let mut draws = TileMask::EMPTY;
        let mut best = [0u8; 34];
        for kind in hand.tile_set().tile_types() {
            let i = kind.index();
            let count = unseen[i].min(4 - hand.counts().get(kind));
            for (bit, kinds) in copies.iter_mut().enumerate() {
                *kinds |= u64::from((count >> bit) & 1) << i;
            }
            if count < unseen[i] {
                capped.insert(kind);
            }
            if count != 0 {
                draws.insert(kind);
                let improves = effective.contains(kind);
                // Discarding an ineffective draw leaves the same effective copies.
                best[kind.index()] = self.widths[cut.index()][kind.index()][usize::from(improves)]
                    .max(if improves { 0 } else { baseline });
            }
        }
        let sideways = draws.difference(effective);
        // Keep X == A. The reverse search omits discarding its draw and
        // accounts for that choice using its own baseline instead.
        let reusable = draws.difference(TileMask::singleton(cut));
        hand.visit_swaps(
            draws,
            |second| {
                reusable
                    & ((sideways & self.sideways[second.index()])
                        | (effective & self.effective[second.index()]))
            },
            |draw, second, _, mask| {
                // The draw consumes one copy. Only an over-reported unseen
                // count could gain a copy from lifting the concealed limit.
                let [ones, twos, fours] =
                    copies.map(|bits| (bits & mask.bits()).count_ones() as u8);
                let width = ones + 2 * twos + 4 * fours - u8::from(mask.contains(draw))
                    + u8::from(capped.contains(second) && mask.contains(second));
                let outs = &mut best[draw.index()];
                *outs = (*outs).max(width);
                let reverse = &mut self.widths[second.index()][draw.index()]
                    [usize::from(effective.contains(draw))];
                *reverse = (*reverse).max(width);
                false
            },
        );
        self.sideways[cut.index()] = sideways;
        self.effective[cut.index()] = effective & draws;
        draws
            .iter()
            .map(|kind| {
                let immediate = u32::from(effective.contains(kind)) * (n - 1);
                u32::from(unseen[kind.index()]) * (immediate + u32::from(best[kind.index()]))
            })
            .sum()
    }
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
    let best = analysis.best_discards(crate::bot::offered_discards(actions));
    let mut scores = [(0, 0); 34];
    if best.len() > 1 {
        let unseen = v.remaining_invisible()?;
        let mut exchanges = Exchanges::new();
        for kind in best {
            let child = analysis.after_discard(kind)?;
            scores[kind.index()] = (
                exchanges.progress(kind, &child, &unseen),
                child.remaining_ukeire_count(&unseen),
            );
        }
    }
    actions
        .iter()
        .filter_map(|a| {
            let Action::Discard(t) = *a else {
                return None;
            };
            let kind = t.tile_type();
            if !best.contains(kind) {
                return None;
            }
            Some((
                (
                    scores[kind.index()],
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
    use crate::algorithm::{DiscardAnalysis, TileCounts};
    use crate::core::{GameMode, Hand, TileType};

    fn progress(hand: &DrawAnalysis, unseen: [u8; 34]) -> u32 {
        Exchanges::new().progress(TileType::EAST, hand, &unseen)
    }

    #[test]
    fn reversed_discard_pairs_match_independent_searches() {
        use crate::bot::arena::Stream;
        let mut rng = Stream(487);
        for mode in [GameMode::FourPlayer, GameMode::ThreePlayer] {
            let set = mode.tile_set();
            let mut wall: Vec<_> = set.tiles().collect();
            for n in [5, 8, 11, 14] {
                for _ in 0..32 {
                    rng.shuffle(&mut wall);
                    let counts = TileCounts::from_tiles(&wall[..n]).unwrap();
                    let analysis = DiscardAnalysis::new(&counts, set).unwrap();
                    let mut unseen = [0; 34];
                    let mut offered = TileMask::EMPTY;
                    for kind in set.tile_types() {
                        unseen[kind.index()] = (rng.next() as u8 % 5).min(4 - counts.get(kind));
                        if !rng.next().is_multiple_of(4) {
                            offered.insert(kind);
                        }
                    }
                    let mut shared = Exchanges::new();
                    for cut in analysis.best_discards(offered) {
                        let hand = analysis.after_discard(cut).unwrap();
                        assert_eq!(
                            shared.progress(cut, &hand, &unseen),
                            progress(&hand, unseen),
                            "{mode:?} {counts} - {cut}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn swap_search_matches_drawing_then_trying_every_discard() {
        for mode in [GameMode::FourPlayer, GameMode::ThreePlayer] {
            for notation in [
                "1z",
                "1111m",
                "1123z",
                "23456p55s",
                "333444p4456s",
                "119m19p19s123456z",
                "1199m1122p3344s1z",
                "19m158p258s11234z",
                "11119999m111p55s",
                "1112345678999p",
            ] {
                let counts: TileCounts = notation.parse().unwrap();
                let set = mode.tile_set();
                let hand = DrawAnalysis::new(&counts, set).unwrap();
                let mut unseen = [0; 34];
                for kind in set.tile_types() {
                    unseen[kind.index()] = (kind.index() as u8 % 5).min(4 - counts.get(kind));
                }
                // Check ordinary visibility and a pool that exceeds the
                // physical limit for every held kind.
                for unseen in [unseen, [4; 34]] {
                    let n: u32 = unseen.iter().copied().map(u32::from).sum();
                    let mut expected = 0;
                    for draw in set.tile_types() {
                        let copies = u32::from(unseen[draw.index()]);
                        if copies == 0 || counts.get(draw) == 4 {
                            continue;
                        }
                        let mut drawn = counts;
                        drawn.add(draw).unwrap();
                        let next = DiscardAnalysis::new(&drawn, set).unwrap();
                        let mut left = unseen;
                        left[draw.index()] -= 1;
                        let width = next
                            .discards()
                            .filter(|(_, child)| child.shanten() == next.shanten())
                            .map(|(_, child)| child.remaining_ukeire_count(&left))
                            .max()
                            .unwrap_or(0);
                        expected += copies
                            * (u32::from(next.shanten() < hand.shanten()) * (n - 1)
                                + u32::from(width));
                    }
                    assert_eq!(
                        progress(&hand, unseen),
                        expected,
                        "{mode:?} {notation} {unseen:?}"
                    );
                }
            }
        }
    }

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
