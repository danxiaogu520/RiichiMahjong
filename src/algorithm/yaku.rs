use std::ops::ControlFlow::{self, Break, Continue};

use serde::{Deserialize, Serialize};

use crate::core::{GameMode, Hand, Meld, Melds, Suit, Tile, TileType};
use crate::rules::{AgariRules, PairFu};

use super::dora::DoraHan;
use super::shape::{
    AgariCandidate, AgariShape, AgariTilePlacement, CandidateRef, ClosedGroup, ShapeRef, WaitKind,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgariContext {
    pub mode: GameMode,
    pub round_wind: TileType,
    pub seat_wind: TileType,
    pub method: AgariMethod,
    pub riichi: AgariRiichi,
    pub kita: Vec<Tile>,
    pub dora_indicators: Vec<Tile>,
    pub ura_indicators: Vec<Tile>,
}

#[derive(Clone, Copy)]
pub(crate) struct AgariContextView<'a> {
    pub(crate) mode: GameMode,
    pub(crate) round_wind: TileType,
    pub(crate) seat_wind: TileType,
    pub(crate) method: AgariMethod,
    pub(crate) riichi: AgariRiichi,
    pub(crate) kita: &'a [Tile],
    pub(crate) dora_indicators: &'a [Tile],
    pub(crate) ura_indicators: &'a [Tile],
}

impl<'a> From<&'a AgariContext> for AgariContextView<'a> {
    fn from(context: &'a AgariContext) -> Self {
        Self {
            mode: context.mode,
            round_wind: context.round_wind,
            seat_wind: context.seat_wind,
            method: context.method,
            riichi: context.riichi,
            kita: &context.kita,
            dora_indicators: &context.dora_indicators,
            ura_indicators: &context.ura_indicators,
        }
    }
}

/// Winning method. First-turn eligibility is verified by the engine from table history;
/// `FirstTsumo` distinguishes Tenhou vs. Chiihou by seat wind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgariMethod {
    Tsumo,
    Rinshan,
    Haitei,
    FirstTsumo,
    Ron,
    Houtei,
    RobKakan,
    RobAnkan,
    /// 3-player robbing a declared kita. Does not score Chankan and does not break the winner's ippatsu.
    RobKita,
    FirstRon,
}

