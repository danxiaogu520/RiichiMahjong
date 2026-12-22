use super::{shanten, TileCounts, TileMask};
use crate::core::{TileSet, TileType};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Canonical ordering: Standard < Chiitoitsu < Kokushi; Standard compares pair first, then groups.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgariShape {
    Standard {
        pair: TileType,
        groups: Vec<ClosedGroup>,
    },
    Chiitoitsu {
        pairs: [TileType; 7],
    },
    Kokushi {
        pair: TileType,
    },
}

/// Sequence stores its lowest tile; triplet stores its repeated tile type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosedGroup {
    Sequence(TileType),
    Triplet(TileType),
}

impl ClosedGroup {
    fn sort_key(self) -> (TileType, u8) {
        match self {
            Self::Sequence(start) => (start, 0),
            Self::Triplet(tile) => (tile, 1),
        }
    }
}

impl Ord for ClosedGroup {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for ClosedGroup {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `Group` indexes into canonically sorted `AgariShape::Standard.groups`.
/// Canonical ordering: Pair < Group index < Kokushi missing tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgariTilePlacement {
    Pair,
    Group(usize),
    KokushiMissingTile,
}

/// Candidates are ordered by shape first, then winning tile placement.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgariCandidate {
    pub shape: AgariShape,
    pub placement: AgariTilePlacement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    Ryanmen,
    Shanpon,
    Kanchan,
    Penchan,
    Tanki,
    KokushiSingle,
    KokushiThirteen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitInfo {
    pub kinds: Vec<WaitKind>,
}

impl AgariCandidate {
    /// Derives the wait kind from the decomposition and winning tile placement.
    /// Shared across yaku evaluation, fu calculation, and wait reporting.
    pub(super) fn wait_kind(&self, winning_tile: TileType) -> Option<WaitKind> {
        match (&self.shape, self.placement) {
            (AgariShape::Standard { pair, .. }, AgariTilePlacement::Pair)
                if *pair == winning_tile =>
            {
                Some(WaitKind::Tanki)
            }
            (AgariShape::Standard { groups, .. }, AgariTilePlacement::Group(index)) => {
                match *groups.get(index)? {
                    ClosedGroup::Triplet(tile) if tile == winning_tile => Some(WaitKind::Shanpon),
                    ClosedGroup::Sequence(start) => sequence_wait(start, winning_tile),
                    _ => None,
                }
            }
            (AgariShape::Chiitoitsu { pairs }, AgariTilePlacement::Pair)
                if pairs.contains(&winning_tile) =>
            {
                Some(WaitKind::Tanki)
            }
            (AgariShape::Kokushi { pair }, AgariTilePlacement::Pair) if *pair == winning_tile => {
                Some(WaitKind::KokushiThirteen)
            }
            (AgariShape::Kokushi { pair }, AgariTilePlacement::KokushiMissingTile)
                if winning_tile.is_terminal_or_honor() && *pair != winning_tile =>
            {
                Some(WaitKind::KokushiSingle)
            }
            _ => None,
        }
    }
}

fn sequence(start: TileType) -> Option<[TileType; 3]> {
    Some([start, start.neighbor(1)?, start.neighbor(2)?])
}

fn sequence_wait(start: TileType, winning_tile: TileType) -> Option<WaitKind> {
    let [low, middle, high] = sequence(start)?;
    if winning_tile == middle {
        return Some(WaitKind::Kanchan);
    }
    if winning_tile == low {
        return Some(if high.ordinal() == 9 {
            WaitKind::Penchan
        } else {
            WaitKind::Ryanmen
        });
    }
    if winning_tile == high {
        return Some(if low.ordinal() == 1 {
            WaitKind::Penchan
        } else {
            WaitKind::Ryanmen
        });
    }
    None
}

/// A visitor may borrow the canonical group slice for the duration of one call.
#[derive(Clone, Copy)]
pub(crate) enum ShapeRef<'a> {
    Standard {
        pair: TileType,
        groups: &'a [ClosedGroup],
    },
    Chiitoitsu {
        pairs: [TileType; 7],
    },
    Kokushi {
        pair: TileType,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct CandidateRef<'a> {
    pub(crate) shape: ShapeRef<'a>,
    pub(crate) placement: AgariTilePlacement,
    pub(crate) wait: WaitKind,
}

impl CandidateRef<'_> {
    fn into_owned(self) -> AgariCandidate {
        let shape = match self.shape {
            ShapeRef::Standard { pair, groups } => AgariShape::Standard {
                pair,
                groups: groups.to_vec(),
            },
            ShapeRef::Chiitoitsu { pairs } => AgariShape::Chiitoitsu { pairs },
            ShapeRef::Kokushi { pair } => AgariShape::Kokushi { pair },
        };
        AgariCandidate {
            shape,
            placement: self.placement,
        }
    }
}

