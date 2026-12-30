use std::cell::OnceCell;
use std::error::Error;
use std::fmt;
use std::ops::ControlFlow::Continue;

use serde::{Deserialize, Serialize};

use crate::core::{GameMode, Hand, Meld, Melds, Seat, Suit, Tile, TileType};
use crate::rules::AgariRules;

use super::counts::TileCounts;
use super::dora::{count_dora, DoraHan};
use super::fu::{calculate_fu, scalar_fu, FuResult};
use super::scoring;
use super::shape::{visit_candidates, AgariCandidate, ShapeRef};
use super::yaku::{
    has_yaku, meld_tiles, natural_yakuman, regular_yaku, visit_natural, visit_regular,
    AgariContext, AgariContextView, AgariMethod, HanResult, HandFacts, Yaku, YakuItem,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgariInfo {
    pub candidate: AgariCandidate,
    /// Alternate tile type used for Tenhou scoring when [`crate::rules::DealerOpening::FourteenTiles`]
    /// selects a higher-scoring tile; `None` means the drawn tile itself was scored.
    #[serde(deserialize_with = "Option::<TileType>::deserialize")]
    pub scoring_tile: Option<TileType>,
    pub han: HanResult,
    pub fu: FuResult,
    pub base_points: u32,
}

impl AgariInfo {
    pub fn base_points(&self) -> u32 {
        self.base_points
    }

    fn priority(&self) -> (u32, bool, u128, u16) {
        (
            self.base_points(),
            matches!(self.han, HanResult::Yakuman { .. }),
            self.han.total_han().unwrap_or(0),
            self.fu.scoring_fu().unwrap_or(0),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum AgariInputError {
    TileCount { concealed: usize, melds: usize },
    TileOutsideMode(Tile),
    DuplicateTile(Tile),
    KitaDisabled,
    InvalidKita(Tile),
    TooManyKitas(usize),
    RobbedKanTileConflict(TileType),
    RobbedKitaNotNorth(TileType),
    InconsistentIppatsu,
    RoundWind(TileType),
    SeatWind(TileType),
    TooManyIndicators { omote: usize, ura: usize },
    OpenRiichi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgariError {
    InvalidInput(AgariInputError),
    NotComplete,
    NoYaku,
    ForbiddenMethod(AgariMethod),
}

impl fmt::Display for AgariError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(reason) => match reason {
                AgariInputError::TileCount { concealed, melds } => {
                    write!(
                        f,
                        "invalid hand size: {concealed} concealed tiles and {melds} melds"
                    )
                }
                AgariInputError::TileOutsideMode(tile) => {
                    write!(f, "tile {} is not part of this game mode", tile.tile_type())
                }
                AgariInputError::DuplicateTile(tile) => {
                    write!(f, "duplicate tile id {}", tile.id())
                }
                AgariInputError::KitaDisabled => {
                    f.write_str("kita tiles require three-player mode with agari.kita enabled")
                }
                AgariInputError::InvalidKita(tile) => {
                    write!(f, "kita tile must be north, got {}", tile.tile_type())
                }
                AgariInputError::TooManyKitas(count) => {
                    write!(f, "too many kita tiles: {count} (maximum 4)")
                }
                AgariInputError::RobbedKanTileConflict(kind) => {
                    write!(
                        f,
                        "another copy of the robbed kan tile {kind} is outside the kan"
                    )
                }
                AgariInputError::RobbedKitaNotNorth(kind) => {
                    write!(f, "rob_kita winning tile must be north, got {kind}")
                }
                AgariInputError::InconsistentIppatsu => f.write_str(
                    "the supplied kan, kita, or rinshan is inconsistent with active ippatsu",
                ),
                AgariInputError::RoundWind(tile) => write!(f, "invalid round wind {tile}"),
                AgariInputError::SeatWind(tile) => write!(f, "invalid seat wind {tile}"),
                AgariInputError::TooManyIndicators { omote, ura } => {
                    write!(f, "too many indicators: {omote} omote and {ura} ura")
                }
                AgariInputError::OpenRiichi => f.write_str("riichi requires a closed hand"),
            },
            Self::NotComplete => f.write_str("the winning tile does not complete the hand"),
            Self::NoYaku => f.write_str("the completed hand has no yaku"),
            Self::ForbiddenMethod(method) => write!(f, "ineligible winning method {method:?}"),
        }
    }
}

impl Error for AgariError {}

fn validate_context(
    context: &AgariContextView<'_>,
    melds: &Melds,
    rules: &AgariRules,
) -> Result<(), AgariError> {
    if context.round_wind.suit() != Suit::Wind {
        return Err(AgariError::InvalidInput(AgariInputError::RoundWind(
            context.round_wind,
        )));
    }
    if Seat::try_from(context.seat_wind)
        .ok()
        .is_none_or(|seat| !context.mode.contains_seat(seat))
    {
        return Err(AgariError::InvalidInput(AgariInputError::SeatWind(
            context.seat_wind,
        )));
    }
    if context.dora_indicators.len() > 5 || context.ura_indicators.len() > 5 {
        return Err(AgariError::InvalidInput(
            AgariInputError::TooManyIndicators {
                omote: context.dora_indicators.len(),
                ura: context.ura_indicators.len(),
            },
        ));
    }
    if !context.kita.is_empty() {
        if context.mode != GameMode::ThreePlayer || !rules.kita {
            return Err(AgariError::InvalidInput(AgariInputError::KitaDisabled));
        }
        if context.kita.len() > 4 {
            return Err(AgariError::InvalidInput(AgariInputError::TooManyKitas(
                context.kita.len(),
            )));
        }
        if let Some(&tile) = context
            .kita
            .iter()
            .find(|tile| tile.tile_type() != TileType::NORTH)
        {
            return Err(AgariError::InvalidInput(AgariInputError::InvalidKita(tile)));
        }
    }
    if context.riichi.is_active() && melds.as_slice().iter().any(Meld::is_open) {
        return Err(AgariError::InvalidInput(AgariInputError::OpenRiichi));
    }

    if context.riichi.ippatsu()
        && (context.method == AgariMethod::Rinshan
            || (matches!(context.riichi, super::yaku::AgariRiichi::Double { .. })
                && (!melds.is_empty() || !context.kita.is_empty())))
    {
        return Err(AgariError::InvalidInput(
            AgariInputError::InconsistentIppatsu,
        ));
    }

    let forbidden = match context.method {
        AgariMethod::FirstTsumo | AgariMethod::FirstRon => {
            !melds.is_empty()
                || !context.kita.is_empty()
                || context.riichi.is_active()
                || (context.method == AgariMethod::FirstRon && context.seat_wind == TileType::EAST)
        }
        AgariMethod::Rinshan => {
            !melds.as_slice().iter().any(Meld::is_kan) && context.kita.is_empty()
        }
        AgariMethod::RobAnkan => !rules.kokushi_rob_ankan,
        AgariMethod::RobKita => context.mode != GameMode::ThreePlayer || !rules.kita,
        _ => false,
    };
    if forbidden {
        return Err(AgariError::ForbiddenMethod(context.method));
    }
    Ok(())
}

struct WinningTiles {
    physical: [Tile; 18],
    kinds: [TileType; 18],
    len: usize,
}

impl WinningTiles {
    fn tiles(&self) -> &[Tile] {
        &self.physical[..self.len]
    }
    fn kinds(&self) -> &[TileType] {
        &self.kinds[..self.len]
    }
}

fn collect_tiles(
    hand: &Hand,
    melds: &Melds,
    winning_tile: Tile,
    context: &AgariContextView<'_>,
) -> Result<WinningTiles, AgariError> {
    if melds.len() > 4 || hand.len() + 3 * melds.len() != 13 {
        return Err(AgariError::InvalidInput(AgariInputError::TileCount {
            concealed: hand.len(),
            melds: melds.len(),
        }));
    }
    let tile_set = context.mode.tile_set();
    if !tile_set.contains_tile(winning_tile) {
        return Err(AgariError::InvalidInput(AgariInputError::TileOutsideMode(
            winning_tile,
        )));
    }
    if context.method == AgariMethod::RobKita && winning_tile.tile_type() != TileType::NORTH {
        return Err(AgariError::InvalidInput(
            AgariInputError::RobbedKitaNotNorth(winning_tile.tile_type()),
        ));
    }

    let mut tiles = WinningTiles {
        physical: [winning_tile; 18],
        kinds: [winning_tile.tile_type(); 18],
        len: 0,
    };
    let mut seen = [false; 136];
    seen[usize::from(winning_tile.id())] = true;
    let robbing = matches!(
        context.method,
        AgariMethod::RobAnkan | AgariMethod::RobKakan
    );
    let mut robbed_type_outside_kan = false;
    let mut check = |tile: Tile| {
        if !tile_set.contains_tile(tile) {
            return Err(AgariError::InvalidInput(AgariInputError::TileOutsideMode(
                tile,
            )));
        }
        if std::mem::replace(&mut seen[usize::from(tile.id())], true) {
            return Err(AgariError::InvalidInput(AgariInputError::DuplicateTile(
                tile,
            )));
        }
        if robbing && tile.tile_type() == winning_tile.tile_type() {
            robbed_type_outside_kan = true;
        }
        Ok(())
    };
    for tile in hand
        .tiles()
        .iter()
        .copied()
        .chain(melds.as_slice().iter().flat_map(meld_tiles))
    {
        check(tile)?;
        tiles.physical[tiles.len] = tile;
        tiles.kinds[tiles.len] = tile.tile_type();
        tiles.len += 1;
    }
    for &tile in context
        .kita
        .iter()
        .chain(context.dora_indicators)
        .chain(context.ura_indicators)
    {
        check(tile)?;
    }
    if robbed_type_outside_kan {
        return Err(AgariError::InvalidInput(
            AgariInputError::RobbedKanTileConflict(winning_tile.tile_type()),
        ));
    }

    // 指示牌与拔北只参与占有关系校验。手牌计番集合只含和家纯手牌、副露及和牌张。
    // The unused slots were initialized with the winning tile.
    tiles.len += 1;
    Ok(tiles)
}

fn checked_tiles(
    hand: &Hand,
    melds: &Melds,
    win: Tile,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> Result<WinningTiles, AgariError> {
    validate_context(context, melds, rules)?;
    collect_tiles(hand, melds, win, context)
}

fn concealed_counts(hand: &Hand, melds: &Melds) -> Result<TileCounts, AgariError> {
    TileCounts::from_hand(hand).ok_or(AgariError::InvalidInput(AgariInputError::TileCount {
        concealed: hand.len(),
        melds: melds.len(),
    }))
}

fn allowed(method: AgariMethod, shape: ShapeRef<'_>) -> bool {
    method != AgariMethod::RobAnkan || matches!(shape, ShapeRef::Kokushi { .. })
}

/// The first flag concerns the shape alone. A missing scoring input stops
/// the search as soon as that flag is known.
fn eligibility<'a>(
    counts: &TileCounts,
    melds: &Melds,
    win: TileType,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
    mut scoring_tiles: impl FnMut() -> Option<&'a WinningTiles>,
) -> (bool, bool) {
    let mut matched = false;
    let mut legal = false;
    visit_candidates(counts, win, |candidate| {
        if !allowed(context.method, candidate.shape) {
            return false;
        }
        matched = true;
        let Some(tiles) = scoring_tiles() else {
            return true;
        };
        let facts = HandFacts::from_candidate(candidate, melds, context.method);
        legal = has_yaku(&facts, tiles.kinds(), win, context, rules);
        legal
    });
    (matched, legal)
}

pub(crate) fn can_agari_view(
    hand: &Hand,
    melds: &Melds,
    win: Tile,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> Result<bool, AgariInputError> {
    let checked = checked_tiles(hand, melds, win, context, rules)
        .and_then(|tiles| concealed_counts(hand, melds).map(|counts| (tiles, counts)));
    match checked {
        Ok((tiles, counts)) => {
            Ok(
                eligibility(&counts, melds, win.tile_type(), context, rules, || {
                    Some(&tiles)
                })
                .1,
            )
        }
        Err(AgariError::InvalidInput(input)) => Err(input),
        Err(AgariError::ForbiddenMethod(_) | AgariError::NotComplete | AgariError::NoYaku) => {
            Ok(false)
        }
    }
}

/// Both response facts come from the same traversal. On an already-furiten
/// seat, the first eligible structural placement determines the result.
pub(crate) fn ron_agari_view(
    hand: &Hand,
    melds: &Melds,
    counts: &TileCounts,
    win: Tile,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
    furiten: bool,
) -> (bool, bool) {
    let tiles = OnceCell::new();
    eligibility(counts, melds, win.tile_type(), context, rules, || {
        if furiten {
            return None;
        }
        tiles
            .get_or_init(|| checked_tiles(hand, melds, win, context, rules).ok())
            .as_ref()
    })
}

/// Tests whether the supplied winning tile gives a legal win with yaku.
/// Input errors follow the same precedence as [`agari_info`].
pub fn can_agari(
    hand: &Hand,
    melds: &Melds,
    winning_tile: Tile,
    context: &AgariContext,
    rules: &AgariRules,
) -> Result<bool, AgariInputError> {
    can_agari_view(hand, melds, winning_tile, &context.into(), rules)
}

fn selects_tenhou_tile(context: &AgariContext, rules: &AgariRules) -> bool {
    context.method == AgariMethod::FirstTsumo
        && context.seat_wind == TileType::EAST
        && rules.dealer_opening.deals_fourteen()
}

/// Maximum basic points over the eligible placements, including independent renhou.
pub fn agari_base_points(
    hand: &Hand,
    melds: &Melds,
    winning_tile: Tile,
    context: &AgariContext,
    rules: &AgariRules,
) -> Result<u32, AgariError> {
    if selects_tenhou_tile(context, rules) {
        return agari_info(hand, melds, winning_tile, context, rules)
            .map(|info| info.base_points());
    }
    let context = &AgariContextView::from(context);
    let tiles = checked_tiles(hand, melds, winning_tile, context, rules)?;
    let counts = concealed_counts(hand, melds)?;
    let kind = winning_tile.tile_type();
    let mut complete = false;
    let mut permitted = false;
    let mut best = None;
    let mut dora = None;

    visit_candidates(&counts, kind, |candidate| {
        complete = true;
        if !allowed(context.method, candidate.shape) {
            return false;
        }
        permitted = true;
        let facts = HandFacts::from_candidate(candidate, melds, context.method);
        let mut multiplier = 0u32;
        let _ = visit_natural(&facts, tiles.kinds(), kind, context, rules, |item| {
            let value = u32::from(item.multiplier);
            if rules.stack_yakuman {
                multiplier += value;
            } else {
                multiplier = multiplier.max(value);
            }
            Continue(())
        });
        let mut points = 8000 * multiplier;
        if multiplier == 0 {
            let mut ordinary = 0u16;
            let _ = visit_regular(&facts, tiles.kinds(), context, rules, |_, han| {
                ordinary += u16::from(han);
                Continue(())
            });
            if ordinary > 0 {
                let bonus =
                    *dora.get_or_insert_with(|| count_dora(tiles.tiles(), context, rules).total());
                let han = u128::from(ordinary) + u128::from(bonus);
                // At five han and above the point limit depends only on han.
                let fu = if han < 5 {
                    scalar_fu(&facts, context, rules)
                } else {
                    0
                };
                points = scoring::regular_points(han, fu, rules);
            }
            if context.method == AgariMethod::FirstRon && rules.renhou_mangan {
                points = points.max(2000);
            }
        }
        if points > 0 {
            best = Some(best.map_or(points, |previous: u32| previous.max(points)));
        }
        false
    });

    if !complete {
        return Err(AgariError::NotComplete);
    }
    if !permitted {
        return Err(AgariError::ForbiddenMethod(context.method));
    }
    best.ok_or(AgariError::NoYaku)
}

fn consider(
    best: &mut Option<AgariInfo>,
    candidate: AgariCandidate,
    han: HanResult,
    fu: FuResult,
    rules: &AgariRules,
) {
    let info = AgariInfo {
        base_points: scoring::base_points(&han, &fu, rules),
        candidate,
        scoring_tile: None,
        han,
        fu,
    };
    // The visitor can produce candidates in any order. Break exact score
    // ties by the same canonical order as decompose_hand.
    if best.as_ref().is_none_or(|previous| {
        info.priority()
            .cmp(&previous.priority())
            .then_with(|| previous.candidate.cmp(&info.candidate))
            .is_gt()
    }) {
        *best = Some(info);
    }
}

/// Evaluates a winning hand and returns the highest-scoring decomposition, yaku, fu, and base points.
///
/// `hand` is the concealed hand before adding `winning_tile` (which must not already be in `hand`).
/// Table-level facts (uninterrupted first turn, haitei/houtei timing, etc.) are supplied via `context`.
/// Under [`crate::rules::DealerOpening::FourteenTiles`], Tenhou may pick a higher-scoring tile from
/// the 14-tile opening hand, recorded in [`AgariInfo::scoring_tile`].
pub fn agari_info(
    hand: &Hand,
    melds: &Melds,
    winning_tile: Tile,
    context: &AgariContext,
    rules: &AgariRules,
) -> Result<AgariInfo, AgariError> {
    let select_tile = selects_tenhou_tile(context, rules);
    let context = &AgariContextView::from(context);
    let tiles = checked_tiles(hand, melds, winning_tile, context, rules)?;
    let counts = concealed_counts(hand, melds)?;
    let kind = winning_tile.tile_type();
    let mut best = agari_info_for_tile(&counts, kind, melds, &tiles, context, rules)?;
    if select_tile {
        // 起手牌同分时按牌种排序。
        let mut best_kind = kind;
        for alternative in TileType::all().filter(|&tile| tile != kind && counts.get(tile) != 0) {
            let mut before = counts;
            before.remove(alternative).expect("alternate tile in hand");
            before.add(kind).expect("validated draw fits in hand");
            let mut info =
                agari_info_for_tile(&before, alternative, melds, &tiles, context, rules)?;
            if info.base_points() > best.base_points()
                || (info.base_points() == best.base_points() && alternative < best_kind)
            {
                info.scoring_tile = Some(alternative);
                best = info;
                best_kind = alternative;
            }
        }
    }
    Ok(best)
}

fn agari_info_for_tile(
    counts: &TileCounts,
    kind: TileType,
    melds: &Melds,
    tiles: &WinningTiles,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> Result<AgariInfo, AgariError> {
    let mut dora = None;
    let tile_types = tiles.kinds();
    let renhou = context.method == AgariMethod::FirstRon && rules.renhou_mangan;
    let mut best = None;
    let mut complete = false;
    let mut allowed_shape = false;

    visit_candidates(counts, kind, |candidate| {
        complete = true;
        if !allowed(context.method, candidate.shape) {
            return false;
        }
        allowed_shape = true;
        let facts = HandFacts::from_candidate(candidate, melds, context.method);
        let items = natural_yakuman(&facts, tile_types, kind, context, rules);
        if !items.is_empty() {
            consider(
                &mut best,
                candidate.into_owned(),
                HanResult::Yakuman { items },
                FuResult::NotApplicable,
                rules,
            );
            return false;
        }

        let yaku = regular_yaku(&facts, tile_types, context, rules);
        if !yaku.is_empty() {
            let fu = calculate_fu(&facts, context, rules);
            let dora = *dora.get_or_insert_with(|| count_dora(tiles.tiles(), context, rules));
            consider(
                &mut best,
                candidate.into_owned(),
                HanResult::Regular { yaku, dora },
                fu,
                rules,
            );
        }

        if renhou {
            // 五翻仅用于表示独立满贯及同值比较。该候选没有宝牌和符。
            consider(
                &mut best,
                candidate.into_owned(),
                HanResult::Regular {
                    yaku: vec![YakuItem {
                        yaku: Yaku::Renhou,
                        han: 5,
                    }],
                    dora: DoraHan::default(),
                },
                FuResult::NotApplicable,
                rules,
            );
        }
        false
    });

    if !complete {
        return Err(AgariError::NotComplete);
    }
    if !allowed_shape {
        return Err(AgariError::ForbiddenMethod(context.method));
    }
    best.ok_or(AgariError::NoYaku)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::algorithm::test_support::hand as counts;
    use crate::algorithm::{
        decompose_hand, AgariRiichi, AgariShape, FixedFuReason, FuReason, WaitKind, Yakuman,
        YakumanItem,
    };
    use crate::core::Seat;
    use crate::rules::DealerOpening;
    use crate::rules::{AkaDora, GameConfig, GameLength, PairFu};

    fn rules() -> AgariRules {
        let mut rules = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan).agari;
        rules.aka_dora = AkaDora::Disabled;
        rules.stack_yakuman = true;
        rules.open_tanyao = true;
        rules
    }

    fn context(method: AgariMethod) -> AgariContext {
        AgariContext {
            mode: GameMode::FourPlayer,
            round_wind: TileType::EAST,
            seat_wind: TileType::SOUTH,
            method,
            riichi: AgariRiichi::None,
            kita: Vec::new(),
            dora_indicators: Vec::new(),
            ura_indicators: Vec::new(),
        }
    }

    // 所有区域共享副本分配器，同牌种跨手牌、和牌张、副露时仍是不同实体。
    fn take(pool: &mut [u8; 34], notation: &str) -> Vec<Tile> {
        let counts = counts(notation);
        let mut tiles = Vec::new();
        for kind in TileType::all() {
            for _ in 0..counts.get(kind) {
                let next = &mut pool[kind.index()];
                tiles.push(
                    kind.with_copy(*next)
                        .expect("at most four copies in fixture"),
                );
                *next += 1;
            }
        }
        tiles
    }

    pub(in crate::algorithm) fn fixture(
        before: &str,
        win: &str,
        calls: &[&str],
    ) -> (Hand, Melds, Tile) {
        let mut pool = [0u8; 34];
        let hand = Hand::new(take(&mut pool, before)).expect("valid hand");
        let winning = take(&mut pool, win);
        let [winning_tile] = winning.as_slice() else {
            panic!("expected one winning tile")
        };

        let mut groups = Vec::new();
        let from = Seat::WEST;
        for call in calls {
            let (kind, notation) = call.split_at(1);
            let tiles = take(&mut pool, notation);
            let meld = match (kind, tiles.as_slice()) {
                ("c", &[a, b, called]) => Meld::Chi {
                    tiles: [a, b],
                    called,
                    from,
                },
                ("p", &[a, b, called]) => Meld::Pon {
                    tiles: [a, b],
                    called,
                    from,
                },
                ("a", &[a, b, c, d]) => Meld::Ankan {
                    tiles: [a, b, c, d],
                },
                ("m", &[a, b, c, called]) => Meld::Minkan {
                    tiles: [a, b, c],
                    called,
                    from,
                },
                ("k", &[a, b, called, added]) => Meld::Kakan {
                    tiles: [a, b],
                    called,
                    from,
                    added,
                },
                _ => panic!("invalid test meld {call}"),
            };
            groups.push(meld);
        }
        let melds = serde_json::from_value(serde_json::json!(groups)).expect("validated meld list");
        (hand, melds, *winning_tile)
    }

    fn evaluate(
        before: &str,
        win: &str,
        calls: &[&str],
        ctx: &AgariContext,
        rules: &AgariRules,
    ) -> Result<AgariInfo, AgariError> {
        let (hand, melds, tile) = fixture(before, win, calls);
        let detailed = agari_info(&hand, &melds, tile, ctx, rules);
        assert_eq!(
            agari_base_points(&hand, &melds, tile, ctx, rules),
            detailed
                .as_ref()
                .map(AgariInfo::base_points)
                .map_err(Clone::clone),
            "{before} + {win}, {calls:?}, {ctx:?}"
        );
        let expected = match &detailed {
            Ok(_) => Ok(true),
            Err(AgariError::InvalidInput(e)) => Err(e.clone()),
            Err(_) => Ok(false),
        };
        assert_eq!(can_agari(&hand, &melds, tile, ctx, rules), expected);
        detailed
    }

    fn yaku_han(info: &AgariInfo, target: Yaku) -> Option<u8> {
        match &info.han {
            HanResult::Regular { yaku, .. } => yaku
                .iter()
                .find(|item| item.yaku == target)
                .map(|item| item.han),
            HanResult::Yakuman { .. } => None,
        }
    }

    fn yakuman_value(info: &AgariInfo, target: Yakuman) -> Option<u8> {
        match &info.han {
            HanResult::Yakuman { items } => items
                .iter()
                .find(|item| item.yakuman == target)
                .map(|item| item.multiplier),
            HanResult::Regular { .. } => None,
        }
    }

    fn fu_item(info: &AgariInfo, reason: FuReason) -> Option<u16> {
        match &info.fu {
            FuResult::Calculated { items, .. } => items
                .iter()
                .find(|item| item.reason == reason)
                .map(|item| item.fu),
            _ => None,
        }
    }

    #[test]
    fn pinfu_tsumo_and_open_no_fu_hands() {
        let rules = rules();
        let mut ctx = context(AgariMethod::Tsumo);
        let closed = evaluate("234s45m456p678s22p", "6m", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&closed, Yaku::Pinfu), Some(1));
        assert_eq!(yaku_han(&closed, Yaku::MenzenTsumo), Some(1));
        assert_eq!(
            closed.fu,
            FuResult::Fixed {
                reason: FixedFuReason::PinfuTsumo,
                fu: 20
            }
        );

        let open = evaluate("45m456p678s22p", "6m", &["c234s"], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&open, Yaku::Pinfu), None);
        assert_eq!(yaku_han(&open, Yaku::MenzenTsumo), None);
        assert_eq!(fu_item(&open, FuReason::Tsumo), Some(2));
        assert!(matches!(
            open.fu,
            FuResult::Calculated {
                raw: 22,
                rounded: 30,
                ..
            }
        ));

        ctx.method = AgariMethod::Ron;
        let open = evaluate("45m456p678s22p", "6m", &["c234s"], &ctx, &rules).unwrap();
        assert_eq!(fu_item(&open, FuReason::MinimumRon), Some(10));
        assert_eq!(open.fu.scoring_fu(), Some(30));

        let mut no_open_tanyao = rules;
        no_open_tanyao.open_tanyao = false;
        assert_eq!(
            evaluate("45m456p678s22p", "6m", &["c234s"], &ctx, &no_open_tanyao),
            Err(AgariError::NoYaku)
        );
    }

    #[test]
    fn double_wind_pair_and_double_wind_triplet() {
        let mut rules = rules();
        let mut ctx = context(AgariMethod::Ron);
        ctx.seat_wind = TileType::EAST;
        ctx.riichi = AgariRiichi::Normal { ippatsu: false };
        for (mode, expected) in [(PairFu::Two, 2), (PairFu::Four, 4)] {
            rules.double_wind_pair_fu = mode;
            let info = evaluate("123m456m789p23s11z", "4s", &[], &ctx, &rules).unwrap();
            assert_eq!(
                fu_item(
                    &info,
                    FuReason::ValuePair {
                        tile_type: TileType::EAST,
                        round_wind: true,
                        seat_wind: true,
                    }
                ),
                Some(expected)
            );
            assert_eq!(yaku_han(&info, Yaku::Pinfu), None);
        }
        let info = evaluate("111z123m456p789s2p", "2p", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::RoundWind), Some(1));
        assert_eq!(yaku_han(&info, Yaku::SeatWind), Some(1));
    }

    #[test]
    fn waits_and_ron_completed_triplet_change_fu() {
        let rules = rules();
        let mut ctx = context(AgariMethod::Ron);
        ctx.riichi = AgariRiichi::Normal { ippatsu: false };
        for (before, win, kind) in [
            ("123m456p789s46m22p", "5m", WaitKind::Kanchan),
            ("123m456p789s12m22p", "3m", WaitKind::Penchan),
            ("123m456p789s345m2p", "2p", WaitKind::Tanki),
        ] {
            let info = evaluate(before, win, &[], &ctx, &rules).unwrap();
            assert_eq!(fu_item(&info, FuReason::Wait { kind }), Some(2));
        }

        let info = evaluate("22m333p444s666s77z", "2m", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::Sanankou), Some(2));
        assert_eq!(
            fu_item(
                &info,
                FuReason::Triplet {
                    tile_type: TileType::MAN_2,
                    open: true
                }
            ),
            Some(2)
        );
        assert_eq!(fu_item(&info, FuReason::ClosedRon), Some(10));

        // 同一张三万可放入顺子或刻子。放进顺子能保留三个暗刻。
        ctx.riichi = AgariRiichi::None;
        let info = evaluate("33345m555p777s11z", "3m", &[], &ctx, &rules).unwrap();
        assert_eq!(
            info.candidate.wait_kind(TileType::MAN_3),
            Some(WaitKind::Ryanmen)
        );
        assert_eq!(yaku_han(&info, Yaku::Sanankou), Some(2));
        assert_eq!(
            fu_item(
                &info,
                FuReason::Triplet {
                    tile_type: TileType::MAN_3,
                    open: false
                }
            ),
            Some(4)
        );
    }

    #[test]
    fn open_reductions_for_all_six_yaku() {
        let rules = rules();
        let ctx = context(AgariMethod::Ron);
        let cases = [
            ("123p123s789m5p", "5p", Yaku::SanshokuDoujun, 2),
            ("456789m456p5s", "5s", Yaku::Ittsu, 2),
            ("789p111789s1z", "1z", Yaku::Chanta, 2),
            ("789p111789s9m", "9m", Yaku::Junchan, 3),
            ("456789m111z2z", "2z", Yaku::Honitsu, 3),
            ("456789m111m2m", "2m", Yaku::Chinitsu, 6),
        ];
        for (rest, win, target, closed_han) in cases {
            let closed = evaluate(&format!("123m{rest}"), win, &[], &ctx, &rules).unwrap();
            let open = evaluate(rest, win, &["c123m"], &ctx, &rules).unwrap();
            assert_eq!(yaku_han(&closed, target), Some(closed_han), "{target:?}");
            assert_eq!(yaku_han(&open, target), Some(closed_han - 1), "{target:?}");
            if target == Yaku::Chinitsu {
                assert_eq!(yaku_han(&open, Yaku::Honitsu), None);
            }
            if target == Yaku::Junchan {
                assert_eq!(yaku_han(&open, Yaku::Chanta), None);
            }
        }
    }

    #[test]
    fn ordinary_yaku_and_shape_exclusions() {
        let ctx = context(AgariMethod::Ron);
        let rules = rules();
        let info = evaluate("112233m345p67s22p", "8s", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::Iipeikou), Some(1));

        let info = evaluate("112233m445566p7s", "7s", &[], &ctx, &rules).unwrap();
        assert!(matches!(info.candidate.shape, AgariShape::Standard { .. }));
        assert_eq!(yaku_han(&info, Yaku::Ryanpeikou), Some(3));
        assert_eq!(yaku_han(&info, Yaku::Iipeikou), None);
        assert_eq!(yaku_han(&info, Yaku::Chiitoitsu), None);

        let info = evaluate("11m44m22p55p33s66s7z", "7z", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::Chiitoitsu), Some(2));
        assert_eq!(
            info.fu,
            FuResult::Fixed {
                reason: FixedFuReason::Chiitoitsu,
                fu: 25
            }
        );

        let info = evaluate("222m222p222s345m4z", "4z", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::SanshokuDoukou), Some(2));

        let info = evaluate("55566677z123m45s", "6s", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::Haku), Some(1));
        assert_eq!(yaku_han(&info, Yaku::Hatsu), Some(1));
        assert_eq!(yaku_han(&info, Yaku::Shousangen), Some(2));

        let info = evaluate("111m999p777z1z", "1z", &["p999s"], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::Chun), Some(1));
        assert_eq!(yaku_han(&info, Yaku::Toitoi), Some(2));
        assert_eq!(yaku_han(&info, Yaku::Honroutou), Some(2));
        assert_eq!(yaku_han(&info, Yaku::Chanta), None);
        assert_eq!(yaku_han(&info, Yaku::Junchan), None);
    }

    #[test]
    fn situational_yaku_riichi_and_kan_fu() {
        let mut rules = rules();
        rules.ippatsu = true;
        let before = "123m456p789s46m22p";
        let mut ctx = context(AgariMethod::Ron);
        ctx.riichi = AgariRiichi::Double { ippatsu: true };
        let info = evaluate(before, "5m", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::DoubleRiichi), Some(2));
        assert_eq!(yaku_han(&info, Yaku::Riichi), None);
        assert_eq!(yaku_han(&info, Yaku::Ippatsu), Some(1));

        rules.ippatsu = false;
        ctx.riichi = AgariRiichi::Normal { ippatsu: true };
        let info = evaluate(before, "5m", &[], &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::Riichi), Some(1));
        assert_eq!(yaku_han(&info, Yaku::Ippatsu), None);

        ctx.riichi = AgariRiichi::None;
        for (method, yaku) in [
            (AgariMethod::Haitei, Yaku::Haitei),
            (AgariMethod::Houtei, Yaku::Houtei),
            (AgariMethod::RobKakan, Yaku::Chankan),
        ] {
            ctx.method = method;
            let info = evaluate(before, "5m", &[], &ctx, &rules).unwrap();
            assert_eq!(yaku_han(&info, yaku), Some(1));
        }

        ctx.method = AgariMethod::Rinshan;
        let info = evaluate(
            "123m2z",
            "2z",
            &["a1111p", "m3333s", "k5555z"],
            &ctx,
            &rules,
        )
        .unwrap();
        assert_eq!(yaku_han(&info, Yaku::RinshanKaihou), Some(1));
        assert_eq!(yaku_han(&info, Yaku::Sankantsu), Some(2));
        for (tile_type, open, fu) in [
            (TileType::PIN_1, false, 32),
            (TileType::SOU_3, true, 8),
            (TileType::HAKU, true, 16),
        ] {
            assert_eq!(fu_item(&info, FuReason::Kan { tile_type, open }), Some(fu));
        }
    }

    #[test]
    fn all_four_tiles_of_a_kan_and_the_winning_tile_count_for_dora() {
        let mut rules = rules();
        rules.aka_dora = AkaDora::STANDARD_FOUR_PLAYER;
        let mut ctx = context(AgariMethod::Ron);
        ctx.dora_indicators = vec![
            TileType::CHUN.with_copy(0).unwrap(),
            TileType::SOU_6.with_copy(3).unwrap(),
        ];
        let info = evaluate("123m789p22s56s", "7s", &["m5555z"], &ctx, &rules).unwrap();
        let HanResult::Regular { dora, .. } = info.han else {
            panic!("expected regular result")
        };
        assert_eq!(
            dora,
            DoraHan {
                omote: 5,
                aka: 1,
                ura: 0,
                kita: 0
            }
        );

        // 赤五作为和牌张且有宝牌，仍须先有普通役。
        assert_eq!(
            evaluate("123m456p789s46m22p", "5m", &[], &ctx, &rules),
            Err(AgariError::NoYaku)
        );
    }

    #[test]
    fn high_point_choice_depends_on_the_winning_tile_placement() {
        let rules = rules();
        let ctx = context(AgariMethod::Ron);
        let info = evaluate("123456789m4456p", "4p", &[], &ctx, &rules).unwrap();
        assert_eq!(
            info.candidate.wait_kind(TileType::PIN_4),
            Some(WaitKind::Ryanmen)
        );
        assert_eq!(yaku_han(&info, Yaku::Pinfu), Some(1));

        let four = evaluate("333444m4456p", "4p", &["p222m"], &ctx, &rules).unwrap();
        let seven = evaluate("333444m4456p", "7p", &["p222m"], &ctx, &rules).unwrap();
        assert_eq!(
            four.candidate.wait_kind(TileType::PIN_4),
            Some(WaitKind::Tanki)
        );
        assert_eq!(
            seven.candidate.wait_kind(TileType::PIN_7),
            Some(WaitKind::Ryanmen)
        );
        assert_eq!((four.base_points(), seven.base_points()), (320, 240));
    }

    #[test]
    fn first_draw_yakuman_require_consistent_first_turn_facts() {
        let rules = rules();
        let mut ctx = context(AgariMethod::FirstTsumo);
        for (seat_wind, yakuman) in [
            (TileType::EAST, Yakuman::Tenhou),
            (TileType::WEST, Yakuman::Chiihou),
        ] {
            ctx.seat_wind = seat_wind;
            let info = evaluate("123m456m789p123s2z", "2z", &[], &ctx, &rules).unwrap();
            assert_eq!(yakuman_value(&info, yakuman), Some(1));
            assert_eq!(info.fu, FuResult::NotApplicable);
        }
        assert_eq!(
            evaluate("456m789p123s2z", "2z", &["a1111m"], &ctx, &rules),
            Err(AgariError::ForbiddenMethod(AgariMethod::FirstTsumo))
        );
        ctx.riichi = AgariRiichi::Normal { ippatsu: true };
        assert_eq!(
            evaluate("123m456m789p123s2z", "2z", &[], &ctx, &rules),
            Err(AgariError::ForbiddenMethod(AgariMethod::FirstTsumo))
        );
    }

    #[test]
    fn tenhou_can_choose_the_highest_scoring_starting_tile() {
        let mut rules = rules();
        let mut ctx = context(AgariMethod::FirstTsumo);
        for (before, win, scoring_tile, normal, special) in [
            (
                "11999p999s33777z",
                "1p",
                TileType::WEST,
                Yakuman::Suuankou { tanki: false },
                Yakuman::Suuankou { tanki: true },
            ),
            (
                "119m19p19s123456z",
                "7z",
                TileType::MAN_1,
                Yakuman::Kokushi {
                    juusanmen_machi: false,
                },
                Yakuman::Kokushi {
                    juusanmen_machi: true,
                },
            ),
            (
                "1112234678999m",
                "5m",
                TileType::MAN_2,
                Yakuman::Chuuren {
                    kyuumen_machi: false,
                },
                Yakuman::Chuuren {
                    kyuumen_machi: true,
                },
            ),
        ] {
            ctx.seat_wind = TileType::EAST;
            rules.dealer_opening = DealerOpening::ActualDraw;
            let actual = evaluate(before, win, &[], &ctx, &rules).unwrap();
            assert_eq!(actual.scoring_tile, None);
            assert_eq!(actual.base_points(), 16_000);
            assert_eq!(yakuman_value(&actual, normal), Some(1));

            rules.dealer_opening = DealerOpening::FourteenTiles;
            let highest = evaluate(before, win, &[], &ctx, &rules).unwrap();
            assert_eq!(highest.scoring_tile, Some(scoring_tile));
            assert_eq!(highest.base_points(), 24_000);
            assert_eq!(yakuman_value(&highest, Yakuman::Tenhou), Some(1));
            assert_eq!(yakuman_value(&highest, special), Some(2));

            ctx.seat_wind = TileType::SOUTH;
            let chiihou = evaluate(before, win, &[], &ctx, &rules).unwrap();
            assert_eq!(chiihou.scoring_tile, None);
            assert_eq!(chiihou.base_points(), 16_000);
            assert_eq!(yakuman_value(&chiihou, Yakuman::Chiihou), Some(1));
            assert_eq!(yakuman_value(&chiihou, normal), Some(1));
        }

        ctx.seat_wind = TileType::EAST;
        rules.double_yakuman.suuankou_tanki = false;
        let first = evaluate("11999p999s33777z", "1p", &[], &ctx, &rules).unwrap();
        let tied = evaluate("111999p999s3777z", "3z", &[], &ctx, &rules).unwrap();
        assert_eq!(first.scoring_tile, None);
        assert_eq!(tied.scoring_tile, Some(TileType::PIN_1));
        assert_eq!(tied.base_points(), 16_000);
        assert_eq!(tied.candidate, first.candidate);

        rules.double_yakuman.suuankou_tanki = true;
        rules.stack_yakuman = false;
        let unstacked = evaluate("11999p999s33777z", "1p", &[], &ctx, &rules).unwrap();
        assert_eq!(unstacked.scoring_tile, Some(TileType::WEST));
        assert_eq!(unstacked.base_points(), 16_000);
        assert_eq!(yakuman_value(&unstacked, Yakuman::Tenhou), None);
        assert_eq!(
            yakuman_value(&unstacked, Yakuman::Suuankou { tanki: true }),
            Some(2)
        );
    }

    #[test]
    fn kokushi_and_rob_ankan_gate() {
        let mut rules = rules();
        let ctx = context(AgariMethod::RobAnkan);
        rules.kokushi_rob_ankan = false;
        assert_eq!(
            evaluate("119m19p19s123456z", "7z", &[], &ctx, &rules),
            Err(AgariError::ForbiddenMethod(AgariMethod::RobAnkan))
        );
        rules.kokushi_rob_ankan = true;
        for enabled in [false, true] {
            rules.double_yakuman.kokushi_juusanmen_machi = enabled;
            let ron = context(AgariMethod::Ron);
            let info = evaluate("19m19p19s1234567z", "1m", &[], &ron, &rules).unwrap();
            assert_eq!(
                yakuman_value(
                    &info,
                    Yakuman::Kokushi {
                        juusanmen_machi: true
                    }
                ),
                Some(if enabled { 2 } else { 1 })
            );
            let info = evaluate("119m19p19s123456z", "7z", &[], &ctx, &rules).unwrap();
            assert_eq!(
                yakuman_value(
                    &info,
                    Yakuman::Kokushi {
                        juusanmen_machi: false
                    }
                ),
                Some(1)
            );
        }
        assert_eq!(
            evaluate("123m456p789s46m22p", "5m", &[], &ctx, &rules),
            Err(AgariError::ForbiddenMethod(AgariMethod::RobAnkan))
        );
    }

    #[test]
    fn four_concealed_triplets_and_nine_gates_special_waits() {
        let mut rules = rules();
        for enabled in [false, true] {
            rules.double_yakuman.suuankou_tanki = enabled;
            rules.double_yakuman.chuuren_kyuumen_machi = enabled;
            let multiplier = if enabled { 2 } else { 1 };
            let ron = context(AgariMethod::Ron);
            let tsumo = context(AgariMethod::Tsumo);
            let info = evaluate("222m333p444s666s7z", "7z", &[], &ron, &rules).unwrap();
            assert_eq!(
                yakuman_value(&info, Yakuman::Suuankou { tanki: true }),
                Some(multiplier)
            );
            let info = evaluate("22m333p444s666s77z", "2m", &[], &tsumo, &rules).unwrap();
            assert_eq!(
                yakuman_value(&info, Yakuman::Suuankou { tanki: false }),
                Some(1)
            );

            let info = evaluate("1112345678999m", "5m", &[], &ron, &rules).unwrap();
            assert_eq!(
                yakuman_value(
                    &info,
                    Yakuman::Chuuren {
                        kyuumen_machi: true
                    }
                ),
                Some(multiplier)
            );
            let info = evaluate("1112234678999m", "5m", &[], &ron, &rules).unwrap();
            assert_eq!(
                yakuman_value(
                    &info,
                    Yakuman::Chuuren {
                        kyuumen_machi: false
                    }
                ),
                Some(1)
            );
        }
    }

    #[test]
    fn natural_tile_and_group_yakuman() {
        let mut rules = rules();
        rules.ryuuiisou_requires_hatsu = false;
        let ctx = context(AgariMethod::Ron);
        for (before, win, target) in [
            ("555666777z123m5p", "5p", Yakuman::Daisangen),
            ("11122233344z56p", "7p", Yakuman::Shousuushii),
            ("1122334455667z", "7z", Yakuman::Tsuuiisou),
            ("111999m111p999s1s", "1s", Yakuman::Chinroutou),
            ("2223334446668s", "8s", Yakuman::Ryuuiisou),
        ] {
            let info = evaluate(before, win, &[], &ctx, &rules).unwrap();
            assert_eq!(yakuman_value(&info, target), Some(1), "{target:?}");
        }

        rules.ryuuiisou_requires_hatsu = true;
        let info = evaluate("2223334446668s", "8s", &[], &ctx, &rules).unwrap();
        assert_eq!(yakuman_value(&info, Yakuman::Ryuuiisou), None);
        let info = evaluate("222333444666s6z", "6z", &[], &ctx, &rules).unwrap();
        assert_eq!(yakuman_value(&info, Yakuman::Ryuuiisou), Some(1));

        let info = evaluate(
            "7z",
            "7z",
            &["m1111m", "m2222p", "a3333s", "k4444z"],
            &ctx,
            &rules,
        )
        .unwrap();
        assert_eq!(yakuman_value(&info, Yakuman::Suukantsu), Some(1));
    }

    #[test]
    fn big_four_winds_stacking_and_fixed_single_item_ties() {
        let mut rules = rules();
        let ctx = context(AgariMethod::Ron);
        // 第四组风刻已经副露，剩下的复合为大四喜、字一色。
        for double in [false, true] {
            rules.double_yakuman.daisuushii = double;
            rules.stack_yakuman = true;
            let stacked = evaluate("111222333z5z", "5z", &["p444z"], &ctx, &rules).unwrap();
            let multiplier = if double { 2 } else { 1 };
            assert_eq!(
                yakuman_value(&stacked, Yakuman::Daisuushii),
                Some(multiplier)
            );
            assert_eq!(yakuman_value(&stacked, Yakuman::Tsuuiisou), Some(1));
            assert_eq!(stacked.base_points(), 8000 * (u32::from(multiplier) + 1));

            rules.stack_yakuman = false;
            let single = evaluate("111222333z5z", "5z", &["p444z"], &ctx, &rules).unwrap();
            assert_eq!(
                single.han,
                HanResult::Yakuman {
                    items: vec![YakumanItem {
                        yakuman: Yakuman::Daisuushii,
                        multiplier
                    }],
                }
            );
        }

        // 较后加入的双倍役满可以压过较早加入的单倍天和。
        rules.double_yakuman.chuuren_kyuumen_machi = true;
        let mut first = context(AgariMethod::FirstTsumo);
        first.seat_wind = TileType::EAST;
        let info = evaluate("1112345678999m", "5m", &[], &first, &rules).unwrap();
        assert_eq!(
            yakuman_value(
                &info,
                Yakuman::Chuuren {
                    kyuumen_machi: true
                }
            ),
            Some(2)
        );
        assert_eq!(yakuman_value(&info, Yakuman::Tenhou), None);
    }

    #[test]
    fn renhou_is_an_independent_mangan_candidate() {
        let mut rules = rules();
        let mut ctx = context(AgariMethod::FirstRon);
        ctx.dora_indicators
            .push(TileType::MAN_4.with_copy(3).unwrap());
        rules.aka_dora = AkaDora::STANDARD_FOUR_PLAYER;
        rules.renhou_mangan = false;
        let bare = "123m456p789s46m22p";
        assert_eq!(
            evaluate(bare, "5m", &[], &ctx, &rules),
            Err(AgariError::NoYaku)
        );

        rules.renhou_mangan = true;
        let info = evaluate(bare, "5m", &[], &ctx, &rules).unwrap();
        assert_eq!(info.base_points(), 2000);
        assert_eq!(info.fu, FuResult::NotApplicable);
        assert_eq!(
            info.han,
            HanResult::Regular {
                yaku: vec![YakuItem {
                    yaku: Yaku::Renhou,
                    han: 5
                }],
                dora: DoraHan::default(),
            }
        );

        let higher = evaluate("1122334455667m", "7m", &[], &ctx, &rules).unwrap();
        assert!(higher.base_points() > 2000);
        assert_eq!(yaku_han(&higher, Yaku::Renhou), None);

        let natural = evaluate("19m19p19s1234567z", "1m", &[], &ctx, &rules).unwrap();
        assert!(matches!(natural.han, HanResult::Yakuman { .. }));

        ctx.seat_wind = TileType::EAST;
        assert_eq!(
            evaluate(bare, "5m", &[], &ctx, &rules),
            Err(AgariError::ForbiddenMethod(ctx.method))
        );
    }

    #[test]
    fn high_point_ties_use_natural_then_han_then_fu_then_canonical_order() {
        let mut rules = rules();
        rules.kiriage_mangan = false;
        rules.kazoe_limit = crate::rules::KazoeLimit::Yakuman;
        let candidates = decompose_hand(&counts("123456789m4456p"), TileType::PIN_4);
        assert!(candidates.len() >= 2);

        // 单测直接构造计价输入，使平手次序独立于某副实牌能否恰好同时产生这两个翻符组合。
        let regular = |han: u8| HanResult::Regular {
            yaku: vec![YakuItem {
                yaku: Yaku::Riichi,
                han: 1,
            }],
            dora: DoraHan {
                omote: han - 1,
                aka: 0,
                ura: 0,
                kita: 0,
            },
        };
        let fu = |value| FuResult::Calculated {
            items: Vec::new(),
            raw: value,
            rounded: value,
        };

        let mut best = None;
        consider(&mut best, candidates[0].clone(), regular(3), fu(60), &rules);
        consider(&mut best, candidates[1].clone(), regular(4), fu(30), &rules);
        let winner = best.as_ref().unwrap();
        assert_eq!(winner.base_points(), 1920);
        assert_eq!(winner.han.total_han(), Some(4));

        consider(&mut best, candidates[0].clone(), regular(5), fu(30), &rules);
        consider(&mut best, candidates[1].clone(), regular(5), fu(40), &rules);
        assert_eq!(best.as_ref().unwrap().fu.scoring_fu(), Some(40));

        let mut best = None;
        for candidate in candidates.iter().rev() {
            consider(&mut best, candidate.clone(), regular(13), fu(30), &rules);
        }
        assert_eq!(best.as_ref().unwrap().candidate, candidates[0]);
        consider(
            &mut best,
            candidates[1].clone(),
            HanResult::Yakuman {
                items: vec![YakumanItem {
                    yakuman: Yakuman::Daisangen,
                    multiplier: 1,
                }],
            },
            FuResult::NotApplicable,
            &rules,
        );
        assert!(matches!(best.unwrap().han, HanResult::Yakuman { .. }));
    }

    #[test]
    fn invalid_input_incomplete_no_yaku_and_forbidden_method_are_distinct() {
        let rules = rules();
        let mut ctx = context(AgariMethod::Ron);
        let (hand, melds, win) = fixture("123m456p789s46m22p", "5m", &[]);
        let duplicate = hand.tiles()[0];
        assert_eq!(
            agari_info(&hand, &melds, duplicate, &ctx, &rules),
            Err(AgariError::InvalidInput(AgariInputError::DuplicateTile(
                duplicate
            )))
        );
        assert_eq!(
            agari_info(&hand, &melds, win, &ctx, &rules),
            Err(AgariError::NoYaku)
        );
        assert_eq!(
            evaluate("123m456p789s46m22p", "7z", &[], &ctx, &rules),
            Err(AgariError::NotComplete)
        );

        let (short, _, _) = fixture("12m", "3m", &[]);
        assert_eq!(
            agari_info(&short, &melds, win, &ctx, &rules),
            Err(AgariError::InvalidInput(AgariInputError::TileCount {
                concealed: 2,
                melds: 0
            }))
        );

        ctx.round_wind = TileType::HAKU;
        assert_eq!(
            agari_info(&hand, &melds, win, &ctx, &rules),
            Err(AgariError::InvalidInput(AgariInputError::RoundWind(
                TileType::HAKU
            )))
        );
        ctx.round_wind = TileType::EAST;
        ctx.seat_wind = TileType::MAN_1;
        assert_eq!(
            agari_info(&hand, &melds, win, &ctx, &rules),
            Err(AgariError::InvalidInput(AgariInputError::SeatWind(
                TileType::MAN_1
            )))
        );

        ctx = context(AgariMethod::Rinshan);
        assert_eq!(
            agari_info(&hand, &melds, win, &ctx, &rules),
            Err(AgariError::ForbiddenMethod(ctx.method))
        );

        ctx = context(AgariMethod::Ron);
        ctx.riichi = AgariRiichi::Normal { ippatsu: false };
        assert_eq!(
            evaluate("45m456p678s22p", "6m", &["c234s"], &ctx, &rules),
            Err(AgariError::InvalidInput(AgariInputError::OpenRiichi))
        );

        let (open_hand, calls, _) = fixture("45m456p678s22p", "6m", &["c234s"]);
        let duplicate = calls.as_slice()[0].started_by();
        ctx.riichi = AgariRiichi::None;
        assert_eq!(
            agari_info(&open_hand, &calls, duplicate, &ctx, &rules),
            Err(AgariError::InvalidInput(AgariInputError::DuplicateTile(
                duplicate
            )))
        );
    }

    #[test]
    fn indicators_share_one_physical_id_space_with_the_winning_tiles() {
        let rules = rules();
        let (hand, melds, win) = fixture("45m456p678s22p", "6m", &["c234s"]);
        let indicator = TileType::MAN_5.with_copy(3).unwrap();
        let other_copy = TileType::MAN_5.with_copy(2).unwrap();

        for (omote, ura, duplicate) in [
            (vec![indicator, indicator], vec![], indicator),
            (vec![], vec![indicator, indicator], indicator),
            (vec![indicator], vec![indicator], indicator),
            (vec![hand.tiles()[0]], vec![], hand.tiles()[0]),
            (
                vec![],
                vec![melds.as_slice()[0].started_by()],
                melds.as_slice()[0].started_by(),
            ),
            (vec![], vec![win], win),
        ] {
            let mut ctx = context(AgariMethod::Ron);
            ctx.dora_indicators = omote;
            ctx.ura_indicators = ura;
            assert_eq!(
                agari_info(&hand, &melds, win, &ctx, &rules),
                Err(AgariError::InvalidInput(AgariInputError::DuplicateTile(
                    duplicate
                )))
            );
        }
        let mut ctx = context(AgariMethod::Ron);
        ctx.dora_indicators = vec![indicator, other_copy];
        let info = agari_info(&hand, &melds, win, &ctx, &rules).unwrap();
        assert!(matches!(
            info.han,
            HanResult::Regular {
                dora: DoraHan { omote: 2, .. },
                ..
            }
        ));
    }

    #[test]
    fn robbed_kan_accounts_for_all_four_copies() {
        let mut rules = rules();
        rules.kokushi_rob_ankan = true;
        for method in [AgariMethod::RobAnkan, AgariMethod::RobKakan] {
            let ctx = context(method);
            assert_eq!(
                evaluate("19m19p19s1234567z", "1m", &[], &ctx, &rules),
                Err(AgariError::InvalidInput(
                    AgariInputError::RobbedKanTileConflict(TileType::MAN_1)
                ))
            );
            assert_eq!(
                evaluate("123m456p46s22p", "5s", &["p555s"], &ctx, &rules),
                Err(AgariError::InvalidInput(
                    AgariInputError::RobbedKanTileConflict(TileType::SOU_5)
                ))
            );

            for ura in [false, true] {
                let mut ctx = context(method);
                let indicator = TileType::CHUN.with_copy(3).unwrap();
                if ura {
                    ctx.ura_indicators.push(indicator);
                } else {
                    ctx.dora_indicators.push(indicator);
                }
                assert_eq!(
                    evaluate("119m19p19s123456z", "7z", &[], &ctx, &rules),
                    Err(AgariError::InvalidInput(
                        AgariInputError::RobbedKanTileConflict(TileType::CHUN)
                    ))
                );
            }
        }
    }

    #[test]
    fn ippatsu_observes_established_kans_and_allows_a_robbed_declaration() {
        let mut rules = rules();
        rules.ippatsu = true;
        let before = "45m456p678s22p";
        let calls = ["a1111p"];
        let mut ctx = context(AgariMethod::Rinshan);
        ctx.riichi = AgariRiichi::Normal { ippatsu: true };
        let invalid = Err(AgariError::InvalidInput(
            AgariInputError::InconsistentIppatsu,
        ));
        assert_eq!(evaluate(before, "6m", &calls, &ctx, &rules), invalid);
        ctx.method = AgariMethod::Ron;
        ctx.riichi = AgariRiichi::Double { ippatsu: true };
        assert_eq!(evaluate(before, "6m", &calls, &ctx, &rules), invalid);
        ctx.riichi = AgariRiichi::Double { ippatsu: false };
        assert!(evaluate(before, "6m", &calls, &ctx, &rules).is_ok());

        ctx.riichi = AgariRiichi::Normal { ippatsu: true };
        ctx.method = AgariMethod::RobKakan;
        let info = evaluate(before, "6m", &calls, &ctx, &rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::Ippatsu), Some(1));
        assert_eq!(yaku_han(&info, Yaku::Chankan), Some(1));
    }

    #[test]
    fn externally_constructed_han_totals_are_exact() {
        let dora: DoraHan =
            serde_json::from_str(r#"{"omote":255,"aka":255,"ura":255,"kita":4}"#).unwrap();
        assert_eq!(dora.total(), 769);
        let han = HanResult::Regular {
            yaku: vec![
                YakuItem {
                    yaku: Yaku::Riichi,
                    han: 255
                };
                257
            ],
            dora,
        };
        assert_eq!(han.total_han(), Some(66_304));
        assert_eq!(HanResult::Yakuman { items: Vec::new() }.total_han(), None);
    }

    #[test]
    fn sanma_kita_dora_rinshan_rob_kita_and_input_validation() {
        let mut sanma_rules = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan).agari;
        sanma_rules.aka_dora = AkaDora::STANDARD_THREE_PLAYER;
        let north2 = TileType::NORTH.with_copy(2).unwrap();
        let north3 = TileType::NORTH.with_copy(3).unwrap();

        // 1) 拔北不影响门清、断幺、清一色、平和；拔北后无杠也能计岭上开花，且西为指示牌时双重计宝牌。
        let mut ctx = AgariContext {
            mode: GameMode::ThreePlayer,
            round_wind: TileType::EAST,
            seat_wind: TileType::WEST,
            method: AgariMethod::Rinshan,
            riichi: AgariRiichi::None,
            kita: vec![north2, north3],
            dora_indicators: vec![TileType::WEST.with_copy(0).unwrap()],
            ura_indicators: Vec::new(),
        };
        let info = evaluate("234567p234678s3p", "3p", &[], &ctx, &sanma_rules).unwrap();
        assert_eq!(yaku_han(&info, Yaku::MenzenTsumo), Some(1));
        assert_eq!(yaku_han(&info, Yaku::RinshanKaihou), Some(1));
        assert_eq!(yaku_han(&info, Yaku::Tanyao), Some(1));
        let HanResult::Regular { dora, .. } = info.han else {
            panic!("expected regular")
        };
        // omote: west->north hits 2 kita; aka: 5p#0 = 1; kita = 2
        assert_eq!(
            dora,
            DoraHan {
                omote: 2,
                aka: 1,
                ura: 0,
                kita: 2
            }
        );

        // 清一色 + 拔北（拔北不计入手牌牌型）。
        let chinitsu = evaluate("2233445678999p", "7p", &[], &ctx, &sanma_rules).unwrap();
        assert_eq!(yaku_han(&chinitsu, Yaku::Chinitsu), Some(6));

        // 2) 抢拔北（RobKita）不计抢杠，保留一发，且允许和家自己持有其他北风副本。
        ctx.method = AgariMethod::RobKita;
        ctx.riichi = AgariRiichi::Normal { ippatsu: true };
        ctx.kita = vec![north3];
        ctx.dora_indicators.clear();
        let robbed = evaluate("111m999m234p567s4z", "4z", &[], &ctx, &sanma_rules).unwrap();
        assert_eq!(yaku_han(&robbed, Yaku::Chankan), None);
        assert_eq!(yaku_han(&robbed, Yaku::Ippatsu), Some(1));
        assert_eq!(yaku_han(&robbed, Yaku::Riichi), Some(1));

        // 3) 校验：三麻禁止 2m..8m、禁止自风北、拔北阻断天和/地和/人和/两立直一发、RobKita 必须和北。
        let mut bad_seat = ctx.clone();
        bad_seat.seat_wind = TileType::NORTH;
        assert_eq!(
            evaluate("111m999m234p567s4z", "4z", &[], &bad_seat, &sanma_rules),
            Err(AgariError::InvalidInput(AgariInputError::SeatWind(
                TileType::NORTH
            )))
        );

        let mut bad_tile = ctx.clone();
        bad_tile.method = AgariMethod::Ron;
        bad_tile.kita.clear();
        assert!(matches!(
            evaluate("123m456p789s234s1z", "1z", &[], &bad_tile, &sanma_rules),
            Err(AgariError::InvalidInput(AgariInputError::TileOutsideMode(
                _
            )))
        ));

        let mut bad_rob = ctx.clone();
        bad_rob.kita.clear();
        assert_eq!(
            evaluate("111m999m234p567s1z", "1z", &[], &bad_rob, &sanma_rules),
            Err(AgariError::InvalidInput(
                AgariInputError::RobbedKitaNotNorth(TileType::EAST)
            ))
        );

        let mut bad_first = ctx.clone();
        bad_first.method = AgariMethod::FirstTsumo;
        bad_first.riichi = AgariRiichi::None;
        assert_eq!(
            evaluate("111m999m234p567s1z", "1z", &[], &bad_first, &sanma_rules),
            Err(AgariError::ForbiddenMethod(AgariMethod::FirstTsumo))
        );

        let mut bad_double = ctx.clone();
        bad_double.method = AgariMethod::Ron;
        bad_double.riichi = AgariRiichi::Double { ippatsu: true };
        assert_eq!(
            evaluate("111m999m234p567s1z", "1z", &[], &bad_double, &sanma_rules),
            Err(AgariError::InvalidInput(
                AgariInputError::InconsistentIppatsu
            ))
        );

        let mut disabled_kita = sanma_rules;
        disabled_kita.kita = false;
        assert_eq!(
            evaluate("111m999m234p567s4z", "4z", &[], &ctx, &disabled_kita),
            Err(AgariError::InvalidInput(AgariInputError::KitaDisabled))
        );
        let mut rob_disabled = ctx.clone();
        rob_disabled.kita.clear();
        assert_eq!(
            evaluate(
                "111m999m234p567s4z",
                "4z",
                &[],
                &rob_disabled,
                &disabled_kita
            ),
            Err(AgariError::ForbiddenMethod(AgariMethod::RobKita))
        );
    }

    #[test]
    fn serde_round_trip_and_strict_fields() {
        let rules = rules();
        let ctx = context(AgariMethod::Ron);
        let info = evaluate("123456789m4456p", "4p", &[], &ctx, &rules).unwrap();
        let value = serde_json::to_value(&info).unwrap();
        assert_eq!(
            serde_json::from_value::<AgariInfo>(value.clone()).unwrap(),
            info
        );
        let mut invalid = value;
        invalid["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<AgariInfo>(invalid).is_err());

        let mut value = serde_json::to_value(&ctx).unwrap();
        value["method"] = serde_json::json!("rob_minkan");
        assert!(serde_json::from_value::<AgariContext>(value).is_err());
        assert!(serde_json::from_value::<AgariRiichi>(
            serde_json::json!({"normal": {"ippatsu": false, "extra": true}})
        )
        .is_err());
    }
}
