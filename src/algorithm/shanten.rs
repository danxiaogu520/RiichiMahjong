mod breakdown;
mod efficiency;

pub use breakdown::{shanten_breakdown, HandPattern, ShantenBreakdown};
pub use efficiency::{DiscardReport, Improvement};

use std::sync::OnceLock;

use super::shape::ORPHANS;
use super::{TileCounts, TileMask};
use crate::core::{TileSet, TileType};

const GROUP_COUNTS: usize = 5;
const SUIT_PROFILES: usize = 126;
const HONOR_PROFILES: usize = 55;
const MERGED_PROFILES: usize = 180;
const SANMA_MAN_PROFILES: usize = 10;

const ORPHAN_BITS: u64 = {
    let mut bits = 0;
    let mut i = 0;
    while i < ORPHANS.len() {
        bits |= 1 << ORPHANS[i].index();
        i += 1;
    }
    bits
};

const SUIT_HI_ENTRIES: usize = 5usize.pow(6);
const SUIT_PAGE_SIZE: usize = 5usize.pow(3);
const SUIT_PAGES: usize = 1024;

const HONOR_HI_ENTRIES: usize = 5usize.pow(5);
const HONOR_PAGE_SIZE: usize = 5usize.pow(2);
const HONOR_PAGES: usize = 105;

const SANMA_MAN_ENTRIES: usize = 5 * 5;

const SUIT_DIR_BYTES: usize = SUIT_HI_ENTRIES * 2;
const SUIT_PAGES_OFFSET: usize = SUIT_DIR_BYTES;
const HONOR_DIR_OFFSET: usize = SUIT_PAGES_OFFSET + SUIT_PAGES * SUIT_PAGE_SIZE;
const HONOR_PAGES_OFFSET: usize = HONOR_DIR_OFFSET + HONOR_HI_ENTRIES;
const TWO_SUITS_OFFSET: usize = HONOR_PAGES_OFFSET + HONOR_PAGES * HONOR_PAGE_SIZE;
const THREE_SUITS_OFFSET: usize = TWO_SUITS_OFFSET + SUIT_PROFILES * SUIT_PROFILES;
const STANDARD_DISTANCE_OFFSET: usize = THREE_SUITS_OFFSET + MERGED_PROFILES * SUIT_PROFILES;
const SANMA_MAN_KEYS_OFFSET: usize =
    STANDARD_DISTANCE_OFFSET + MERGED_PROFILES * HONOR_PROFILES * GROUP_COUNTS;
const SANMA_NONSEQ_OFFSET: usize = SANMA_MAN_KEYS_OFFSET + SANMA_MAN_ENTRIES;
const LOOKUP_SIZE: usize = SANMA_NONSEQ_OFFSET + SANMA_MAN_PROFILES * HONOR_PROFILES;

// 固定长度使表文件缺失、截短或误换时在编译期暴露。
// 由 tools/generate_shanten_lookup.py 从零计算并生成。
static SHANTEN_LOOKUP: &[u8; LOOKUP_SIZE] = include_bytes!("../../data/shanten_lookup.bin");

const POW5_SUIT_HI: [usize; 6] = [3125, 625, 125, 25, 5, 1];
const POW5_SUIT_LO: [usize; 3] = [25, 5, 1];
const POW5_HONOR_HI: [usize; 5] = [625, 125, 25, 5, 1];
const POW5_HONOR_LO: [usize; 2] = [5, 1];

#[inline(always)]
fn base5(slice: &[u8]) -> usize {
    slice.iter().fold(0, |acc, &n| acc * 5 + usize::from(n))
}

// The first six ranks of each number suit are three base-25
// digits. Pack the three pairs into u16 lanes. Each digit <= 24,
// so the largest weighted sum (5^6 - 1) fits without spilling.
#[inline(always)]
fn suit_hi(tiles: &[u8]) -> usize {
    let bytes = u64::from_le_bytes(tiles[..8].try_into().unwrap());
    // Ignore ranks 7 and 8 in the loaded word. For each pair, the
    // earlier rank is the most significant base-5 digit.
    let first = bytes & 0x00ff_00ff_00ff;
    let second = (bytes >> 8) & 0x00ff_00ff_00ff;
    let pairs = first * 5 + second;
    let weights = (625u64 << 32) | (25u64 << 16) | 1;
    ((pairs.wrapping_mul(weights) >> 32) & 0xffff) as usize
}

#[inline(always)]
fn suit_page(hi: usize) -> usize {
    let offset = hi * 2;
    usize::from(u16::from_le_bytes([
        SHANTEN_LOOKUP[offset],
        SHANTEN_LOOKUP[offset + 1],
    ]))
}

#[inline(always)]
fn suit_key_at(page: usize, lo: usize) -> usize {
    usize::from(SHANTEN_LOOKUP[SUIT_PAGES_OFFSET + page * SUIT_PAGE_SIZE + lo])
}

#[inline(always)]
fn honor_page(hi: usize) -> usize {
    usize::from(SHANTEN_LOOKUP[HONOR_DIR_OFFSET + hi])
}

#[inline(always)]
fn honor_key_at(page: usize, lo: usize) -> usize {
    usize::from(SHANTEN_LOOKUP[HONOR_PAGES_OFFSET + page * HONOR_PAGE_SIZE + lo])
}

#[inline(always)]
fn suit_key(tiles: &[u8]) -> usize {
    suit_key_at(suit_page(suit_hi(tiles)), base5(&tiles[6..9]))
}

#[inline(always)]
fn honor_key(tiles: &[u8]) -> usize {
    honor_key_at(honor_page(base5(&tiles[..5])), base5(&tiles[5..7]))
}

#[inline(always)]
fn sanma_man_key_at(index: usize) -> usize {
    usize::from(SHANTEN_LOOKUP[SANMA_MAN_KEYS_OFFSET + index])
}

#[inline(always)]
fn sanma_man_key(man1: u8, man9: u8) -> usize {
    sanma_man_key_at(usize::from(man1) * 5 + usize::from(man9))
}

#[inline(always)]
fn merge_two(first: usize, second: usize) -> usize {
    usize::from(SHANTEN_LOOKUP[TWO_SUITS_OFFSET + first * SUIT_PROFILES + second])
}

#[inline(always)]
fn merge_three(two: usize, third: usize) -> usize {
    usize::from(SHANTEN_LOOKUP[THREE_SUITS_OFFSET + two * SUIT_PROFILES + third])
}

#[inline(always)]
fn merge_sanma_nonseq(sanma_man: usize, honors: usize) -> usize {
    usize::from(SHANTEN_LOOKUP[SANMA_NONSEQ_OFFSET + sanma_man * HONOR_PROFILES + honors])
}

#[inline(always)]
fn standard_distance_from_keys(numbers: usize, nonseq: usize, groups: usize) -> u8 {
    let profile = numbers * HONOR_PROFILES + nonseq;
    SHANTEN_LOOKUP[STANDARD_DISTANCE_OFFSET + profile * GROUP_COUNTS + groups]
}

#[inline(always)]
fn counts_in_tile_set(counts: &TileCounts, tile_set: TileSet) -> bool {
    match tile_set {
        TileSet::FourPlayer => true,
        TileSet::ThreePlayer => counts.as_array()[1..8].iter().all(|&count| count == 0),
    }
}

fn shanten_full(counts: &TileCounts) -> i8 {
    let total = counts.total();
    if total.is_multiple_of(3) {
        return i8::MAX;
    }
    let groups = usize::from(total / 3);
    let a = counts.as_array();
    let man = suit_key(&a[..9]);
    let pin = suit_key(&a[9..18]);
    let sou = suit_key(&a[18..27]);
    let honors = honor_key(&a[27..34]);
    let two = merge_two(man, pin);
    let three = merge_three(two, sou);
    let standard = standard_distance_from_keys(three, honors, groups);
    let distance = if groups == 4 && standard > u8::from(total == 13) {
        standard.min(Special::new(counts).distance())
    } else {
        standard
    };
    distance as i8 - 1
}

