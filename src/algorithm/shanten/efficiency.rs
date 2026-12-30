use super::{
    DiscardAnalysis, DrawAnalysis, ShantenBreakdown, TileCounts, TileMask, TileSet, TileType,
};

/// One draw and discard preserving shanten and increasing unseen effective copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Improvement {
    pub draw: TileType,
    pub discard: TileType,
    /// Effective types still unseen after drawing and discarding.
    pub ukeire: TileMask,
    /// Unseen effective copies after this exchange.
    pub remaining_count: u16,
    /// Increase over the unseen effective copies before drawing.
    pub gain: u16,
}

/// Shape and unseen draw counts after discarding a particular tile type.
/// Both masks exclude exhausted types. Counts are copies, not distinct types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DiscardReport {
    pub discard: TileType,
    pub shanten: ShantenBreakdown,
    pub ukeire: TileMask,
    pub ukeire_count: u16,
    pub improvements: TileMask,
    /// Each improving draw contributes its copies once across all discard paths.
    pub improvement_count: u16,
}

// Cap once against the original hand. A discard stays visible even if the
// caller supplied more unseen copies than could exist outside the hand.
struct Unseen {
    counts: [u8; 34],
    available: TileMask,
}

impl Unseen {
    fn new(hand: &TileCounts, tile_set: TileSet, unseen: &[u8; 34]) -> Self {
        let mut counts = [0; 34];
        let mut available = TileMask::EMPTY;
        for kind in tile_set.tile_types() {
            let i = kind.index();
            counts[i] = unseen[i].min(4 - hand.get(kind));
            if counts[i] > 0 {
                available.insert(kind);
            }
        }
        Self { counts, available }
    }

    fn count(&self, mask: TileMask) -> u16 {
        mask.iter().map(|t| u16::from(self.counts[t.index()])).sum()
    }
}

impl DrawAnalysis {
    /// Unseen draws allowing a same-shanten discard with strictly more unseen
    /// effective copies. Effective draws themselves are excluded. Supply the
    /// same counts as for [`Self::remaining_ukeire`].
    pub fn remaining_improvements_mask(&self, unseen: &[u8; 34]) -> TileMask {
        let pool = Unseen::new(self.counts(), self.tile_set(), unseen);
        self.improving_types(&pool, pool.count(self.ukeire_mask()))
    }

    /// All qualifying exchanges for [`Self::remaining_improvements_mask`],
    /// ordered by draw then discard. The drawn copy is consumed and the
    /// discarded copy stays visible. No move legality or yaku checks are made.
    pub fn improvement_paths(&self, unseen: &[u8; 34]) -> Vec<Improvement> {
        let pool = Unseen::new(self.counts(), self.tile_set(), unseen);
        let mut paths = Vec::new();
        self.visit_improvements(&pool, pool.count(self.ukeire_mask()), |path| {
            paths.push(path);
            false
        });
        paths.sort_unstable_by_key(|path| (path.draw, path.discard));
        paths
    }

    fn improving_types(&self, pool: &Unseen, baseline: u16) -> TileMask {
        let mut result = TileMask::EMPTY;
        self.visit_improvements(pool, baseline, |path| result.insert(path.draw));
        result
    }

    fn visit_improvements(
        &self,
        pool: &Unseen,
        baseline: u16,
        mut visit: impl FnMut(Improvement) -> bool,
    ) {
        // Even a theoretically equal or narrower wait can have more unseen copies.
        let candidates = pool.available.difference(self.ukeire_mask());
        self.visit_swaps(
            candidates,
            |_| TileMask::EMPTY,
            |draw, discard, _, mask| {
                let mut ukeire = mask & pool.available;
                let remaining_count = pool.count(ukeire) - u16::from(ukeire.contains(draw));
                if remaining_count <= baseline {
                    return false;
                }
                if pool.counts[draw.index()] == 1 {
                    ukeire.remove(draw);
                }
                visit(Improvement {
                    draw,
                    discard,
                    ukeire,
                    remaining_count,
                    gain: remaining_count - baseline,
                })
            },
        );
    }
}