const LANES: [u64; 4] = [0x1ff, 0x1ff << 9, 0x1ff << 18, 0x7f << 27];
const ORPHANS: u64 = 0x101 | (0x101 << 9) | (0x101 << 18) | (0x7f << 27);

fn suit_totals(counts: &TileCounts) -> [u8; 4] {
    let a = counts.as_array();
    [
        a[..9].iter().sum(),
        a[9..18].iter().sum(),
        a[18..27].iter().sum(),
        a[27..].iter().sum(),
    ]
}

/// After adding the winning tile, exactly one block must be 2 mod 3.
/// All other blocks consist entirely of melds.
fn pair_block(totals: &[u8; 4], draw_block: usize) -> Option<usize> {
    let mut pair = None;
    for (block, &total) in totals.iter().enumerate() {
        match (total + u8::from(block == draw_block)) % 3 {
            0 => {}
            2 if pair.is_none() => pair = Some(block),
            _ => return None,
        }
    }
    pair
}

fn kokushi_wait_bits(held: u64) -> u64 {
    // Caller has exactly thirteen tiles. Twelve distinct orphans imply
    // exactly one pair if every tile is an orphan.
    if held & !ORPHANS != 0 {
        return 0;
    }
    let missing = ORPHANS & !held;
    match missing.count_ones() {
        0 => ORPHANS,
        1 => missing,
        _ => 0,
    }
}

struct WaitSearch {
    standard: TileMask,
    special: TileMask,
    pair_blocks: [Option<usize>; 4],
}

impl WaitSearch {
    fn new(counts: &TileCounts, total: u8) -> Self {
        let totals = suit_totals(counts);
        let pair_blocks = std::array::from_fn(|s| pair_block(&totals, s));
        let mut held = 0u64;
        let mut paired = 0u64;
        let mut full = 0u64;
        for (i, &n) in counts.as_array().iter().enumerate() {
            let bit = 1u64 << i;
            if n > 0 {
                held |= bit;
            }
            if n >= 2 {
                paired |= bit;
            }
            if n == 4 {
                full |= bit;
            }
        }

        let mut standard = 0;
        for (s, &lane) in LANES.iter().enumerate() {
            if pair_blocks[s].is_some() {
                let local = held & lane;
                // A sequence completed by a new kind has at least one
                // immediately adjacent held rank in this same number suit.
                let neighbors = if s < 3 {
                    (local >> 1) | (local << 1)
                } else {
                    0
                };
                standard |= (local | neighbors) & lane;
            }
        }

        let mut special = 0;
        if total == 13 {
            special = kokushi_wait_bits(held);
            if held.count_ones() == 7 && paired.count_ones() == 6 {
                special |= held & !paired;
            }
        }
        Self {
            standard: TileMask::from_low_bits(standard & !full),
            special: TileMask::from_low_bits(special & !full),
            pair_blocks,
        }
    }
}

struct StandardSearch<'a, F> {
    tiles: [u8; 34],
    groups: [ClosedGroup; 4],
    winning_tile: TileType,
    visit: &'a mut F,
}