fn shanten_sanma(counts: &TileCounts) -> i8 {
    let total = counts.total();
    let a = counts.as_array();
    if total.is_multiple_of(3) || a[1..8].iter().any(|&count| count != 0) {
        return i8::MAX;
    }
    let groups = usize::from(total / 3);
    let pin = suit_key(&a[9..18]);
    let sou = suit_key(&a[18..27]);
    let man = sanma_man_key(a[0], a[8]);
    let honors = honor_key(&a[27..34]);
    let two = merge_two(pin, sou);
    let nonseq = merge_sanma_nonseq(man, honors);
    let standard = standard_distance_from_keys(two, nonseq, groups);
    let distance = if groups == 4 && standard > u8::from(total == 13) {
        standard.min(Special::new(counts).distance())
    } else {
        standard
    };
    distance as i8 - 1
}

#[derive(Debug, Default, Clone, Copy)]
struct Special {
    distinct: i8,
    pairs: i8,
    orphans: i8,
    orphan_pairs: i8,
}

impl Special {
    fn new(counts: &TileCounts) -> Self {
        // Four reductions on the same contiguous tiles let the compiler
        // vectorize both special hands without gathering the 13 orphans.
        const IS_ORPHAN: [i8; 34] = {
            let mut mask = [0; 34];
            let mut i = 0;
            while i < ORPHANS.len() {
                mask[ORPHANS[i].index()] = 1;
                i += 1;
            }
            mask
        };
        let mut result = Self::default();
        for (&count, orphan) in counts.as_array().iter().zip(IS_ORPHAN) {
            let distinct = i8::from(count != 0);
            let pair = i8::from(count >= 2);
            result.distinct += distinct;
            result.pairs += pair;
            result.orphans += orphan & distinct;
            result.orphan_pairs += orphan & pair;
        }
        result
    }

    #[inline(always)]
    fn changed(mut self, kind: TileType, old: u8, new: u8) -> Self {
        let distinct = i8::from(new != 0) - i8::from(old != 0);
        let pairs = i8::from(new >= 2) - i8::from(old >= 2);
        self.distinct += distinct;
        self.pairs += pairs;
        if kind.is_terminal_or_honor() {
            self.orphans += distinct;
            self.orphan_pairs += pairs;
        }
        self
    }

    #[inline(always)]
    fn chiitoitsu(self) -> i8 {
        self.chiitoitsu_distance() as i8 - 1
    }

    #[inline(always)]
    fn kokushi(self) -> i8 {
        self.kokushi_distance() as i8 - 1
    }

    #[inline(always)]
    fn chiitoitsu_distance(self) -> u8 {
        (7 - self.pairs + (7 - self.distinct).max(0)) as u8
    }

    #[inline(always)]
    fn kokushi_distance(self) -> u8 {
        (14 - self.orphans - i8::from(self.orphan_pairs != 0)) as u8
    }

    #[inline(always)]
    fn distance(self) -> u8 {
        self.chiitoitsu_distance().min(self.kokushi_distance())
    }

    fn draw_bits(self, counts: &TileCounts, distance: u8) -> u64 {
        // Seven pairs needs another singleton to pair or, below seven
        // distinct kinds, a new kind. Orphans needs a missing orphan or
        // the first pair. Neither pattern can benefit from a third copy.
        let seven = self.chiitoitsu_distance() == distance;
        let thirteen = self.kokushi_distance() == distance;
        if !seven && !thirteen {
            return 0;
        }
        let mut missing = 0;
        let mut singles = 0;
        for (i, &n) in counts.as_array().iter().enumerate() {
            missing |= u64::from(n == 0) << i;
            singles |= u64::from(n == 1) << i;
        }
        let mut bits = 0;
        if seven {
            bits |= singles;
            if self.distinct < 7 {
                bits |= missing;
            }
        }
        if thirteen {
            bits |= ORPHAN_BITS & missing;
            if self.orphan_pairs == 0 {
                bits |= ORPHAN_BITS & singles;
            }
        }
        bits
    }
}

/// Computes the shanten number of a `3n + 1` or `3n + 2` concealed hand under `tile_set`.
///
/// Returns `-1` for a complete hand, `0` for tenpai, or `i8::MAX` if the hand is empty,
/// has a tile count divisible by 3, or contains tiles outside `tile_set`.
/// Use [`try_shanten`] to distinguish invalid input before doing arithmetic.
#[inline]
pub fn shanten(counts: &TileCounts, tile_set: TileSet) -> i8 {
    match tile_set {
        TileSet::FourPlayer => shanten_full(counts),
        TileSet::ThreePlayer => shanten_sanma(counts),
    }
}

/// Returns [`shanten()`] for a valid concealed hand. Empty hands, sizes divisible
/// by three and tiles outside the selected tile set return `None`.
///
/// ```
/// use riichi_mahjong::{algorithm::try_shanten, core::TileSet};
/// let hand = "123m456p789s1122z".parse().unwrap();
/// assert_eq!(try_shanten(&hand, TileSet::FourPlayer), Some(0));
/// assert_eq!(try_shanten(&hand, TileSet::ThreePlayer), None);
/// ```
#[inline]
pub fn try_shanten(counts: &TileCounts, tile_set: TileSet) -> Option<i8> {
    let value = shanten(counts, tile_set);
    (value != i8::MAX).then_some(value)
}

#[derive(Debug, Clone, Copy)]
struct Replacement {
    suit: usize,
    hi: usize,
    lo: usize,
    page: usize,
    key: u8,
    special: Option<Special>,
}

/// Fixed target, including while an improvement search temporarily holds 3n tiles.
///
/// Suit merging is commutative and associative:
/// - In `TileSet::FourPlayer`, caching `[merge(pin, sou), merge(man, sou), merge(man, pin)]`
///   and `three = merge(man, pin, sou)` with `nonseq = honors` queries any single-tile
///   change in 1–2 table lookups.
/// - In `TileSet::ThreePlayer`, `1m/9m` cannot form sequences and are merged with honors into
///   `nonseq = merge_sanma_nonseq(man_19, honors)`, while `numbers = merge(pin, sou)`
///   reuses the identical 180-profile two-suit table.
#[derive(Debug, Clone, Copy)]
struct Prepared {
    counts: TileCounts,
    tile_set: TileSet,
    groups: usize,
    hi: [usize; 4],
    lo: [usize; 4],
    page: [usize; 4],
    keys: [u8; 4],
    two_others: [u8; 3],
    numbers: u8,
    nonseq: u8,
    special: Option<Special>,
}