impl DiscardAnalysis {
    /// Lazily evaluates each held type in ascending index order. Supply unseen
    /// counts from before the discard, indexed by [`TileType::index`]. Each
    /// row uses the same pool. Filter against legal actions separately.
    /// For cheaper queries without improvement search, use [`Self::discards`].
    pub fn discard_reports(&self, unseen: &[u8; 34]) -> impl Iterator<Item = DiscardReport> + '_ {
        let pool = Unseen::new(self.counts(), self.tile_set(), unseen);
        self.discards().map(move |(discard, child)| {
            let ukeire = child.ukeire_mask() & pool.available;
            let ukeire_count = pool.count(ukeire);
            let improvements = child.improving_types(&pool, ukeire_count);
            DiscardReport {
                discard,
                shanten: child.shanten_breakdown(),
                ukeire,
                ukeire_count,
                improvements,
                improvement_count: pool.count(improvements),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithm::test_support::hand;

    #[test]
    fn an_equal_tanki_can_improve_but_consumes_one_copy() {
        let analysis = DrawAnalysis::new(&hand("123m5p"), TileSet::FourPlayer).unwrap();
        let five = TileType::PIN_5;
        let six = TileType::PIN_6;
        let mut unseen = [0; 34];
        unseen[five.index()] = 1;
        unseen[six.index()] = 4;
        assert!(!analysis.improvements_mask().contains(six));
        assert_eq!(
            analysis.remaining_improvements_mask(&unseen),
            TileMask::singleton(six)
        );
        assert_eq!(
            analysis.improvement_paths(&unseen),
            [Improvement {
                draw: six,
                discard: five,
                ukeire: TileMask::singleton(six),
                remaining_count: 3,
                gain: 2,
            }]
        );
        unseen[six.index()] = 2;
        assert!(analysis.improvement_paths(&unseen).is_empty());
        unseen[six.index()] = 0;
        assert!(analysis.remaining_improvements_mask(&unseen).is_empty());
    }

    #[test]
    fn multiple_discards_count_the_same_draw_only_once() {
        let analysis = DiscardAnalysis::new(&hand("11m237z"), TileSet::ThreePlayer).unwrap();
        let mut unseen = [0; 34];
        unseen[TileType::NORTH.index()] = 4;
        unseen[TileType::MAN_2.index()] = 4; // Excluded in sanma.
        let row = analysis
            .discard_reports(&unseen)
            .find(|r| r.discard == TileType::CHUN)
            .unwrap();
        assert_eq!(row.shanten.minimum(), 1);
        assert_eq!(row.ukeire_count, 0);
        assert_eq!(row.improvements, TileMask::singleton(TileType::NORTH));
        assert_eq!(row.improvement_count, 4);
        let child = analysis.after_discard(row.discard).unwrap();
        let paths = child.improvement_paths(&unseen);
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].discard, TileType::SOUTH);
        assert_eq!(paths[1].discard, TileType::WEST);
        assert!(paths.iter().all(|path| path.remaining_count == 3));
    }

    #[test]
    fn cap_before_discarding_and_never_restore_a_visible_copy() {
        let analysis = DiscardAnalysis::new(&hand("11z"), TileSet::FourPlayer).unwrap();
        let row = analysis.discard_reports(&[u8::MAX; 34]).next().unwrap();
        assert_eq!(row.ukeire_count, 2);
        assert_eq!(row.improvements.len(), 33);
        assert_eq!(row.improvement_count, 132);
        let dead = analysis.discard_reports(&[0; 34]).next().unwrap();
        assert_eq!(dead.shanten.minimum(), 0);
        assert!(dead.ukeire.is_empty() && dead.improvements.is_empty());
    }
}