impl<F: FnMut(CandidateRef<'_>) -> bool> StandardSearch<'_, F> {
    fn placements(&mut self, pair: TileType, depth: usize) -> bool {
        let groups = &self.groups[..depth];
        let shape = ShapeRef::Standard { pair, groups };
        if pair == self.winning_tile
            && (self.visit)(CandidateRef {
                shape,
                placement: AgariTilePlacement::Pair,
                wait: WaitKind::Tanki,
            })
        {
            return true;
        }

        for (index, &group) in groups.iter().enumerate() {
            if index > 0 && groups[index - 1] == group {
                continue;
            }
            let wait = match group {
                ClosedGroup::Triplet(tile) if tile == self.winning_tile => Some(WaitKind::Shanpon),
                ClosedGroup::Sequence(start) => sequence_wait(start, self.winning_tile),
                ClosedGroup::Triplet(_) => None,
            };
            if wait.is_some_and(|wait| {
                (self.visit)(CandidateRef {
                    shape,
                    placement: AgariTilePlacement::Group(index),
                    wait,
                })
            }) {
                return true;
            }
        }
        false
    }

    fn split(&mut self, start_index: usize, depth: usize, pair: TileType) -> bool {
        let Some(offset) = self.tiles[start_index..].iter().position(|&n| n != 0) else {
            return self.placements(pair, depth);
        };
        let i = start_index + offset;
        let tile = TileType::from_index(i as _).expect("index in tile counts");
        // ClosedGroup orders a sequence before a triplet starting at the same
        // rank. Enumerating only that order also avoids duplicate leaves.
        let sequence_allowed = depth == 0 || self.groups[depth - 1] != ClosedGroup::Triplet(tile);
        if sequence_allowed
            && i < 27
            && i % 9 <= 6
            && self.tiles[i + 1] != 0
            && self.tiles[i + 2] != 0
        {
            self.groups[depth] = ClosedGroup::Sequence(tile);
            for n in &mut self.tiles[i..i + 3] {
                *n -= 1;
            }
            let stop = self.split(i, depth + 1, pair);
            for n in &mut self.tiles[i..i + 3] {
                *n += 1;
            }
            if stop {
                return true;
            }
        }
        if self.tiles[i] >= 3 {
            self.groups[depth] = ClosedGroup::Triplet(tile);
            self.tiles[i] -= 3;
            let stop = self.split(i, depth + 1, pair);
            self.tiles[i] += 3;
            if stop {
                return true;
            }
        }
        false
    }

    fn visit_pairs(&mut self, block: usize) -> bool {
        let start = block * 9;
        let end = (start + 9).min(34);
        for i in start..end {
            if self.tiles[i] >= 2 {
                let pair = TileType::from_index(i as _).expect("pair index in tile counts");
                self.tiles[i] -= 2;
                let stop = self.split(0, 0, pair);
                self.tiles[i] += 2;
                if stop {
                    return true;
                }
            }
        }
        false
    }
}

pub(crate) fn is_kokushi_with(counts: &TileCounts, winning_tile: TileType) -> bool {
    if !winning_tile.is_terminal_or_honor() || counts.total() != 13 || counts.get(winning_tile) >= 2
    {
        return false;
    }
    let mut held = 0;
    for (i, &n) in counts.as_array().iter().enumerate() {
        if n != 0 {
            held |= 1u64 << i;
        }
    }
    TileMask::from_low_bits(kokushi_wait_bits(held)).contains(winning_tile)
}

fn visit_seven_pairs(
    counts: &TileCounts,
    winning_tile: TileType,
    visit: &mut impl FnMut(CandidateRef<'_>) -> bool,
) -> bool {
    if counts.get(winning_tile) != 1 {
        return false;
    }
    let mut pairs = [TileType::EAST; 7];
    let mut used = 0;
    for kind in TileType::all() {
        match counts.get(kind) + u8::from(kind == winning_tile) {
            0 => {}
            2 => {
                pairs[used] = kind;
                used += 1;
            }
            _ => return false,
        }
    }
    debug_assert_eq!(used, 7);
    visit(CandidateRef {
        shape: ShapeRef::Chiitoitsu { pairs },
        placement: AgariTilePlacement::Pair,
        wait: WaitKind::Tanki,
    })
}

fn visit_with_pair_block(
    counts: &TileCounts,
    winning_tile: TileType,
    pair: Option<usize>,
    check_special: bool,
    visit: &mut impl FnMut(CandidateRef<'_>) -> bool,
) -> bool {
    if let Some(block) = pair {
        let mut search = StandardSearch {
            tiles: *counts.as_array(),
            groups: [ClosedGroup::Triplet(TileType::EAST); 4],
            winning_tile,
            visit,
        };
        search.tiles[winning_tile.index()] += 1;
        if search.visit_pairs(block) {
            return true;
        }
    }
    if !check_special {
        return false;
    }
    if visit_seven_pairs(counts, winning_tile, visit) {
        return true;
    }
    if is_kokushi_with(counts, winning_tile) {
        let (pair, placement, wait) = if counts.get(winning_tile) == 1 {
            (
                winning_tile,
                AgariTilePlacement::Pair,
                WaitKind::KokushiThirteen,
            )
        } else {
            let pair = TileType::all()
                .find(|&t| counts.get(t) == 2)
                .expect("kokushi pair");
            (
                pair,
                AgariTilePlacement::KokushiMissingTile,
                WaitKind::KokushiSingle,
            )
        };
        return visit(CandidateRef {
            shape: ShapeRef::Kokushi { pair },
            placement,
            wait,
        });
    }
    false
}

/// Returns true when the callback requests an early stop. Each placement
/// refers to canonical group order. Global candidate ordering belongs to
/// the public collecting API.
pub(crate) fn visit_candidates(
    counts: &TileCounts,
    winning_tile: TileType,
    mut visit: impl FnMut(CandidateRef<'_>) -> bool,
) -> bool {
    if counts.get(winning_tile) == 4 {
        return false;
    }
    let totals = suit_totals(counts);
    let total: u8 = totals.iter().sum();
    if total % 3 != 1 {
        return false;
    }
    visit_with_pair_block(
        counts,
        winning_tile,
        pair_block(&totals, winning_tile.index() / 9),
        total == 13,
        &mut visit,
    )
}

pub(crate) fn is_complete_with(counts: &TileCounts, winning_tile: TileType) -> bool {
    visit_candidates(counts, winning_tile, |_| true)
}

/// Enumerates all canonical winning decompositions and winning tile placements for a concealed hand
/// (before adding the winning tile).
pub fn decompose_hand(counts: &TileCounts, winning_tile: TileType) -> Vec<AgariCandidate> {
    let mut result = Vec::new();
    visit_candidates(counts, winning_tile, |candidate| {
        result.push(candidate.into_owned());
        false
    });
    result.sort_unstable();
    result.dedup();
    result
}

/// Caller already established zero shanten on a before-draw hand.
pub(super) fn tenpai_wait_mask(counts: &TileCounts) -> TileMask {
    let search = WaitSearch::new(counts, counts.total());
    let mut result = search.special;
    let remaining = search.standard.difference(result);
    if remaining.len() == 1 {
        let tile = remaining.iter().next().expect("single candidate");
        if is_complete_with(counts, tile) {
            result.insert(tile);
        }
        return result;
    }
    for tile in remaining {
        if visit_with_pair_block(
            counts,
            tile,
            search.pair_blocks[tile.index() / 9],
            false,
            &mut |_| true,
        ) {
            result.insert(tile);
        }
    }
    result
}

/// Theoretical winning tile types for a before-draw hand, excluding fifth copies.
pub fn wait_mask(counts: &TileCounts) -> TileMask {
    if counts.is_before_draw() && shanten(counts, TileSet::FourPlayer) == 0 {
        tenpai_wait_mask(counts)
    } else {
        TileMask::EMPTY
    }
}

const WAIT_KINDS: [WaitKind; 7] = [
    WaitKind::Ryanmen,
    WaitKind::Shanpon,
    WaitKind::Kanchan,
    WaitKind::Penchan,
    WaitKind::Tanki,
    WaitKind::KokushiSingle,
    WaitKind::KokushiThirteen,
];

/// Returns all wait interpretations per tile type. Each non-empty entry is deduplicated and sorted
/// by [`WaitKind`].
pub fn waits(counts: &TileCounts) -> [Option<WaitInfo>; 34] {
    let mut result = std::array::from_fn(|_| None);
    let total = counts.total();
    if total % 3 != 1 || shanten(counts, TileSet::FourPlayer) != 0 {
        return result;
    }
    let search = WaitSearch::new(counts, total);
    for tile in search.standard | search.special {
        let mut bits = 0u8;
        visit_with_pair_block(
            counts,
            tile,
            search.pair_blocks[tile.index() / 9],
            search.special.contains(tile),
            &mut |candidate| {
                bits |= 1u8 << candidate.wait as u8;
                false
            },
        );
        if bits != 0 {
            let mut kinds = Vec::with_capacity(bits.count_ones() as usize);
            kinds.extend(
                WAIT_KINDS
                    .into_iter()
                    .filter(|&k| bits & (1u8 << k as u8) != 0),
            );
            result[tile.index()] = Some(WaitInfo { kinds });
        }
    }
    result
}

#[cfg(test)]
pub(super) mod reference {
    use super::{
        sequence, AgariCandidate, AgariShape, AgariTilePlacement, ClosedGroup, TileCounts,
        TileType, WaitInfo,
    };

    fn take_tiles<const N: usize>(
        mut counts: TileCounts,
        tiles: [TileType; N],
    ) -> Option<TileCounts> {
        for tile in tiles {
            counts.remove(tile)?;
        }
        Some(counts)
    }

    /// Enumerates all winning-hand candidates for a concealed hand (before adding `winning_tile`).
    ///
    /// Requires `3n + 1` tiles (`n` in `0..=4`). Returns an empty vector if the count is invalid
    /// or if winning would require a fifth copy of `winning_tile`.
    pub fn decompose_hand(counts: &TileCounts, winning_tile: TileType) -> Vec<AgariCandidate> {
        if !counts.is_before_draw() || counts.get(winning_tile) == 4 {
            return Vec::new();
        }

        let mut candidates = Vec::new();
        let mut groups = Vec::with_capacity(4);

        // 先确定和牌张的用途，只从原手牌扣去该组的其余实体对应的牌种。
        if let Some(rest) = take_tiles(*counts, [winning_tile]) {
            split_standard(rest, Some(winning_tile), None, &mut groups, &mut candidates);
        }

        if let Some(rest) = take_tiles(*counts, [winning_tile; 2]) {
            split_standard(
                rest,
                None,
                Some(ClosedGroup::Triplet(winning_tile)),
                &mut groups,
                &mut candidates,
            );
        }

        for offset in [-2, -1, 0] {
            let Some(start) = winning_tile.neighbor(offset) else {
                continue;
            };
            let Some(tiles) = sequence(start) else {
                continue;
            };
            let mut rest = *counts;
            let available = tiles
                .into_iter()
                .filter(|&tile| tile != winning_tile)
                .all(|tile| rest.remove(tile).is_some());
            if available {
                split_standard(
                    rest,
                    None,
                    Some(ClosedGroup::Sequence(start)),
                    &mut groups,
                    &mut candidates,
                );
            }
        }

        if counts.total() == 13 {
            add_special_shapes(counts, winning_tile, &mut candidates);
        }

        candidates.sort_unstable();
        candidates.dedup();
        candidates
    }

    /// `winning_group` is already removed from the hand and inserted in canonical order at the leaf.
    fn split_standard(
        counts: TileCounts,
        pair: Option<TileType>,
        winning_group: Option<ClosedGroup>,
        groups: &mut Vec<ClosedGroup>,
        candidates: &mut Vec<AgariCandidate>,
    ) {
        let Some(first) = TileType::all().find(|&tile| counts.get(tile) != 0) else {
            if let Some(pair) = pair {
                let mut sorted = groups.clone();
                sorted.sort_unstable();

                let placement = match winning_group {
                    Some(group) => {
                        // 相同面子只取第一个规范位置，不会丢失不同面子的落点。
                        let index = sorted.partition_point(|&other| other < group);
                        sorted.insert(index, group);
                        AgariTilePlacement::Group(index)
                    }
                    None => AgariTilePlacement::Pair,
                };
                candidates.push(AgariCandidate {
                    shape: AgariShape::Standard {
                        pair,
                        groups: sorted,
                    },
                    placement,
                });
            }
            return;
        };

        if pair.is_none() {
            if let Some(rest) = take_tiles(counts, [first; 2]) {
                split_standard(rest, Some(first), winning_group, groups, candidates);
            }
        }

        if let Some(rest) = take_tiles(counts, [first; 3]) {
            groups.push(ClosedGroup::Triplet(first));
            split_standard(rest, pair, winning_group, groups, candidates);
            groups.pop();
        }

        if let Some(rest) = sequence(first).and_then(|tiles| take_tiles(counts, tiles)) {
            groups.push(ClosedGroup::Sequence(first));
            split_standard(rest, pair, winning_group, groups, candidates);
            groups.pop();
        }
    }

    fn add_special_shapes(
        counts: &TileCounts,
        winning_tile: TileType,
        candidates: &mut Vec<AgariCandidate>,
    ) {
        let complete_count = |tile| counts.get(tile) + u8::from(tile == winning_tile);

        let pairs: Vec<_> = TileType::all()
            .filter(|&tile| complete_count(tile) == 2)
            .collect();
        if let Ok(pairs) = <[TileType; 7]>::try_from(pairs) {
            candidates.push(AgariCandidate {
                shape: AgariShape::Chiitoitsu { pairs },
                placement: AgariTilePlacement::Pair,
            });
        }

        let mut kokushi_pair = None;
        for tile in TileType::all().filter(|tile| tile.is_terminal_or_honor()) {
            match complete_count(tile) {
                1 => {}
                2 => kokushi_pair = Some(tile),
                _ => return,
            }
        }
        // 完整手牌为十四张。十三种幺九都出现且有对子时，恰有一个对子。
        if let Some(pair) = kokushi_pair {
            candidates.push(AgariCandidate {
                shape: AgariShape::Kokushi { pair },
                placement: if winning_tile == pair {
                    AgariTilePlacement::Pair
                } else {
                    AgariTilePlacement::KokushiMissingTile
                },
            });
        }
    }

    /// Returns all wait interpretations per tile type. Each non-empty entry is deduplicated and sorted
    /// by [`WaitKind`].
    pub fn waits(counts: &TileCounts) -> [Option<WaitInfo>; 34] {
        let mut result = std::array::from_fn(|_| None);
        if !counts.is_before_draw() {
            return result;
        }

        for tile in TileType::all() {
            let mut kinds: Vec<_> = decompose_hand(counts, tile)
                .iter()
                .filter_map(|candidate| candidate.wait_kind(tile))
                .collect();
            if !kinds.is_empty() {
                kinds.sort_unstable();
                kinds.dedup();
                result[tile.index()] = Some(WaitInfo { kinds });
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithm::test_support::hand;

    fn kinds(notation: &str, tile: TileType) -> Vec<WaitKind> {
        waits(&hand(notation))[tile.index()]
            .as_ref()
            .map(|info| info.kinds.clone())
            .unwrap_or_default()
    }

    #[test]
    fn standard_waits_distinguish_both_edges_and_both_open_ends() {
        use TileType as T;
        use WaitKind as W;
        for (notation, tile, expected) in [
            ("12m55p", T::MAN_3, W::Penchan),
            ("89m55p", T::MAN_7, W::Penchan),
            ("13m55p", T::MAN_2, W::Kanchan),
            ("23m55p", T::MAN_1, W::Ryanmen),
            ("78m55p", T::MAN_9, W::Ryanmen),
            ("11m22p", T::MAN_1, W::Shanpon),
            ("111m2p", T::PIN_2, W::Tanki),
            ("1z", T::EAST, W::Tanki),
        ] {
            assert_eq!(kinds(notation, tile), [expected], "{notation}, {tile}");
        }
        assert!(kinds("89m11p", T::PIN_1).is_empty());
        assert!(kinds("12z55p", T::WEST).is_empty());
    }

    #[test]
    fn pinfu_example_keeps_both_placements_for_the_same_shape() {
        let counts = hand("123456789m4456p");
        let candidates = decompose_hand(&counts, TileType::PIN_4);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].shape, candidates[1].shape);
        assert_eq!(candidates[0].placement, AgariTilePlacement::Pair);
        assert_eq!(candidates[1].placement, AgariTilePlacement::Group(3));
        assert_eq!(
            kinds("123456789m4456p", TileType::PIN_4),
            [WaitKind::Ryanmen, WaitKind::Tanki]
        );
        assert_eq!(
            kinds("123456789m4456p", TileType::PIN_7),
            [WaitKind::Ryanmen]
        );

        assert_eq!(
            kinds("333444m4456p", TileType::PIN_4),
            [WaitKind::Ryanmen, WaitKind::Tanki]
        );
        assert_eq!(kinds("333444m4456p", TileType::PIN_7), [WaitKind::Ryanmen]);
    }

    #[test]
    fn distinct_groups_can_give_the_same_wait_kind() {
        let counts = hand("23456m55p");
        let candidates = decompose_hand(&counts, TileType::MAN_4);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].shape, candidates[1].shape);
        assert_eq!(candidates[0].placement, AgariTilePlacement::Group(0));
        assert_eq!(candidates[1].placement, AgariTilePlacement::Group(1));
        assert_eq!(kinds("23456m55p", TileType::MAN_4), [WaitKind::Ryanmen]);
    }

    #[test]
    fn identical_groups_have_one_canonical_placement() {
        let candidates = decompose_hand(&hand("11223m55p"), TileType::MAN_3);
        assert_eq!(
            candidates,
            [AgariCandidate {
                shape: AgariShape::Standard {
                    pair: TileType::PIN_5,
                    groups: vec![ClosedGroup::Sequence(TileType::MAN_1); 2],
                },
                placement: AgariTilePlacement::Group(0),
            }]
        );
    }

    #[test]
    fn triplet_and_sequence_decompositions_are_both_preserved() {
        let candidates = decompose_hand(&hand("111222333m4p"), TileType::PIN_4);
        assert_eq!(candidates.len(), 2);
        let groups: Vec<_> = candidates
            .iter()
            .map(|candidate| {
                assert_eq!(candidate.placement, AgariTilePlacement::Pair);
                let AgariShape::Standard { pair, groups } = &candidate.shape else {
                    panic!("expected standard shape");
                };
                assert_eq!(*pair, TileType::PIN_4);
                groups.clone()
            })
            .collect();
        assert_eq!(groups[0], vec![ClosedGroup::Sequence(TileType::MAN_1); 3]);
        assert_eq!(
            groups[1],
            [
                ClosedGroup::Triplet(TileType::MAN_1),
                ClosedGroup::Triplet(TileType::MAN_2),
                ClosedGroup::Triplet(TileType::MAN_3),
            ]
        );
    }

    #[test]
    fn chiitoitsu_requires_seven_distinct_pairs_and_can_coexist_with_standard() {
        let candidates = decompose_hand(&hand("1122334455667m"), TileType::MAN_7);
        assert!(candidates.windows(2).all(|w| w[0] < w[1]));
        assert!(matches!(&candidates[0].shape, AgariShape::Standard { .. }));
        let last = candidates.last().expect("seven pairs candidate");
        let AgariShape::Chiitoitsu { pairs } = &last.shape else {
            panic!("seven pairs must follow standard shapes");
        };
        assert!(pairs.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(last.placement, AgariTilePlacement::Pair);
        assert_eq!(last.wait_kind(TileType::MAN_7), Some(WaitKind::Tanki));

        for (notation, win) in [
            ("1111223344556m", TileType::MAN_6),
            ("11223m55p", TileType::MAN_3),
        ] {
            assert!(decompose_hand(&hand(notation), win)
                .iter()
                .all(|candidate| !matches!(candidate.shape, AgariShape::Chiitoitsu { .. })));
        }
    }

    #[test]
    fn kokushi_distinguishes_missing_tile_from_thirteen_sided_wait() {
        let thirteen = hand("19m19p19s1234567z");
        let by_tile = waits(&thirteen);
        for tile in TileType::all() {
            if tile.is_terminal_or_honor() {
                assert_eq!(
                    decompose_hand(&thirteen, tile),
                    [AgariCandidate {
                        shape: AgariShape::Kokushi { pair: tile },
                        placement: AgariTilePlacement::Pair,
                    }]
                );
                assert_eq!(
                    by_tile[tile.index()].as_ref().expect("kokushi wait").kinds,
                    [WaitKind::KokushiThirteen]
                );
            } else {
                assert!(by_tile[tile.index()].is_none());
            }
        }

        let single = hand("119m19p19s123456z");
        let waits = waits(&single);
        assert_eq!(waits.iter().flatten().count(), 1);
        assert_eq!(
            waits[TileType::CHUN.index()].as_ref().expect("chun").kinds,
            [WaitKind::KokushiSingle]
        );
        assert_eq!(
            decompose_hand(&single, TileType::CHUN),
            [AgariCandidate {
                shape: AgariShape::Kokushi {
                    pair: TileType::MAN_1
                },
                placement: AgariTilePlacement::KokushiMissingTile,
            }]
        );
    }

    #[test]
    fn four_copies_can_be_used_across_groups_but_never_allow_a_fifth() {
        let counts = hand("111123m1z");
        assert_eq!(
            decompose_hand(&counts, TileType::EAST),
            [AgariCandidate {
                shape: AgariShape::Standard {
                    pair: TileType::EAST,
                    groups: vec![
                        ClosedGroup::Sequence(TileType::MAN_1),
                        ClosedGroup::Triplet(TileType::MAN_1),
                    ],
                },
                placement: AgariTilePlacement::Pair,
            }]
        );
        assert!(decompose_hand(&counts, TileType::MAN_1).is_empty());
        for notation in ["1111m", "1111z"] {
            assert!(waits(&hand(notation)).iter().all(Option::is_none));
        }
    }

    #[test]
    fn inapplicable_lengths_and_wire_tags() {
        for notation in ["", "11m", "123m", "111123m", "123456789m12344p"] {
            let counts = hand(notation);
            assert!(decompose_hand(&counts, TileType::MAN_1).is_empty());
            assert!(waits(&counts).iter().all(Option::is_none));
        }

        for (kind, tag) in [
            (WaitKind::Ryanmen, "ryanmen"),
            (WaitKind::Shanpon, "shanpon"),
            (WaitKind::Kanchan, "kanchan"),
            (WaitKind::Penchan, "penchan"),
            (WaitKind::Tanki, "tanki"),
            (WaitKind::KokushiSingle, "kokushi_single"),
            (WaitKind::KokushiThirteen, "kokushi_thirteen"),
        ] {
            assert_eq!(
                serde_json::to_value(kind).expect("serialize wait"),
                serde_json::json!(tag)
            );
        }
        let candidates = decompose_hand(&hand("123456789m4456p"), TileType::PIN_4);
        let json = serde_json::to_string(&candidates).expect("serialize candidates");
        assert_eq!(
            serde_json::from_str::<Vec<AgariCandidate>>(&json).expect("deserialize candidates"),
            candidates
        );
    }
}