impl Prepared {
    fn new(counts: &TileCounts, groups: usize, tile_set: TileSet) -> Self {
        let a = counts.as_array();
        let hi_pin = suit_hi(&a[9..18]);
        let hi_sou = suit_hi(&a[18..27]);
        let hi_honors = base5(&a[27..32]);
        let lo_pin = base5(&a[15..18]);
        let lo_sou = base5(&a[24..27]);
        let lo_honors = base5(&a[32..34]);

        let page_pin = suit_page(hi_pin);
        let page_sou = suit_page(hi_sou);
        let page_honors = honor_page(hi_honors);
        let pin = suit_key_at(page_pin, lo_pin);
        let sou = suit_key_at(page_sou, lo_sou);
        let honors = honor_key_at(page_honors, lo_honors);
        let two_ps = merge_two(pin, sou);

        let (hi_man, lo_man, page_man, man, two_others, numbers, nonseq) = match tile_set {
            TileSet::FourPlayer => {
                let hi_man = suit_hi(&a[..9]);
                let lo_man = base5(&a[6..9]);
                let page_man = suit_page(hi_man);
                let man = suit_key_at(page_man, lo_man);
                let two_ms = merge_two(man, sou);
                let two_mp = merge_two(man, pin);
                let three = merge_three(two_mp, sou);
                (
                    hi_man,
                    lo_man,
                    page_man,
                    man,
                    [two_ps as u8, two_ms as u8, two_mp as u8],
                    three as u8,
                    honors as u8,
                )
            }
            TileSet::ThreePlayer => {
                let lo_man = usize::from(a[0]) * 5 + usize::from(a[8]);
                let man = sanma_man_key_at(lo_man);
                let nonseq = merge_sanma_nonseq(man, honors);
                (
                    0,
                    lo_man,
                    0,
                    man,
                    [two_ps as u8, 0, 0],
                    two_ps as u8,
                    nonseq as u8,
                )
            }
        };

        Self {
            counts: *counts,
            tile_set,
            groups,
            hi: [hi_man, hi_pin, hi_sou, hi_honors],
            lo: [lo_man, lo_pin, lo_sou, lo_honors],
            page: [page_man, page_pin, page_sou, page_honors],
            keys: [man as u8, pin as u8, sou as u8, honors as u8],
            two_others,
            numbers,
            nonseq,
            special: (groups == 4).then(|| Special::new(counts)),
        }
    }

    #[inline(always)]
    fn standard_distance(&self) -> u8 {
        standard_distance_from_keys(
            usize::from(self.numbers),
            usize::from(self.nonseq),
            self.groups,
        )
    }

    #[inline(always)]
    fn distance(&self) -> u8 {
        let standard = self.standard_distance();
        self.special
            .map_or(standard, |s| standard.min(s.distance()))
    }

    #[inline(always)]
    fn replacement(&self, kind: TileType, new: u8) -> Replacement {
        match self.tile_set {
            TileSet::FourPlayer => self.replacement_in::<false>(kind, new),
            TileSet::ThreePlayer => self.replacement_in::<true>(kind, new),
        }
    }

    #[inline(always)]
    fn replacement_in<const SANMA: bool>(&self, kind: TileType, new: u8) -> Replacement {
        debug_assert!(self.tile_set.contains_type(kind));
        let index = kind.index();
        let suit = index / 9;
        let pos = index % 9;
        let old = self.counts.get(kind);
        let add = new > old;
        debug_assert_eq!(old.abs_diff(new), 1);

        let (hi, lo, page, key) = if SANMA && suit == 0 {
            let step = if pos == 0 {
                5
            } else {
                debug_assert_eq!(pos, 8);
                1
            };
            let nl = if add {
                self.lo[0] + step
            } else {
                self.lo[0] - step
            };
            let nk = sanma_man_key_at(nl);
            (0, nl, 0, nk)
        } else if suit == 3 {
            if pos < 5 {
                let step = POW5_HONOR_HI[pos];
                let nh = if add {
                    self.hi[3] + step
                } else {
                    self.hi[3] - step
                };
                let np = honor_page(nh);
                let nk = honor_key_at(np, self.lo[3]);
                (nh, self.lo[3], np, nk)
            } else {
                let step = POW5_HONOR_LO[pos - 5];
                let nl = if add {
                    self.lo[3] + step
                } else {
                    self.lo[3] - step
                };
                let nk = honor_key_at(self.page[3], nl);
                (self.hi[3], nl, self.page[3], nk)
            }
        } else if pos < 6 {
            let step = POW5_SUIT_HI[pos];
            let nh = if add {
                self.hi[suit] + step
            } else {
                self.hi[suit] - step
            };
            let np = suit_page(nh);
            let nk = suit_key_at(np, self.lo[suit]);
            (nh, self.lo[suit], np, nk)
        } else {
            let step = POW5_SUIT_LO[pos - 6];
            let nl = if add {
                self.lo[suit] + step
            } else {
                self.lo[suit] - step
            };
            let nk = suit_key_at(self.page[suit], nl);
            (self.hi[suit], nl, self.page[suit], nk)
        };

        Replacement {
            suit,
            hi,
            lo,
            page,
            key: key as u8,
            special: self.special.map(|s| s.changed(kind, old, new)),
        }
    }

    #[inline(always)]
    fn distance_with(&self, change: Replacement) -> u8 {
        match self.tile_set {
            TileSet::FourPlayer => self.distance_with_in::<false>(change),
            TileSet::ThreePlayer => self.distance_with_in::<true>(change),
        }
    }

    #[inline(always)]
    fn distance_with_in<const SANMA: bool>(&self, change: Replacement) -> u8 {
        let standard = self.standard_distance_with_in::<SANMA>(change);
        change
            .special
            .map_or(standard, |s| standard.min(s.distance()))
    }

    #[inline(always)]
    fn standard_distance_with_in<const SANMA: bool>(&self, change: Replacement) -> u8 {
        if !SANMA {
            if change.suit == 3 {
                standard_distance_from_keys(
                    usize::from(self.numbers),
                    usize::from(change.key),
                    self.groups,
                )
            } else {
                let three = merge_three(
                    usize::from(self.two_others[change.suit]),
                    usize::from(change.key),
                );
                standard_distance_from_keys(three, usize::from(self.nonseq), self.groups)
            }
        } else {
            match change.suit {
                0 => {
                    let nonseq =
                        merge_sanma_nonseq(usize::from(change.key), usize::from(self.keys[3]));
                    standard_distance_from_keys(usize::from(self.numbers), nonseq, self.groups)
                }
                1 => {
                    let two = merge_two(usize::from(change.key), usize::from(self.keys[2]));
                    standard_distance_from_keys(two, usize::from(self.nonseq), self.groups)
                }
                2 => {
                    let two = merge_two(usize::from(self.keys[1]), usize::from(change.key));
                    standard_distance_from_keys(two, usize::from(self.nonseq), self.groups)
                }
                _ => {
                    let nonseq =
                        merge_sanma_nonseq(usize::from(self.keys[0]), usize::from(change.key));
                    standard_distance_from_keys(usize::from(self.numbers), nonseq, self.groups)
                }
            }
        }
    }

    #[inline(always)]
    fn replaced(&self, counts: TileCounts, change: Replacement) -> Self {
        let mut next = *self;
        let suit = change.suit;
        next.counts = counts;
        next.special = change.special;
        next.hi[suit] = change.hi;
        next.lo[suit] = change.lo;
        next.page[suit] = change.page;
        next.keys[suit] = change.key;
        match self.tile_set {
            TileSet::FourPlayer => {
                if suit < 3 {
                    let man = usize::from(next.keys[0]);
                    let pin = usize::from(next.keys[1]);
                    let sou = usize::from(next.keys[2]);
                    match suit {
                        0 => {
                            next.two_others[1] = merge_two(man, sou) as u8;
                            next.two_others[2] = merge_two(man, pin) as u8;
                        }
                        1 => {
                            next.two_others[0] = merge_two(pin, sou) as u8;
                            next.two_others[2] = merge_two(man, pin) as u8;
                        }
                        _ => {
                            next.two_others[0] = merge_two(pin, sou) as u8;
                            next.two_others[1] = merge_two(man, sou) as u8;
                        }
                    }
                    next.numbers = merge_three(usize::from(next.two_others[2]), sou) as u8;
                } else {
                    next.nonseq = change.key;
                }
            }
            TileSet::ThreePlayer => {
                if suit == 1 || suit == 2 {
                    let two = merge_two(usize::from(next.keys[1]), usize::from(next.keys[2])) as u8;
                    next.two_others[0] = two;
                    next.numbers = two;
                } else {
                    next.nonseq =
                        merge_sanma_nonseq(usize::from(next.keys[0]), usize::from(next.keys[3]))
                            as u8;
                }
            }
        }
        next
    }