impl AgariMethod {
    pub fn is_tsumo(self) -> bool {
        matches!(
            self,
            Self::Tsumo | Self::Rinshan | Self::Haitei | Self::FirstTsumo
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgariRiichi {
    None,
    Normal { ippatsu: bool },
    Double { ippatsu: bool },
}

impl AgariRiichi {
    pub fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }

    pub(super) fn ippatsu(self) -> bool {
        matches!(
            self,
            Self::Normal { ippatsu: true } | Self::Double { ippatsu: true }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Yaku {
    Riichi,
    DoubleRiichi,
    Ippatsu,
    MenzenTsumo,
    RinshanKaihou,
    Chankan,
    Haitei,
    Houtei,
    Tanyao,
    Pinfu,
    Iipeikou,
    Ryanpeikou,
    Haku,
    Hatsu,
    Chun,
    RoundWind,
    SeatWind,
    Chiitoitsu,
    SanshokuDoujun,
    Ittsu,
    Chanta,
    Junchan,
    Toitoi,
    Sanankou,
    SanshokuDoukou,
    Sankantsu,
    Shousangen,
    Honroutou,
    Honitsu,
    Chinitsu,
    Renhou,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Yakuman {
    Tenhou,
    Chiihou,
    Kokushi { juusanmen_machi: bool },
    Suuankou { tanki: bool },
    Daisangen,
    Shousuushii,
    Daisuushii,
    Tsuuiisou,
    Chinroutou,
    Ryuuiisou,
    Chuuren { kyuumen_machi: bool },
    Suukantsu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct YakuItem {
    pub yaku: Yaku,
    pub han: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct YakumanItem {
    pub yakuman: Yakuman,
    pub multiplier: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum HanResult {
    Regular { yaku: Vec<YakuItem>, dora: DoraHan },
    Yakuman { items: Vec<YakumanItem> },
}

impl HanResult {
    /// Returns the exact total han even for manually constructed or deserialized values.
    /// Natural yakuman returns `None`.
    pub fn total_han(&self) -> Option<u128> {
        match self {
            Self::Regular { yaku, dora } => {
                let ordinary: u128 = yaku.iter().map(|item| u128::from(item.han)).sum();
                Some(ordinary + u128::from(dora.total()))
            }
            Self::Yakuman { .. } => None,
        }
    }
}

/// Contributed tiles, the claimed discard, then the added tile of a kakan.
pub(crate) fn meld_tiles(meld: &Meld) -> impl Iterator<Item = Tile> + '_ {
    let (held, called, added): (&[Tile], Option<Tile>, Option<Tile>) = match meld {
        Meld::Chi { tiles, called, .. } | Meld::Pon { tiles, called, .. } => {
            (tiles, Some(*called), None)
        }
        Meld::Ankan { tiles } => (tiles, None, None),
        Meld::Minkan { tiles, called, .. } => (tiles, Some(*called), None),
        Meld::Kakan {
            tiles,
            called,
            added,
            ..
        } => (tiles, Some(*called), Some(*added)),
    };
    held.iter().copied().chain(called).chain(added)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupKind {
    Sequence,
    Triplet,
    Kan,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ScoringGroup {
    pub(super) tile_type: TileType,
    pub(super) kind: GroupKind,
    pub(super) open: bool,
}

pub(super) struct HandFacts {
    pub(super) closed: bool,
    pub(super) chiitoitsu: bool,
    pub(super) pair: Option<TileType>,
    pub(super) wait: WaitKind,
    groups: [ScoringGroup; 4],
    group_count: usize,
}

impl HandFacts {
    pub(super) fn from_candidate(
        candidate: CandidateRef<'_>,
        melds: &Melds,
        method: AgariMethod,
    ) -> Self {
        let mut facts = Self {
            closed: true,
            chiitoitsu: matches!(candidate.shape, ShapeRef::Chiitoitsu { .. }),
            pair: None,
            wait: candidate.wait,
            groups: [ScoringGroup {
                tile_type: TileType::EAST,
                kind: GroupKind::Sequence,
                open: false,
            }; 4],
            group_count: 0,
        };
        if let ShapeRef::Standard { pair, groups } = candidate.shape {
            facts.pair = Some(pair);
            for (index, &group) in groups.iter().enumerate() {
                let (tile_type, kind) = match group {
                    ClosedGroup::Sequence(t) => (t, GroupKind::Sequence),
                    ClosedGroup::Triplet(t) => (t, GroupKind::Triplet),
                };
                let open = kind == GroupKind::Triplet
                    && !method.is_tsumo()
                    && candidate.placement == AgariTilePlacement::Group(index);
                facts.push(ScoringGroup {
                    tile_type,
                    kind,
                    open,
                });
            }
        }
        for meld in melds.as_slice() {
            let (tile_type, kind) = match meld {
                Meld::Chi { tiles, called, .. } => (
                    tiles[0]
                        .tile_type()
                        .min(tiles[1].tile_type())
                        .min(called.tile_type()),
                    GroupKind::Sequence,
                ),
                Meld::Pon { called, .. } => (called.tile_type(), GroupKind::Triplet),
                Meld::Ankan { tiles } => (tiles[0].tile_type(), GroupKind::Kan),
                Meld::Kakan { called, .. } | Meld::Minkan { called, .. } => {
                    (called.tile_type(), GroupKind::Kan)
                }
            };
            let open = meld.is_open();
            facts.closed &= !open;
            facts.push(ScoringGroup {
                tile_type,
                kind,
                open,
            });
        }
        facts
    }

    pub(super) fn new(
        candidate: &AgariCandidate,
        melds: &Melds,
        win: TileType,
        method: AgariMethod,
    ) -> Self {
        let shape = match &candidate.shape {
            AgariShape::Standard { pair, groups } => ShapeRef::Standard {
                pair: *pair,
                groups,
            },
            AgariShape::Chiitoitsu { pairs } => ShapeRef::Chiitoitsu { pairs: *pairs },
            AgariShape::Kokushi { pair } => ShapeRef::Kokushi { pair: *pair },
        };
        Self::from_candidate(
            CandidateRef {
                shape,
                placement: candidate.placement,
                wait: candidate
                    .wait_kind(win)
                    .expect("canonical winning placement"),
            },
            melds,
            method,
        )
    }

    fn push(&mut self, group: ScoringGroup) {
        self.groups[self.group_count] = group;
        self.group_count += 1;
    }

    pub(super) fn groups(&self) -> &[ScoringGroup] {
        &self.groups[..self.group_count]
    }

    pub(super) fn pair_fu(&self, context: &AgariContextView<'_>, rules: &AgariRules) -> u16 {
        let Some(pair) = self.pair else { return 0 };
        if pair.suit() == Suit::Dragon {
            return 2;
        }
        match (pair == context.round_wind, pair == context.seat_wind) {
            (true, true) => match rules.double_wind_pair_fu {
                PairFu::Two => 2,
                PairFu::Four => 4,
            },
            (true, false) | (false, true) => 2,
            (false, false) => 0,
        }
    }

    pub(super) fn is_pinfu(&self, context: &AgariContextView<'_>, rules: &AgariRules) -> bool {
        self.closed
            && self.pair.is_some()
            && self.wait == WaitKind::Ryanmen
            && self.groups().iter().all(|g| g.kind == GroupKind::Sequence)
            && self.pair_fu(context, rules) == 0
    }

    fn sequence_count(&self, start: TileType) -> usize {
        self.groups()
            .iter()
            .filter(|g| g.kind == GroupKind::Sequence && g.tile_type == start)
            .count()
    }

    fn has_set(&self, tile: TileType) -> bool {
        self.groups()
            .iter()
            .any(|g| g.kind != GroupKind::Sequence && g.tile_type == tile)
    }

    fn set_count(&self, suit: Suit) -> usize {
        self.groups()
            .iter()
            .filter(|g| g.kind != GroupKind::Sequence && g.tile_type.suit() == suit)
            .count()
    }

    fn concealed_sets(&self) -> usize {
        self.groups()
            .iter()
            .filter(|g| g.kind != GroupKind::Sequence && !g.open)
            .count()
    }

    fn kan_count(&self) -> usize {
        self.groups()
            .iter()
            .filter(|g| g.kind == GroupKind::Kan)
            .count()
    }
}

const NUMBER_SUITS: [Suit; 3] = [Suit::Man, Suit::Pin, Suit::Sou];

fn three_suits(ordinal: u8, has: impl Fn(TileType) -> bool) -> bool {
    NUMBER_SUITS
        .iter()
        .all(|&s| TileType::from_suit_ordinal(s, ordinal).is_some_and(&has))
}

type Walk = ControlFlow<()>;

fn standard_yaku(
    facts: &HandFacts,
    pair: TileType,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
    emit: &mut impl FnMut(Yaku, u8) -> Walk,
) -> Walk {
    let closed = u8::from(facts.closed);
    let groups = facts.groups();
    if facts.is_pinfu(context, rules) {
        emit(Yaku::Pinfu, 1)?;
    }

    if facts.closed {
        let identical: usize = groups
            .iter()
            .enumerate()
            .filter(|(i, g)| {
                g.kind == GroupKind::Sequence
                    && !groups[..*i].iter().any(|prev| {
                        prev.kind == GroupKind::Sequence && prev.tile_type == g.tile_type
                    })
            })
            .map(|(_, g)| facts.sequence_count(g.tile_type) / 2)
            .sum();
        match identical {
            2 => emit(Yaku::Ryanpeikou, 3)?,
            1 => emit(Yaku::Iipeikou, 1)?,
            _ => {}
        }
    }

    for (tile, yaku) in [
        (TileType::HAKU, Yaku::Haku),
        (TileType::HATSU, Yaku::Hatsu),
        (TileType::CHUN, Yaku::Chun),
        (context.round_wind, Yaku::RoundWind),
        (context.seat_wind, Yaku::SeatWind),
    ] {
        if facts.has_set(tile) {
            emit(yaku, 1)?;
        }
    }
    if (1..=7).any(|rank| three_suits(rank, |t| facts.sequence_count(t) > 0)) {
        emit(Yaku::SanshokuDoujun, 1 + closed)?;
    }
    if NUMBER_SUITS.iter().any(|&s| {
        [1, 4, 7].iter().all(|&rank| {
            TileType::from_suit_ordinal(s, rank).is_some_and(|t| facts.sequence_count(t) > 0)
        })
    }) {
        emit(Yaku::Ittsu, 1 + closed)?;
    }
    if (1..=9).any(|rank| three_suits(rank, |t| facts.has_set(t))) {
        emit(Yaku::SanshokuDoukou, 2)?;
    }

    if groups.iter().all(|g| g.kind != GroupKind::Sequence) {
        emit(Yaku::Toitoi, 2)?;
    } else if pair.is_terminal_or_honor()
        && groups.iter().all(|g| match g.kind {
            GroupKind::Sequence => matches!(g.tile_type.ordinal(), 1 | 7),
            GroupKind::Triplet | GroupKind::Kan => g.tile_type.is_terminal_or_honor(),
        })
    {
        if pair.is_honor() || groups.iter().any(|g| g.tile_type.is_honor()) {
            emit(Yaku::Chanta, 1 + closed)?;
        } else {
            emit(Yaku::Junchan, 2 + closed)?;
        }
    }
    if facts.concealed_sets() == 3 {
        emit(Yaku::Sanankou, 2)?;
    }
    if facts.kan_count() == 3 {
        emit(Yaku::Sankantsu, 2)?;
    }
    if facts.set_count(Suit::Dragon) == 2 && pair.suit() == Suit::Dragon {
        emit(Yaku::Shousangen, 2)?;
    }
    Continue(())
}

fn hand_yaku(
    facts: &HandFacts,
    tiles: &[TileType],
    context: &AgariContextView<'_>,
    rules: &AgariRules,
    emit: &mut impl FnMut(Yaku, u8) -> Walk,
) -> Walk {
    if (facts.closed || rules.open_tanyao) && tiles.iter().all(|t| t.is_simple()) {
        emit(Yaku::Tanyao, 1)?;
    }
    if tiles.iter().all(|t| t.is_terminal_or_honor()) {
        emit(Yaku::Honroutou, 2)?;
    }
    if let Some(suit) = tiles.iter().find(|t| t.is_number()).map(|t| t.suit()) {
        if tiles.iter().all(|t| t.is_honor() || t.suit() == suit) {
            let closed = u8::from(facts.closed);
            if tiles.iter().any(|t| t.is_honor()) {
                emit(Yaku::Honitsu, 2 + closed)?;
            } else {
                emit(Yaku::Chinitsu, 5 + closed)?;
            }
        }
    }
    if let Some(pair) = facts.pair {
        standard_yaku(facts, pair, context, rules, emit)?;
    } else if facts.chiitoitsu {
        emit(Yaku::Chiitoitsu, 2)?;
    }
    Continue(())
}

pub(super) fn visit_regular(
    facts: &HandFacts,
    tiles: &[TileType],
    context: &AgariContextView<'_>,
    rules: &AgariRules,
    mut emit: impl FnMut(Yaku, u8) -> Walk,
) -> Walk {
    match context.riichi {
        AgariRiichi::Normal { .. } => emit(Yaku::Riichi, 1)?,
        AgariRiichi::Double { .. } => emit(Yaku::DoubleRiichi, 2)?,
        AgariRiichi::None => {}
    }
    if rules.ippatsu && context.riichi.ippatsu() {
        emit(Yaku::Ippatsu, 1)?;
    }
    if facts.closed && context.method.is_tsumo() {
        emit(Yaku::MenzenTsumo, 1)?;
    }
    match context.method {
        AgariMethod::Rinshan => emit(Yaku::RinshanKaihou, 1)?,
        AgariMethod::RobKakan => emit(Yaku::Chankan, 1)?,
        AgariMethod::Haitei => emit(Yaku::Haitei, 1)?,
        AgariMethod::Houtei => emit(Yaku::Houtei, 1)?,
        _ => {}
    }
    hand_yaku(facts, tiles, context, rules, &mut emit)
}

pub(super) fn regular_yaku(
    facts: &HandFacts,
    tiles: &[TileType],
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> Vec<YakuItem> {
    let mut items = Vec::new();
    let _ = visit_regular(facts, tiles, context, rules, |yaku, han| {
        items.push(YakuItem { yaku, han });
        Continue(())
    });
    items
}

fn chuuren(tiles: &[TileType], winning_tile: TileType, closed: bool) -> Option<bool> {
    if !closed || tiles.len() != 14 || !winning_tile.is_number() {
        return None;
    }
    let suit = winning_tile.suit();
    let mut counts = [0u8; 9];
    for &kind in tiles {
        if kind.suit() != suit {
            return None;
        }
        counts[usize::from(kind.ordinal() - 1)] += 1;
    }
    const BASE: [u8; 9] = [3, 1, 1, 1, 1, 1, 1, 1, 3];
    if counts.iter().zip(BASE).any(|(&n, required)| n < required) {
        return None;
    }
    counts[usize::from(winning_tile.ordinal() - 1)] -= 1;
    Some(counts == BASE)
}

fn hand_yakuman(
    facts: &HandFacts,
    tiles: &[TileType],
    win: TileType,
    rules: &AgariRules,
    emit: &mut impl FnMut(YakumanItem) -> Walk,
) -> Walk {
    let mut add = |yakuman, double| {
        emit(YakumanItem {
            yakuman,
            multiplier: if double { 2 } else { 1 },
        })
    };
    let double = &rules.double_yakuman;
    if matches!(
        facts.wait,
        WaitKind::KokushiSingle | WaitKind::KokushiThirteen
    ) {
        let juusanmen_machi = facts.wait == WaitKind::KokushiThirteen;
        add(
            Yakuman::Kokushi { juusanmen_machi },
            juusanmen_machi && double.kokushi_juusanmen_machi,
        )?;
    }
    if facts.concealed_sets() == 4 {
        let tanki = facts.wait == WaitKind::Tanki;
        add(Yakuman::Suuankou { tanki }, tanki && double.suuankou_tanki)?;
    }
    if facts.set_count(Suit::Dragon) == 3 {
        add(Yakuman::Daisangen, false)?;
    }
    match facts.set_count(Suit::Wind) {
        4 => add(Yakuman::Daisuushii, double.daisuushii)?,
        3 if facts.pair.is_some_and(|p| p.suit() == Suit::Wind) => {
            add(Yakuman::Shousuushii, false)?
        }
        _ => {}
    }
    if tiles.iter().all(|t| t.is_honor()) {
        add(Yakuman::Tsuuiisou, false)?;
    }
    if tiles.iter().all(|t| t.is_terminal()) {
        add(Yakuman::Chinroutou, false)?;
    }
    let all_green = tiles.iter().all(|&t| {
        t == TileType::HATSU || (t.suit() == Suit::Sou && matches!(t.ordinal(), 2 | 3 | 4 | 6 | 8))
    });
    if all_green && (!rules.ryuuiisou_requires_hatsu || tiles.contains(&TileType::HATSU)) {
        add(Yakuman::Ryuuiisou, false)?;
    }
    if let Some(kyuumen_machi) = chuuren(tiles, win, facts.closed) {
        add(
            Yakuman::Chuuren { kyuumen_machi },
            kyuumen_machi && double.chuuren_kyuumen_machi,
        )?;
    }
    if facts.kan_count() == 4 {
        add(Yakuman::Suukantsu, false)?;
    }
    Continue(())
}

pub(super) fn visit_natural(
    facts: &HandFacts,
    tiles: &[TileType],
    win: TileType,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
    mut emit: impl FnMut(YakumanItem) -> Walk,
) -> Walk {
    if context.method == AgariMethod::FirstTsumo {
        let yakuman = if context.seat_wind == TileType::EAST {
            Yakuman::Tenhou
        } else {
            Yakuman::Chiihou
        };
        emit(YakumanItem {
            yakuman,
            multiplier: 1,
        })?;
    }
    hand_yakuman(facts, tiles, win, rules, &mut emit)
}

pub(super) fn natural_yakuman(
    facts: &HandFacts,
    tiles: &[TileType],
    win: TileType,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> Vec<YakumanItem> {
    let mut items: Vec<YakumanItem> = Vec::new();
    let _ = visit_natural(facts, tiles, win, context, rules, |item| {
        if rules.stack_yakuman || items.is_empty() {
            items.push(item);
        } else if item.multiplier > items[0].multiplier {
            items[0] = item;
        }
        Continue(())
    });
    items
}

pub(super) fn has_yaku(
    facts: &HandFacts,
    tiles: &[TileType],
    win: TileType,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> bool {
    (context.method == AgariMethod::FirstRon && rules.renhou_mangan)
        || visit_regular(facts, tiles, context, rules, |_, _| Break(())).is_break()
        || visit_natural(facts, tiles, win, context, rules, |_| Break(())).is_break()
}

#[derive(Default)]
struct Patterns {
    han: [u8; Yaku::Renhou as usize + 1],
    natural: [Option<YakumanItem>; 12],
}

impl Patterns {
    fn collect(
        facts: &HandFacts,
        tiles: &[TileType],
        win: TileType,
        ctx: &AgariContextView<'_>,
        rules: &AgariRules,
    ) -> Self {
        let mut result = Self::default();
        let _ = hand_yaku(facts, tiles, ctx, rules, &mut |yaku, han| {
            result.han[yaku as usize] = han;
            Continue(())
        });
        let mut slots = result.natural.iter_mut();
        let _ = hand_yakuman(facts, tiles, win, rules, &mut |item| {
            *slots.next().expect("one slot per natural yakuman variant") = Some(item);
            Continue(())
        });
        result
    }

    fn retained_by(&self, after: &Self) -> bool {
        self.han
            .iter()
            .zip(after.han)
            .all(|(&old, new)| old == 0 || old == new)
            && self
                .natural
                .iter()
                .flatten()
                .all(|item| after.natural.contains(&Some(*item)))
    }
}

impl AgariCandidate {
    pub(crate) fn retains_ankan_yaku(
        &self,
        hand: &Hand,
        melds: &Melds,
        kan: TileType,
        win: TileType,
        context: &AgariContext,
        rules: &AgariRules,
    ) -> bool {
        if hand.len() + 3 * melds.len() != 13 {
            return false;
        }
        let context = AgariContextView::from(context);
        let mut kinds = [win; 18];
        let mut len = 0;
        for tile in hand
            .tiles()
            .iter()
            .copied()
            .chain(melds.as_slice().iter().flat_map(meld_tiles))
        {
            kinds[len] = tile.tile_type();
            len += 1;
        }
        // The winning tile is already in the next slot. A proposed ankan
        // needs a concealed triplet, so at most three earlier kans contribute extra tiles.
        len += 1;
        if len == kinds.len() {
            return false;
        }
        kinds[len] = kan;
        for method in [AgariMethod::Ron, AgariMethod::Tsumo] {
            let mut facts = HandFacts::new(self, melds, win, method);
            let old = Patterns::collect(&facts, &kinds[..len], win, &context, rules);
            let Some(group) = facts.groups[..facts.group_count]
                .iter_mut()
                .find(|g| g.tile_type == kan && g.kind == GroupKind::Triplet && !g.open)
            else {
                return false;
            };
            group.kind = GroupKind::Kan;
            let new = Patterns::collect(&facts, &kinds[..=len], win, &context, rules);
            if !old.retained_by(&new) {
                return false;
            }
        }
        true
    }
}
