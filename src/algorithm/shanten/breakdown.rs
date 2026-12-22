use super::{
    counts_in_tile_set, DiscardAnalysis, DrawAnalysis, Prepared, Special, TileCounts, TileMask,
    TileSet,
};

/// Target for shanten and theoretical effective draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandPattern {
    /// Minimize shanten across all applicable patterns.
    Any,
    Standard,
    Chiitoitsu,
    Kokushi,
}

/// Independent shanten values, with -1 for a complete pattern.
/// Seven pairs and thirteen orphans only apply to 13 or 14 concealed tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShantenBreakdown {
    pub standard: i8,
    pub chiitoitsu: Option<i8>,
    pub kokushi: Option<i8>,
}

impl ShantenBreakdown {
    /// The same value as [`crate::algorithm::shanten()`].
    pub fn minimum(&self) -> i8 {
        self.standard
            .min(self.chiitoitsu.unwrap_or(i8::MAX))
            .min(self.kokushi.unwrap_or(i8::MAX))
    }

    /// Returns `None` for an inapplicable pattern.
    pub fn for_pattern(&self, pattern: HandPattern) -> Option<i8> {
        match pattern {
            HandPattern::Any => Some(self.minimum()),
            HandPattern::Standard => Some(self.standard),
            HandPattern::Chiitoitsu => self.chiitoitsu,
            HandPattern::Kokushi => self.kokushi,
        }
    }
}

/// Returns per-pattern shanten for a `3n+1` or `3n+2` concealed hand.
/// Invalid sizes and tiles outside the selected tile set return `None`.
pub fn shanten_breakdown(counts: &TileCounts, tile_set: TileSet) -> Option<ShantenBreakdown> {
    let total = counts.total();
    if total.is_multiple_of(3) || !counts_in_tile_set(counts, tile_set) {
        return None;
    }
    Some(Prepared::new(counts, usize::from(total / 3), tile_set).breakdown())
}

impl Prepared {
    fn breakdown(&self) -> ShantenBreakdown {
        ShantenBreakdown {
            standard: self.standard_distance() as i8 - 1,
            chiitoitsu: self.special.map(Special::chiitoitsu),
            kokushi: self.special.map(Special::kokushi),
        }
    }
}

impl DiscardAnalysis {
    /// Per-pattern shanten before choosing a discard.
    pub fn shanten_breakdown(&self) -> ShantenBreakdown {
        self.prepared.breakdown()
    }
}

impl DrawAnalysis {
    /// Per-pattern shanten before drawing.
    pub fn shanten_breakdown(&self) -> ShantenBreakdown {
        self.prepared.breakdown()
    }

    /// Draws lowering the selected pattern's own shanten. Returns an empty
    /// mask for inapplicable patterns. `Any` uses the overall minimum, so
    /// progress toward a more distant pattern alone does not qualify.
    pub fn ukeire_mask_for(&self, pattern: HandPattern) -> TileMask {
        if pattern == HandPattern::Any {
            return self.ukeire_mask();
        }
        let Some(before) = self.shanten_breakdown().for_pattern(pattern) else {
            return TileMask::EMPTY;
        };
        let mut result = TileMask::EMPTY;
        for kind in self.tile_set().tile_types() {
            let held = self.counts().get(kind);
            if held == 4 {
                continue;
            }
            let change = self.prepared.replacement(kind, held + 1);
            let after = match pattern {
                HandPattern::Standard => {
                    let distance = match self.tile_set() {
                        TileSet::FourPlayer => {
                            self.prepared.standard_distance_with_in::<false>(change)
                        }
                        TileSet::ThreePlayer => {
                            self.prepared.standard_distance_with_in::<true>(change)
                        }
                    };
                    distance as i8 - 1
                }
                HandPattern::Chiitoitsu => change.special.expect("applicable pattern").chiitoitsu(),
                HandPattern::Kokushi => change.special.expect("applicable pattern").kokushi(),
                HandPattern::Any => unreachable!(),
            };
            if after < before {
                result.insert(kind);
            }
        }
        result
    }
}