    fn without(&self, kind: TileType) -> Option<Self> {
        let mut counts = self.counts;
        counts.remove(kind)?;
        Some(self.replaced(counts, self.replacement(kind, counts.get(kind))))
    }

    fn improving_draws(&self, distance: u8) -> TileMask {
        // One draw can reduce each distance by at most one. Only patterns
        // tied for the current minimum can therefore supply effective draws.
        let mut bits = self
            .special
            .map_or(0, |s| s.draw_bits(&self.counts, distance));
        let numbers = usize::from(self.numbers);
        let nonseq = usize::from(self.nonseq);
        if standard_distance_from_keys(numbers, nonseq, self.groups) == distance {
            let suited = |n| standard_distance_from_keys(n, nonseq, self.groups) < distance;
            let honors = |h| standard_distance_from_keys(numbers, h, self.groups) < distance;
            match self.tile_set {
                TileSet::FourPlayer => {
                    for (suit, &other) in self.two_others.iter().enumerate() {
                        bits |= self.draw_bits_in::<false>(suit, |key| {
                            suited(merge_three(usize::from(other), key))
                        });
                    }
                    bits |= self.draw_bits_in::<true>(3, honors);
                }
                TileSet::ThreePlayer => {
                    let [man, pin, sou, z] = self.keys.map(usize::from);
                    bits |= self.draw_bits_in::<false>(1, |key| suited(merge_two(key, sou)));
                    bits |= self.draw_bits_in::<false>(2, |key| suited(merge_two(pin, key)));
                    bits |=
                        self.draw_bits_in::<true>(3, |key| honors(merge_sanma_nonseq(man, key)));
                    for (index, step) in [(0, 5), (8, 1)] {
                        if self.counts.as_array()[index] < 4 {
                            let key = sanma_man_key_at(self.lo[0] + step);
                            bits |= u64::from(honors(merge_sanma_nonseq(key, z))) << index;
                        }
                    }
                }
            }
        }
        if self.tile_set == TileSet::ThreePlayer {
            bits &= !0xfe; // Seven pairs cannot add 2m..8m in sanma.
        }
        TileMask::from_low_bits(bits)
    }

    // Within one block the other suits and the merge operation are fixed.
    // Changing a high digit selects a new page, a low digit stays on it.
    #[inline(always)]
    fn draw_bits_in<const HONORS: bool>(
        &self,
        suit: usize,
        improves: impl Fn(usize) -> bool,
    ) -> u64 {
        let (high, low): (&[usize], &[usize]) = if HONORS {
            (&POW5_HONOR_HI, &POW5_HONOR_LO)
        } else {
            (&POW5_SUIT_HI, &POW5_SUIT_LO)
        };
        let key_at = if HONORS { honor_key_at } else { suit_key_at };
        let page_at = if HONORS { honor_page } else { suit_page };
        let start = suit * 9;
        let held = &self.counts.as_array()[start..];
        let mut bits = 0;
        for (pos, &step) in high.iter().enumerate() {
            if held[pos] < 4 {
                let page = page_at(self.hi[suit] + step);
                bits |= u64::from(improves(key_at(page, self.lo[suit]))) << pos;
            }
        }
        for (offset, &step) in low.iter().enumerate() {
            let pos = high.len() + offset;
            if held[pos] < 4 {
                bits |= u64::from(improves(key_at(self.page[suit], self.lo[suit] + step))) << pos;
            }
        }
        bits << start
    }
}

fn copies(counts: &TileCounts, mask: TileMask) -> u16 {
    mask.into_iter()
        .map(|kind| u16::from(4 - counts.get(kind)))
        .sum()
}

/// Reusable analysis of a `3n+1` concealed hand before drawing.
#[derive(Debug)]
pub struct DrawAnalysis {
    prepared: Prepared,
    distance: u8,
    effective: OnceLock<TileMask>,
}

impl DrawAnalysis {
    pub fn new(counts: &TileCounts, tile_set: TileSet) -> Option<Self> {
        let total = counts.total();
        (total % 3 == 1 && counts_in_tile_set(counts, tile_set))
            .then(|| Self::from_prepared(Prepared::new(counts, usize::from(total / 3), tile_set)))
    }

    fn from_prepared(prepared: Prepared) -> Self {
        Self {
            distance: prepared.distance(),
            prepared,
            effective: OnceLock::new(),
        }
    }

    pub fn counts(&self) -> &TileCounts {
        &self.prepared.counts
    }

    pub fn tile_set(&self) -> TileSet {
        self.prepared.tile_set
    }

    pub fn shanten(&self) -> i8 {
        self.distance as i8 - 1
    }

    pub fn wait_mask(&self) -> TileMask {
        if self.distance == 1 {
            self.ukeire_mask()
        } else {
            TileMask::EMPTY
        }
    }

    pub fn ukeire_mask(&self) -> TileMask {
        *self
            .effective
            .get_or_init(|| self.prepared.improving_draws(self.distance))
    }

    /// Counts copies using only the concealed hand.
    pub fn theoretical_ukeire_count(&self) -> u16 {
        copies(self.counts(), self.ukeire_mask())
    }

    /// Effective draws with at least one unseen copy, in tile-type order.
    ///
    /// Supply unseen counts indexed by [`TileType::index`], including the effect
    /// of the concealed hand. Counts are capped at the number outside this hand.
    /// After a candidate discard use the same unseen counts as before the discard.
    pub fn remaining_ukeire<'a>(
        &'a self,
        unseen: &'a [u8; 34],
    ) -> impl Iterator<Item = (TileType, u8)> + 'a {
        self.ukeire_mask().iter().filter_map(move |kind| {
            let n = unseen[kind.index()].min(4 - self.counts().get(kind));
            (n > 0).then_some((kind, n))
        })
    }

    /// Total unseen copies across [`Self::remaining_ukeire`].
    pub fn remaining_ukeire_count(&self, unseen: &[u8; 34]) -> u16 {
        self.remaining_ukeire(unseen)
            .map(|(_, n)| u16::from(n))
            .sum()
    }

    pub fn improvements_mask(&self) -> TileMask {
        let tile_set = self.prepared.tile_set;
        let effective = self.ukeire_mask();
        let baseline = copies(self.counts(), effective);
        let mut remaining = TileMask::EMPTY;
        for kind in tile_set.tile_types() {
            if self.counts().get(kind) < 4 && !effective.contains(kind) {
                remaining.insert(kind);
            }
        }

        let mut result = TileMask::EMPTY;
        self.visit_swaps(
            remaining,
            |_| TileMask::EMPTY,
            |draw, _, after, mask| copies(after, mask) > baseline && result.insert(draw),
        );
        result
    }

    /// Visit exchanges that retain the shanten reached by each addable
    /// draw. A true return skips further discards for this draw. Discarding
    /// the draw itself just restores the original hand and is omitted.
    /// The caller can also skip draws already evaluated for a given cut.
    pub(crate) fn visit_swaps(
        &self,
        mut remaining: TileMask,
        skip: impl Fn(TileType) -> TileMask,
        mut visit: impl FnMut(TileType, TileType, &TileCounts, TileMask) -> bool,
    ) {
        let effective = self.ukeire_mask();
        for discard in self.tile_set().tile_types() {
            if remaining.is_empty() {
                break;
            }
            let Some(sub) = self.prepared.without(discard) else {
                continue;
            };
            let sub_distance = sub.distance();
            debug_assert!((self.distance..=self.distance + 1).contains(&sub_distance));
            // A cut that costs one step needs a compensating draw and
            // cannot retain an improvement. A free cut always accepts
            // sideways draws but must still preserve any improvement.
            let available = remaining.difference(TileMask::singleton(discard));
            let sideways = available.difference(effective);
            let candidates = if sub_distance > self.distance {
                sideways & sub.improving_draws(sub_distance)
            } else if available.intersects(effective) {
                sideways | (available & sub.improving_draws(sub_distance))
            } else {
                sideways
            };
            for draw in candidates.difference(skip(discard)) {
                let change = sub.replacement(draw, sub.counts.get(draw) + 1);
                let mut after = sub.counts;
                after
                    .add(draw)
                    .expect("addable draw after removing a different kind");
                let target = self.distance - u8::from(effective.contains(draw));
                let mask = sub.replaced(after, change).improving_draws(target);
                if visit(draw, discard, &after, mask) {
                    remaining.remove(draw);
                }
            }
        }
    }
}

/// Reusable analysis of a `3n+2` concealed hand at a discard decision.
#[derive(Debug)]
pub struct DiscardAnalysis {
    prepared: Prepared,
}

impl DiscardAnalysis {
    pub fn new(counts: &TileCounts, tile_set: TileSet) -> Option<Self> {
        let total = counts.total();
        (total % 3 == 2 && counts_in_tile_set(counts, tile_set)).then(|| Self {
            prepared: Prepared::new(counts, usize::from(total / 3), tile_set),
        })
    }

    pub fn counts(&self) -> &TileCounts {
        &self.prepared.counts
    }

    pub fn tile_set(&self) -> TileSet {
        self.prepared.tile_set
    }

    pub fn shanten(&self) -> i8 {
        self.prepared.distance() as i8 - 1
    }

    pub fn after_discard(&self, kind: TileType) -> Option<DrawAnalysis> {
        self.prepared.without(kind).map(DrawAnalysis::from_prepared)
    }

    /// Among the offered discards, keep every kind with minimum shanten.
    /// Removing one tile can only preserve the distance or raise it by one.
    /// If all preserving cuts are forbidden, all remaining cuts tie.
    pub(crate) fn best_discards(&self, offered: TileMask) -> TileMask {
        let distance = self.prepared.distance();
        let mut held = TileMask::EMPTY;
        let mut preserving = TileMask::EMPTY;
        for kind in offered {
            let Some(after) = self.counts().get(kind).checked_sub(1) else {
                continue;
            };
            held.insert(kind);
            if self
                .prepared
                .distance_with(self.prepared.replacement(kind, after))
                == distance
            {
                preserving.insert(kind);
            }
        }
        if preserving.is_empty() {
            held
        } else {
            preserving
        }
    }

    /// One child per distinct held kind, in ascending tile-type index order.
    pub fn discards(&self) -> impl Iterator<Item = (TileType, DrawAnalysis)> + '_ {
        self.prepared
            .tile_set
            .tile_types()
            .filter_map(|t| self.after_discard(t).map(|child| (t, child)))
    }
}

/// Draws that strictly lower shanten in the given tile set. Requires a `3n+1` concealed hand.
pub fn ukeire_mask(counts: &TileCounts, tile_set: TileSet) -> TileMask {
    DrawAnalysis::new(counts, tile_set).map_or(TileMask::EMPTY, |a| a.ukeire_mask())
}

pub fn ukeire(counts: &TileCounts, tile_set: TileSet) -> [bool; 34] {
    ukeire_mask(counts, tile_set).to_bool_array()
}

/// Draws admitting a discard that preserves shanten and strictly increases theoretical ukeire.
pub fn improvements_mask(counts: &TileCounts, tile_set: TileSet) -> TileMask {
    DrawAnalysis::new(counts, tile_set).map_or(TileMask::EMPTY, |a| a.improvements_mask())
}

pub fn improvements(counts: &TileCounts, tile_set: TileSet) -> [bool; 34] {
    improvements_mask(counts, tile_set).to_bool_array()
}

#[cfg(test)]
pub(super) mod reference {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::{counts_in_tile_set, TileCounts, TileSet, TileType};

    const INF: u8 = 15;
    const CARRIES: [(u8, u8); 15] = [
        (0, 0),
        (0, 1),
        (0, 2),
        (0, 3),
        (0, 4),
        (1, 0),
        (1, 1),
        (1, 2),
        (1, 3),
        (2, 0),
        (2, 1),
        (2, 2),
        (3, 0),
        (3, 1),
        (4, 0),
    ];

    fn carry_index(s2: u8, s1: u8) -> usize {
        // Triangular indexing matching CARRIES ordering: sum_{k=0..s2} (5 - k) + s1.
        let base = usize::from(s2) * (11 - usize::from(s2)) / 2;
        base + usize::from(s1)
    }

    /// Independent first-principles single-suit DP (does not touch `SHANTEN_LOOKUP`).
    pub(super) fn compute_suit_row(counts: &[u8], allow_sequences: bool) -> [u8; 10] {
        let carry_count = if allow_sequences { CARRIES.len() } else { 1 };
        let mut dp = [[INF; 10]; 15];
        dp[0][0] = 0;

        for (rank, &held) in counts.iter().enumerate() {
            let can_start_seq = allow_sequences && rank + 2 < counts.len();
            let mut next = [[INF; 10]; 15];
            for (cid, &(s2, s1)) in CARRIES.iter().enumerate().take(carry_count) {
                let row = dp[cid];
                if row.iter().all(|&v| v >= INF) {
                    continue;
                }
                let base = s2 + s1;
                let max_seq = if can_start_seq { 4 - base } else { 0 };
                for s0 in 0..=max_seq {
                    let ncid = if allow_sequences {
                        carry_index(s1, s0)
                    } else {
                        0
                    };
                    let rem = 4 - base - s0;
                    for triplet in 0..=u8::from(rem >= 3) {
                        let dg = usize::from(s0 + triplet);
                        if dg > 4 {
                            continue;
                        }
                        let after_triplet = base + s0 + 3 * triplet;
                        for pair in 0..=u8::from(after_triplet <= 2) {
                            let target = after_triplet + 2 * pair;
                            let cost = target.saturating_sub(held);
                            if pair == 0 {
                                for g in 0..=(4 - dg) {
                                    next[ncid][g + dg] =
                                        next[ncid][g + dg].min(row[g].saturating_add(cost));
                                    next[ncid][5 + g + dg] =
                                        next[ncid][5 + g + dg].min(row[5 + g].saturating_add(cost));
                                }
                            } else {
                                for g in 0..=(4 - dg) {
                                    next[ncid][5 + g + dg] =
                                        next[ncid][5 + g + dg].min(row[g].saturating_add(cost));
                                }
                            }
                        }
                    }
                }
            }
            dp = next;
        }
        dp[0]
    }

    thread_local! {
        static SUIT_CACHE: RefCell<HashMap<[u8; 9], [u8; 10]>> = RefCell::new(HashMap::new());
        static HONOR_CACHE: RefCell<HashMap<[u8; 7], [u8; 10]>> = RefCell::new(HashMap::new());
        static SANMA_MAN_CACHE: RefCell<HashMap<[u8; 2], [u8; 10]>> = RefCell::new(HashMap::new());
    }

    fn suit_row(counts: &[u8]) -> [u8; 10] {
        let key: [u8; 9] = counts.try_into().expect("9-tile suit slice");
        SUIT_CACHE.with(|cache| {
            let mut map = cache.borrow_mut();
            *map.entry(key)
                .or_insert_with(|| compute_suit_row(&key, true))
        })
    }

    fn honor_row(counts: &[u8]) -> [u8; 10] {
        let key: [u8; 7] = counts.try_into().expect("7-tile honor slice");
        HONOR_CACHE.with(|cache| {
            let mut map = cache.borrow_mut();
            *map.entry(key)
                .or_insert_with(|| compute_suit_row(&key, false))
        })
    }

    fn sanma_man_row(man1: u8, man9: u8) -> [u8; 10] {
        let key = [man1, man9];
        SANMA_MAN_CACHE.with(|cache| {
            let mut map = cache.borrow_mut();
            *map.entry(key)
                .or_insert_with(|| compute_suit_row(&key, false))
        })
    }

    pub(crate) fn standard_shanten(
        counts: &TileCounts,
        group_count: usize,
        tile_set: TileSet,
    ) -> i8 {
        let counts = counts.as_array();
        let man = match tile_set {
            TileSet::FourPlayer => suit_row(&counts[..9]),
            TileSet::ThreePlayer => sanma_man_row(counts[0], counts[8]),
        };
        let pin = suit_row(&counts[9..18]);
        let sou = suit_row(&counts[18..27]);
        let honors = honor_row(&counts[27..]);

        // best[g] = 已处理各组花色合计组成 g 个面子的最少补牌数。
        // 下标 0 表示无雀头，下标 1 表示恰有一个雀头。
        let mut best = [[0u8; 2]; 5];
        for (groups, cost) in best.iter_mut().enumerate().take(group_count + 1) {
            *cost = [man[groups], man[5 + groups]];
        }

        for row in [pin, sou, honors] {
            let mut next = [[u8::MAX; 2]; 5];
            for (groups, cost) in next.iter_mut().enumerate().take(group_count + 1) {
                for (previous_groups, &[plain, paired]) in best[..=groups].iter().enumerate() {
                    let added_groups = groups - previous_groups;
                    let local_plain = row[added_groups];
                    let local_paired = row[5 + added_groups];

                    cost[0] = cost[0].min(plain.saturating_add(local_plain));
                    cost[1] = cost[1]
                        .min(paired.saturating_add(local_plain))
                        .min(plain.saturating_add(local_paired));
                }
            }
            best = next;
        }

        // 合法目标最多十四张，最终最少补牌数在 0..=14。
        best[group_count][1] as i8 - 1
    }

    pub(crate) fn special_shanten(counts: &TileCounts) -> (i8, i8) {
        let mut distinct = 0i8;
        let mut pairs = 0i8;
        let mut orphans = 0i8;
        let mut orphan_pair = false;

        for tile in TileType::all() {
            let count = counts.get(tile);
            if count == 0 {
                continue;
            }
            distinct += 1;
            // 同种四张对七对子也只能贡献一种对子。
            pairs += i8::from(count >= 2);
            if tile.is_terminal_or_honor() {
                orphans += 1;
                orphan_pair |= count >= 2;
            }
        }

        let chiitoitsu = 6 - pairs + (7 - distinct).max(0);
        let kokushi = 13 - orphans - i8::from(orphan_pair);
        (chiitoitsu, kokushi)
    }

    /// Computes the shanten number for a `3n + 1` or `3n + 2` concealed hand (`n` in `0..=4`) under `tile_set`.
    pub fn shanten(counts: &TileCounts, tile_set: TileSet) -> i8 {
        let total = counts.total();
        if total.is_multiple_of(3) || !counts_in_tile_set(counts, tile_set) {
            return i8::MAX;
        }

        let groups = usize::from(total / 3);
        let standard = standard_shanten(counts, groups, tile_set);
        if groups == 4 && standard != -1 {
            let (seven, thirteen) = special_shanten(counts);
            standard.min(seven).min(thirteen)
        } else {
            standard
        }
    }

    fn possible_draws(
        counts: &TileCounts,
        tile_set: TileSet,
    ) -> impl Iterator<Item = (TileType, TileCounts)> + '_ {
        tile_set.tile_types().filter_map(move |tile| {
            let mut drawn = *counts;
            drawn.add(tile)?;
            Some((tile, drawn))
        })
    }

    fn ukeire_at(counts: &TileCounts, current: i8, tile_set: TileSet) -> [bool; 34] {
        let mut mask = [false; 34];
        for (tile, drawn) in possible_draws(counts, tile_set) {
            mask[tile.index()] = shanten(&drawn, tile_set) < current;
        }
        mask
    }

    /// Marks every draw that strictly lowers shanten. Requires a `3n + 1` hand within `tile_set`;
    /// otherwise returns all `false`.
    pub fn ukeire(counts: &TileCounts, tile_set: TileSet) -> [bool; 34] {
        if !counts.is_before_draw() || !counts_in_tile_set(counts, tile_set) {
            return [false; 34];
        }
        ukeire_at(counts, shanten(counts, tile_set), tile_set)
    }

    pub(super) fn theoretical_count(counts: &TileCounts, mask: &[bool; 34]) -> u16 {
        counts
            .as_array()
            .iter()
            .zip(mask)
            .map(|(&held, &effective)| if effective { u16::from(4 - held) } else { 0 })
            .sum()
    }

    /// Marks draws that do not lower shanten directly, but allow a discard that preserves shanten
    /// while strictly increasing theoretical ukeire count.
    pub fn improvements(counts: &TileCounts, tile_set: TileSet) -> [bool; 34] {
        let mut result = [false; 34];
        if !counts.is_before_draw() || !counts_in_tile_set(counts, tile_set) {
            return result;
        }

        let current = shanten(counts, tile_set);
        let effective = ukeire_at(counts, current, tile_set);
        let original_count = theoretical_count(counts, &effective);

        for (draw, drawn) in possible_draws(counts, tile_set) {
            if effective[draw.index()] {
                continue;
            }
            for discard in tile_set.tile_types() {
                // 切回同种牌恰好恢复原计数，不可能严格增加理论枚数。
                if discard == draw || counts.get(discard) == 0 {
                    continue;
                }
                let mut after = drawn;
                after
                    .remove(discard)
                    .expect("discard is present in the original hand");
                if shanten(&after, tile_set) == current
                    && theoretical_count(&after, &ukeire_at(&after, current, tile_set))
                        > original_count
                {
                    result[draw.index()] = true;
                    break;
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::reference::{compute_suit_row, theoretical_count};
    use super::*;
    use crate::algorithm::test_support::hand;
    use crate::algorithm::{decompose_hand, waits, WaitKind};

    #[test]
    fn suit_pages_encode_six_ranks_independently_of_the_suffix() {
        for index in 0..SUIT_HI_ENTRIES {
            let mut suit = [0; 9];
            let mut rest = index;
            for count in suit[..6].iter_mut().rev() {
                *count = (rest % 5) as u8;
                rest /= 5;
            }
            assert_eq!(suit_hi(&suit), index);
            suit[6..].fill(4);
            assert_eq!(suit_hi(&suit), index);
        }
    }

    #[test]
    fn reference_dp_and_paged_lookup_agree_on_verified_rows_and_boundaries() {
        assert_eq!(
            compute_suit_row(&[4, 0, 0, 0, 0, 0, 0, 0, 0], true),
            [0, 0, 2, 5, 8, 0, 2, 4, 7, 10]
        );
        assert_eq!(
            compute_suit_row(&[4, 0, 0, 0, 0, 0, 0], false),
            [0, 0, 3, 6, 9, 0, 2, 5, 8, 11]
        );

        // 非对称牌例：123 已有一个面子，124 尚缺一张；同时覆盖分页边界（6/7m 与 5/6z）。
        assert_eq!(compute_suit_row(&[1, 1, 1, 0, 0, 0, 0, 0, 0], true)[1], 0);
        assert_eq!(compute_suit_row(&[1, 1, 0, 1, 0, 0, 0, 0, 0], true)[1], 1);
        assert_eq!(compute_suit_row(&[1, 1, 1, 0, 0, 0, 0], false)[1], 2);
        assert_eq!(
            suit_key(&[1, 1, 1, 0, 0, 0, 0, 0, 0]),
            suit_key(&[0, 0, 0, 0, 0, 0, 1, 1, 1])
        );
        assert_ne!(
            suit_key(&[1, 1, 1, 0, 0, 0, 0, 0, 0]),
            suit_key(&[1, 1, 0, 1, 0, 0, 0, 0, 0])
        );
        assert_eq!(
            honor_key(&[1, 0, 0, 0, 0, 0, 0]),
            honor_key(&[0, 0, 0, 0, 0, 0, 1])
        );

        for notation in [
            "678m1z",
            "567m89p123s567z",
            "1111678m67z",
            "123m456p789s5677z",
        ] {
            let counts = hand(notation);
            assert_eq!(
                shanten(&counts, TileSet::FourPlayer),
                reference::shanten(&counts, TileSet::FourPlayer),
                "{notation}"
            );
            assert_eq!(
                ukeire(&counts, TileSet::FourPlayer),
                reference::ukeire(&counts, TileSet::FourPlayer),
                "{notation}"
            );
        }
    }

    #[test]
    fn sanma_shanten_treats_man_terminals_as_non_sequence_and_rejects_excluded_tiles() {
        // 1111m 9999m 111p 55s：四麻可借助 23m / 78m 搭子为 1 向听，三麻缺 2m..8m 必为 2 向听。
        let counts = hand("11119999m111p55s");
        assert_eq!(shanten(&counts, TileSet::FourPlayer), 1);
        assert_eq!(shanten(&counts, TileSet::ThreePlayer), 2);
        assert_eq!(
            shanten(&counts, TileSet::ThreePlayer),
            reference::shanten(&counts, TileSet::ThreePlayer)
        );
        let uke = ukeire(&counts, TileSet::ThreePlayer);
        assert_eq!(uke, reference::ukeire(&counts, TileSet::ThreePlayer));
        for &flag in &uke[1..8] {
            assert!(!flag, "excluded 2m..8m must never appear in Sanma ukeire");
        }
        let imp = improvements(&counts, TileSet::ThreePlayer);
        assert_eq!(imp, reference::improvements(&counts, TileSet::ThreePlayer));
        for &flag in &imp[1..8] {
            assert!(
                !flag,
                "excluded 2m..8m must never appear in Sanma improvements"
            );
        }

        // 含 2m..8m 的手牌在三麻牌组下无效。
        let invalid = hand("123m456p789s1122z");
        assert_eq!(shanten(&invalid, TileSet::ThreePlayer), i8::MAX);
        assert!(DrawAnalysis::new(&invalid, TileSet::ThreePlayer).is_none());
        assert_eq!(ukeire(&invalid, TileSet::ThreePlayer), [false; 34]);
        assert_eq!(improvements(&invalid, TileSet::ThreePlayer), [false; 34]);

        let invalid_discard = hand("123m456p789s11222z");
        assert_eq!(shanten(&invalid_discard, TileSet::ThreePlayer), i8::MAX);
        assert!(DiscardAnalysis::new(&invalid_discard, TileSet::ThreePlayer).is_none());

        // 三麻国士无双与七对子仍包含 1m/9m。
        assert_eq!(shanten(&hand("19m19p19s1234567z"), TileSet::ThreePlayer), 0);
        assert_eq!(shanten(&hand("1199m1122p3344s1z"), TileSet::ThreePlayer), 0);
        // 1111m 单四张在三麻下也排除 2m..8m，且不可待第五张 1m。
        let four_1m = hand("1111m");
        assert_eq!(shanten(&four_1m, TileSet::ThreePlayer), 1);
        let uke_1m = ukeire(&four_1m, TileSet::ThreePlayer);
        for kind in TileType::all() {
            let expected = TileSet::ThreePlayer.contains_type(kind) && kind != TileType::MAN_1;
            assert_eq!(uke_1m[kind.index()], expected, "{kind}");
        }
    }

    #[test]
    fn shanten_handles_all_supported_sizes_including_a_lone_pair() {
        for (before, win) in [
            ("1z", TileType::EAST),
            ("123m5p", TileType::PIN_5),
            ("123m456p1z", TileType::EAST),
            ("123m456p789s1z", TileType::EAST),
            ("123m456p789s1112z", TileType::SOUTH),
        ] {
            let mut counts = hand(before);
            assert_eq!(shanten(&counts, TileSet::FourPlayer), 0, "{before}");
            counts.add(win).expect("available winning tile");
            assert_eq!(
                shanten(&counts, TileSet::FourPlayer),
                -1,
                "{before} + {win}"
            );
        }

        assert_eq!(shanten(&hand("12m"), TileSet::FourPlayer), 0);
        assert_eq!(shanten(&hand("135m1z"), TileSet::FourPlayer), 1);
        for notation in ["", "123m", "111123m", "123m456p789s", "123m456p789s123z"] {
            assert_eq!(
                shanten(&hand(notation), TileSet::FourPlayer),
                i8::MAX,
                "{notation}"
            );
        }
        for notation in ["", "11m", "123m", "111123m", "123456789m12344p"] {
            let counts = hand(notation);
            assert_eq!(ukeire(&counts, TileSet::FourPlayer), [false; 34]);
            assert_eq!(improvements(&counts, TileSet::FourPlayer), [false; 34]);
        }
    }

    #[test]
    fn four_concealed_copies_are_not_a_fifth_tile_wait() {
        for (notation, blocked) in [("1111m", TileType::MAN_1), ("1111z", TileType::EAST)] {
            let counts = hand(notation);
            assert_eq!(shanten(&counts, TileSet::FourPlayer), 1);
            assert!(waits(&counts).iter().all(Option::is_none));
            assert!(!ukeire(&counts, TileSet::FourPlayer)[blocked.index()]);
            assert!(!improvements(&counts, TileSet::FourPlayer)[blocked.index()]);
            assert!(decompose_hand(&counts, blocked).is_empty());
            let effective = ukeire(&counts, TileSet::FourPlayer);
            for tile in TileType::all() {
                assert_eq!(
                    effective[tile.index()],
                    tile != blocked,
                    "{notation}, {tile}"
                );
            }
        }

        // 111123m 单独是六张；放回合法张数后，111 + 123 是可用的两组。
        let counts = hand("111123m1z");
        assert_eq!(shanten(&counts, TileSet::FourPlayer), 0);
        assert_eq!(
            ukeire(&counts, TileSet::FourPlayer)
                .iter()
                .filter(|&&v| v)
                .count(),
            1
        );
        assert!(ukeire(&counts, TileSet::FourPlayer)[TileType::EAST.index()]);
        assert!(!ukeire(&counts, TileSet::FourPlayer)[TileType::MAN_1.index()]);
        assert_eq!(shanten(&hand("111123m11z"), TileSet::FourPlayer), -1);
    }

    #[test]
    fn special_shanten_counts_distinct_pairs_and_orphans() {
        for (notation, expected) in [
            ("1122m3344p5566s1z", 0),
            ("1122m3344p5566s11z", -1),
            ("1111m22p33s44556z", 2),
            ("1111m22p33s445566z", 1),
            ("19m19p19s1234567z", 0),
            ("119m19p19s1234567z", -1),
            ("119m19p19s123456z", 0),
            ("19m19p19s123456z2m", 1),
        ] {
            assert_eq!(
                shanten(&hand(notation), TileSet::FourPlayer),
                expected,
                "{notation}"
            );
        }

        // 四个不同对子共八张，不能用缩小的七对子规则认定成形。
        assert_ne!(shanten(&hand("11m22p33s44z"), TileSet::FourPlayer), -1);
    }

    #[test]
    fn unseen_effective_tiles_exclude_dead_waits_without_changing_the_shape() {
        let draw = DrawAnalysis::new(&hand("1113m"), TileSet::FourPlayer).unwrap();
        let mut unseen = [4; 34];
        unseen[TileType::MAN_2.index()] = 0;
        unseen[TileType::MAN_3.index()] = 2;
        assert_eq!(
            draw.remaining_ukeire(&unseen).collect::<Vec<_>>(),
            [(TileType::MAN_3, 2)]
        );
        assert_eq!(draw.remaining_ukeire_count(&unseen), 2);
        assert_eq!(draw.remaining_ukeire_count(&[0; 34]), 0);
        assert_eq!(draw.remaining_ukeire_count(&[4; 34]), 7);
        assert_eq!(draw.theoretical_ukeire_count(), 7);
        assert_eq!(draw.wait_mask().len(), 2);
        assert_eq!(draw.shanten(), 0);
    }

    #[test]
    fn unseen_ukeire_also_counts_progress_before_tenpai() {
        let draw = DrawAnalysis::new(&hand("135m1z"), TileSet::FourPlayer).unwrap();
        assert_eq!(draw.shanten(), 1);
        let mut unseen = [0; 34];
        unseen[TileType::MAN_2.index()] = 1;
        unseen[TileType::MAN_4.index()] = 3;
        unseen[TileType::SOU_9.index()] = 4;
        assert_eq!(draw.remaining_ukeire_count(&unseen), 4);
        assert_eq!(draw.theoretical_ukeire_count(), 17);
    }

    #[test]
    fn ukeire_counts_copies_and_improvements_include_zero_shanten() {
        let counts = hand("1113m");
        let base = ukeire(&counts, TileSet::FourPlayer);
        assert_eq!(shanten(&counts, TileSet::FourPlayer), 0);
        assert_eq!(base.iter().filter(|&&v| v).count(), 2);
        assert_eq!(theoretical_count(&counts, &base), 7);
        assert!(!base[TileType::MAN_4.index()]);

        let after = hand("1134m");
        let improved = ukeire(&after, TileSet::FourPlayer);
        assert_eq!(shanten(&after, TileSet::FourPlayer), 0);
        assert_eq!(improved.iter().filter(|&&v| v).count(), 2);
        assert_eq!(theoretical_count(&after, &improved), 8);
        assert!(improvements(&counts, TileSet::FourPlayer)[TileType::MAN_4.index()]);

        // 333m5p 只单骑 5p。摸 4m 切 5p 后，保留听牌且出现两面解释。
        let tanki = hand("333m5p");
        assert_eq!(
            theoretical_count(&tanki, &ukeire(&tanki, TileSet::FourPlayer)),
            3
        );
        assert!(improvements(&tanki, TileSet::FourPlayer)[TileType::MAN_4.index()]);
        let by_tile = waits(&hand("3334m"));
        for tile in [TileType::MAN_2, TileType::MAN_5] {
            assert!(by_tile[tile.index()]
                .as_ref()
                .expect("wait")
                .kinds
                .contains(&WaitKind::Ryanmen));
        }

        // 同样三枚的单骑平移不是改良。
        assert!(!improvements(&hand("123m5p"), TileSet::FourPlayer)[TileType::PIN_6.index()]);
        assert_eq!(improvements(&hand("1z"), TileSet::FourPlayer), [false; 34]);
    }

    #[test]
    fn positive_shanten_improvements_preserve_distance_and_exclude_ukeire() {
        let before = hand("135m1z");
        let after = hand("335m1z");
        let effective = ukeire(&before, TileSet::FourPlayer);
        let changes = improvements(&before, TileSet::FourPlayer);

        assert_eq!(shanten(&before, TileSet::FourPlayer), 1);
        assert_eq!(shanten(&after, TileSet::FourPlayer), 1);
        assert_eq!(theoretical_count(&before, &effective), 17);
        assert_eq!(
            theoretical_count(&after, &ukeire(&after, TileSet::FourPlayer)),
            20
        );
        assert!(changes[TileType::MAN_3.index()]);
        for tile in TileType::all() {
            assert!(!(effective[tile.index()] && changes[tile.index()]));
        }
    }

    fn assert_tenpai_consistency(counts: &TileCounts, tile_set: TileSet) {
        let before = *counts;
        let current = shanten(counts, tile_set);
        let waiting = waits(counts);
        let effective = ukeire(counts, tile_set);
        assert_eq!(
            current == 0,
            waiting.iter().any(Option::is_some),
            "{counts:?}"
        );

        for tile in tile_set.tile_types() {
            let index = tile.index();
            let candidates = decompose_hand(counts, tile);
            assert_eq!(waiting[index].is_some(), !candidates.is_empty());
            assert!(candidates.windows(2).all(|w| w[0] < w[1]));

            let mut drawn = *counts;
            if drawn.add(tile).is_some() {
                let next = shanten(&drawn, tile_set);
                assert_eq!(effective[index], next < current, "{counts:?}, {tile}");
                assert_eq!(next == -1, !candidates.is_empty(), "{counts:?}, {tile}");
            } else {
                assert!(!effective[index]);
                assert!(candidates.is_empty());
            }

            if current == 0 {
                assert_eq!(effective[index], waiting[index].is_some());
            }
        }
        assert_eq!(*counts, before);
    }

    #[test]
    fn all_four_tile_multisets_over_a_mixed_alphabet_agree_with_decomposition() {
        let alphabet = [
            TileType::MAN_1,
            TileType::MAN_2,
            TileType::MAN_3,
            TileType::MAN_4,
            TileType::EAST,
            TileType::SOUTH,
        ];
        for (i, &a) in alphabet.iter().enumerate() {
            for (j, &b) in alphabet.iter().enumerate().skip(i) {
                for (k, &c) in alphabet.iter().enumerate().skip(j) {
                    for &d in &alphabet[k..] {
                        let mut counts = TileCounts::default();
                        for tile in [a, b, c, d] {
                            counts.add(tile).expect("four-tile multiset");
                        }
                        assert_tenpai_consistency(&counts, TileSet::FourPlayer);
                    }
                }
            }
        }

        let sanma_alphabet = [
            TileType::MAN_1,
            TileType::MAN_9,
            TileType::PIN_1,
            TileType::PIN_2,
            TileType::PIN_3,
            TileType::EAST,
        ];
        for (i, &a) in sanma_alphabet.iter().enumerate() {
            for (j, &b) in sanma_alphabet.iter().enumerate().skip(i) {
                for (k, &c) in sanma_alphabet.iter().enumerate().skip(j) {
                    for &d in &sanma_alphabet[k..] {
                        let mut counts = TileCounts::default();
                        for tile in [a, b, c, d] {
                            counts.add(tile).expect("sanma four-tile multiset");
                        }
                        assert_tenpai_consistency(&counts, TileSet::ThreePlayer);
                    }
                }
            }
        }
    }

    #[test]
    fn full_size_reduced_and_special_shapes_agree_with_table_lookup() {
        for notation in [
            "7z",
            "111123m1z",
            "23456m55p",
            "333444m4456p",
            "111222333m4p",
            "123456789m4456p",
            "1122334455667m",
            "119m19p19s123456z",
            "19m19p19s1234567z",
            "1111m22p33s44556z",
            "147m258p369s1234z",
        ] {
            assert_tenpai_consistency(&hand(notation), TileSet::FourPlayer);
        }

        for notation in [
            "7z",
            "11119999m111p55s",
            "111m999m123p456s1z",
            "1199m1122p3344s1z",
            "119m19p19s123456z",
            "19m19p19s1234567z",
            "1112345678999p",
        ] {
            assert_tenpai_consistency(&hand(notation), TileSet::ThreePlayer);
        }
    }
}
