use crate::algorithm::{
    can_agari_view, decompose_hand, meld_tiles, ron_agari_view, shanten, wait_mask, AgariCandidate,
    AgariContext, AgariContextView, AgariMethod, AgariShape, AgariTilePlacement, ClosedGroup,
    TileCounts, TileMask,
};
use crate::core::{Action, Discards, GameMode, Hand, KitaTiles, Meld, Melds, Response, Seat, SeatMap, Tile, TileSet, TileType};
use crate::rules::{AkaDora, GameConfig, KanDora, KuikaeBan, RiichiAnkan, RiichiWall, TenpaiTiles, UraDora};

use super::state::*;

fn available_wait(
    counts: &TileCounts, melds: &Melds, kita: &KitaTiles, kind: TileType, policy: TenpaiTiles,
) -> bool {
    if counts.get(kind) >= 4 {
        return false;
    }
    if policy == TenpaiTiles::ConcealedOnly {
        return true;
    }
    let exposed = melds
        .as_slice()
        .iter()
        .flat_map(meld_tiles)
        .chain(kita.as_slice().iter().copied())
        .filter(|t| t.tile_type() == kind)
        .count();
    usize::from(counts.get(kind)) + exposed < 4
}

pub(super) fn retained_waits(
    counts: &TileCounts,
    melds: &Melds,
    kita: &KitaTiles,
    policy: TenpaiTiles,
    tile_set: TileSet,
) -> TileMask {
    if shanten(counts, tile_set) != 0 {
        return TileMask::EMPTY;
    }
    let mut waits = wait_mask(counts);
    if tile_set == TileSet::ThreePlayer {
        for kind in TileType::all().filter(|&k| !tile_set.contains_type(k)) {
            waits.remove(kind);
        }
    }
    if policy == TenpaiTiles::IncludeOwnMelds && !waits.is_empty() {
        let mut held = *counts.as_array();
        for tile in melds
            .as_slice()
            .iter()
            .flat_map(meld_tiles)
            .chain(kita.as_slice().iter().copied())
        {
            let kind = tile.tile_type();
            held[kind.index()] += 1;
            if held[kind.index()] >= 4 {
                waits.remove(kind);
            }
        }
    }
    waits
}

fn counts_tenpai(
    counts: &TileCounts,
    melds: &Melds,
    kita: &KitaTiles,
    policy: TenpaiTiles,
    tile_set: TileSet,
) -> bool {
    match policy {
        TenpaiTiles::ConcealedOnly => shanten(counts, tile_set) == 0,
        TenpaiTiles::IncludeOwnMelds => {
            !retained_waits(counts, melds, kita, policy, tile_set).is_empty()
        }
    }
}

/// Checks tenpai using the mode's tile set against the concealed hand, own melds, and declared kita.
/// Opponents' tiles, discards, dead wall, and remaining live wall are excluded.
pub fn is_tenpai(
    mode: GameMode,
    hand: &Hand,
    melds: &Melds,
    kita: &KitaTiles,
    tenpai_tiles: TenpaiTiles,
) -> bool {
    let tile_set = mode.tile_set();
    hand.len() + 3 * melds.len() == 13
        && hand.tiles().iter().all(|&t| tile_set.contains_tile(t))
        && TileCounts::from_hand(hand)
            .is_some_and(|c| counts_tenpai(&c, melds, kita, tenpai_tiles, tile_set))
}

fn first_turn(round: &RoundView<'_>, seat: Seat) -> bool {
    round.opening_uninterrupted() && round.player(seat).discards.as_slice().is_empty()
}

fn can_declare_kan(round: &RoundView<'_>) -> bool {
    round.kan_count() < 4 && round.wall.live_remaining() > 0 && round.wall.rinshan_remaining() > 0
}

fn can_declare_kita(round: &RoundView<'_>) -> bool {
    round.config.agari.kita
        && round.wall.live_remaining() > 0
        && round.wall.rinshan_remaining() > 0
}

fn tsumo_method(round: &RoundView<'_>, seat: Seat, rinshan: bool) -> AgariMethod {
    draw_method(first_turn(round, seat), round.wall.live_remaining(), rinshan)
}

pub(super) fn draw_method(first_turn: bool, live_remaining: usize, rinshan: bool) -> AgariMethod {
    if rinshan {
        AgariMethod::Rinshan
    } else if first_turn {
        AgariMethod::FirstTsumo
    } else if live_remaining == 0 {
        AgariMethod::Haitei
    } else {
        AgariMethod::Tsumo
    }
}

fn ron_method(round: &RoundView<'_>, seat: Seat, source: &ResponseSource) -> AgariMethod {
    match source {
        ResponseSource::Kan { proposal: KanProposal::Kakan { .. }, .. } => AgariMethod::RobKakan,
        ResponseSource::Kan { proposal: KanProposal::Ankan { .. }, .. } => AgariMethod::RobAnkan,
        ResponseSource::Kita { .. } => AgariMethod::RobKita,
        ResponseSource::Discard { .. } if round.wall.live_remaining() == 0 => AgariMethod::Houtei,
        ResponseSource::Discard { .. } if seat != round.dealer && first_turn(round, seat) => {
            AgariMethod::FirstRon
        }
        ResponseSource::Discard { .. } => AgariMethod::Ron,
    }
}

impl ResponseSource {
    pub fn agari_method(&self, round: &RoundView<'_>, winner: Seat) -> AgariMethod {
        ron_method(round, winner, self)
    }
}

impl ActionTurn {
    pub fn agari_method(&self, round: &RoundView<'_>, seat: Seat) -> Option<AgariMethod> {
        match *self {
            Self::AfterDraw { rinshan, .. } => Some(tsumo_method(round, seat, rinshan)),
            Self::AfterCall { .. } => None,
        }
    }
}

/// Builds an [`AgariContext`] shared by option generation and final settlement.
/// For delayed kan-dora rules, direct rinshan tsumo evaluates with the pending reveal count.
/// Reads the wall without mutating it; actual reveals and [`super::GameChange`] events are emitted by `flow`.
pub fn agari_context(round: &RoundView<'_>, seat: Seat, method: AgariMethod) -> AgariContext {
    with_agari_context(round, seat, method, |ctx| AgariContext {
        mode: ctx.mode,
        round_wind: ctx.round_wind,
        seat_wind: ctx.seat_wind,
        method: ctx.method,
        riichi: ctx.riichi,
        kita: ctx.kita.to_vec(),
        dora_indicators: ctx.dora_indicators.to_vec(),
        ura_indicators: ctx.ura_indicators.to_vec(),
    })
}

fn indicator_prefix(
    buffer: &mut [Tile; 5], count: usize, get: impl FnMut(usize) -> Option<Tile>,
) -> &[Tile] {
    let mut used = 0;
    for tile in (0..count.min(buffer.len())).filter_map(get) {
        buffer[used] = tile;
        used += 1;
    }
    &buffer[..used]
}

fn with_agari_context<T>(
    round: &RoundView<'_>, seat: Seat, method: AgariMethod,
    use_context: impl FnOnce(&AgariContextView<'_>) -> T,
) -> T {
    let config = round.config;
    let mode = config.mode;
    let reveal_on_tsumo = method == AgariMethod::Rinshan
        && matches!(config.play.kan_dora, KanDora::DelayedOpen { reveal_on_tsumo: true, .. });
    let count = if reveal_on_tsumo {
        1 + round.kan_count()
    } else {
        usize::from(round.revealed_indicator_count)
    };
    let player = round.player(seat);
    let riichi = player.riichi;
    let ura_count = match (riichi.is_active(), config.agari.ura_dora) {
        (false, _) | (_, UraDora::Disabled) => 0,
        (true, UraDora::FirstIndicator) => count.min(1),
        (true, UraDora::AllRevealed) => count,
    };
    let filler = Tile::from_id(0).expect("valid tile");
    let mut omote = [filler; 5];
    let mut ura = [filler; 5];
    use_context(&AgariContextView {
        mode,
        round_wind: round.round_wind,
        seat_wind: seat.seat_wind_in(round.dealer, mode),
        method,
        riichi: riichi.into(),
        kita: player.kita.as_slice(),
        dora_indicators: indicator_prefix(&mut omote, count, |i| round.wall.dora_indicator(i)),
        ura_indicators: indicator_prefix(&mut ura, ura_count, |i| round.wall.ura_indicator(i)),
    })
}

fn may_agari(round: &RoundView<'_>, seat: Seat, tile: Tile, method: AgariMethod) -> bool {
    let player = round.player(seat);
    with_agari_context(round, seat, method, |ctx| {
        can_agari_view(&player.hand, &player.melds, tile, ctx, &round.config.agari).unwrap_or(false)
    })
}

/// Removes a candidate concealed triplet from canonical decompositions prior to ankan.
/// Any decomposition whose winning tile falls inside that triplet cannot be preserved.
fn remove_fixed_triplet(candidate: &AgariCandidate, kind: TileType) -> Option<AgariCandidate> {
    let AgariShape::Standard { pair, groups } = &candidate.shape else { return None };
    let index = groups.iter().position(|g| *g == ClosedGroup::Triplet(kind))?;
    let placement = match candidate.placement {
        AgariTilePlacement::Pair => AgariTilePlacement::Pair,
        AgariTilePlacement::Group(i) if i == index => return None,
        AgariTilePlacement::Group(i) => AgariTilePlacement::Group(if i > index { i - 1 } else { i }),
        AgariTilePlacement::KokushiMissingTile => return None,
    };
    let mut remaining = groups.clone();
    remaining.remove(index);
    Some(AgariCandidate {
        shape: AgariShape::Standard { pair: *pair, groups: remaining },
        placement,
    })
}

fn same_shapes(
    before: &TileCounts, after: &TileCounts, kind: TileType, win: TileType,
    preserves_patterns: impl Fn(&AgariCandidate) -> bool,
) -> bool {
    let original = decompose_hand(before, win);
    let remaining = decompose_hand(after, win);
    if original.len() != remaining.len() {
        return false;
    }
    // 对固定的 kind，移去同一暗刻及重编号是单射。两集合等长时逐项包含就足够。
    original.iter().all(|candidate| {
        remove_fixed_triplet(candidate, kind).is_some_and(|c| remaining.contains(&c))
            && preserves_patterns(candidate)
    })
}

fn riichi_ankan_allowed(round: &RoundView<'_>, seat: Seat, drawn: Tile, kind: TileType) -> bool {
    let player = round.player(seat);
    let policy = round.config.play.riichi.ankan;
    let tenpai_tiles = round.config.play.tenpai_tiles;
    if policy == RiichiAnkan::Disabled || drawn.tile_type() != kind {
        return false;
    }
    let Some(before) = TileCounts::from_hand(&player.hand) else { return false };
    if before.get(kind) != 3 {
        return false;
    }
    let mut after = before;
    for _ in 0..3 {
        after.remove(kind).expect("three concealed copies");
    }

    let tile_set = round.mode().tile_set();
    let old_waits = retained_waits(&before, &player.melds, &player.kita, tenpai_tiles, tile_set);
    let mut new_waits = retained_waits(&after, &player.melds, &player.kita, tenpai_tiles, tile_set);
    if tenpai_tiles == TenpaiTiles::IncludeOwnMelds {
        new_waits.remove(kind);
    }
    if old_waits.is_empty() || old_waits != new_waits { return false; }
    if policy == RiichiAnkan::KeepWaits { return true; }
    let context = (policy == RiichiAnkan::KeepYaku).then(|| AgariContext {
        mode: round.mode(),
        round_wind: round.round_wind,
        seat_wind: seat.seat_wind_in(round.dealer, round.mode()),
        method: AgariMethod::Ron,
        riichi: crate::algorithm::AgariRiichi::None,
        kita: player.kita.as_slice().to_vec(),
        dora_indicators: Vec::new(),
        ura_indicators: Vec::new(),
    });
    old_waits.iter().all(|win| same_shapes(&before, &after, kind, win, |candidate| {
        context.as_ref().is_none_or(|ctx| candidate.retains_ankan_yaku(
            &player.hand, &player.melds, kind, win, ctx, &round.config.agari,
        ))
    }))
}

/// Computes kuikae-forbidden tile types shared by call generation and `AfterCall` phases,
/// returned in ascending tile-type index order.
pub fn forbidden_after_call(policy: KuikaeBan, called: Tile, response: &Response) -> Vec<TileType> {
    if policy == KuikaeBan::Disabled || !matches!(response, Response::Chi { .. } | Response::Pon { .. }) {
        return Vec::new();
    }
    let kind = called.tile_type();
    let mut forbidden = vec![kind];
    if let (KuikaeBan::SameTileAndSuji, Response::Chi { tiles }) = (policy, response) {
        let a = tiles[0].tile_type().ordinal();
        let b = tiles[1].tile_type().ordinal();
        let rank = kind.ordinal();
        let suji = if rank < a.min(b) {
            kind.neighbor(3)
        } else if rank > a.max(b) {
            kind.neighbor(-3)
        } else {
            None
        };
        forbidden.extend(suji);
    }
    forbidden.sort_unstable();
    forbidden
}

fn may_declare_riichi(round: &RoundView<'_>, seat: Seat) -> bool {
    let player = round.player(seat);
    let rules = &round.config.play.riichi;
    if player.riichi.is_active() || player.melds.as_slice().iter().any(Meld::is_open) {
        return false;
    }
    let points = round.points[seat];
    if riichi_balances(points, round.riichi_sticks).is_none()
        || rules.min_points.is_some_and(|min| i64::from(points) < i64::from(min))
    {
        return false;
    }
    let left = round.wall.live_remaining();
    match rules.wall {
        RiichiWall::Any => true,
        RiichiWall::LiveTileRemaining => left >= 1,
        RiichiWall::OwnDrawRemaining => left >= round.mode().player_count(),
    }
}

fn draw_options(round: &RoundView<'_>, seat: Seat, drawn: Tile, rinshan: bool) -> Vec<Action> {
    let player = round.player(seat);
    let riichi = player.riichi.is_active();
    let mut tiles = player.hand.tiles().to_vec();
    tiles.push(drawn);
    tiles.sort_unstable();

    let mut options = if riichi {
        vec![Action::Discard(drawn)]
    } else {
        tiles.iter().copied().map(Action::Discard).collect()
    };
    let Some(mut complete) = TileCounts::from_hand(&player.hand) else { return options };
    if complete.add(drawn.tile_type()).is_none() {
        return options;
    }

    if may_declare_riichi(round, seat) {
        // 同种牌的切后牌理相同；保留每一张可作为宣言牌的实体。
        let mut tenpai_after = [None; 34];
        for &tile in &tiles {
            let kind = tile.tile_type();
            let tenpai = tenpai_after[kind.index()].get_or_insert_with(|| {
                let mut after = complete;
                after.remove(kind).expect("discard is in the hand");
                counts_tenpai(
                    &after,
                    &player.melds,
                    &player.kita,
                    round.config.play.tenpai_tiles,
                    round.mode().tile_set(),
                )
            });
            if *tenpai {
                options.push(Action::Riichi(tile));
            }
        }
    }

    if may_agari(round, seat, drawn, tsumo_method(round, seat, rinshan)) {
        options.push(Action::Tsumo);
    }
    if can_declare_kan(round) {
        for kind in round.mode().tile_set().tile_types().filter(|&t| complete.get(t) == 4) {
            if !riichi || riichi_ankan_allowed(round, seat, drawn, kind) {
                options.push(Action::Ankan(kind));
            }
        }
        if !riichi {
            for (meld_index, meld) in player.melds.as_slice().iter().enumerate() {
                if let Meld::Pon { called, .. } = meld {
                    for &tile in tiles.iter().filter(|tile| tile.tile_type() == called.tile_type()) {
                        options.push(Action::Kakan { tile, meld_index });
                    }
                }
            }
        }
    }
    if can_declare_kita(round) {
        if riichi {
            if drawn.tile_type() == TileType::NORTH {
                options.push(Action::Kita(drawn));
            }
        } else {
            for &tile in tiles.iter().filter(|tile| tile.tile_type() == TileType::NORTH) {
                options.push(Action::Kita(tile));
            }
        }
    }
    if !rinshan && !riichi && round.config.play.abortive_draw.kyuushu_kyuuhai
        && first_turn(round, seat)
        && TileType::all().filter(|&kind| kind.is_terminal_or_honor() && complete.get(kind) > 0).count() >= 9
    {
        options.push(Action::KyuushuKyuuhai);
    }
    options
}

pub fn action_window(
    round: &RoundView<'_>, window_id: WindowId, seat: Seat, turn: &ActionTurn,
) -> ActionWindow {
    let options = match turn {
        ActionTurn::AfterDraw { drawn_tile, rinshan, .. } => draw_options(round, seat, *drawn_tile, *rinshan),
        ActionTurn::AfterCall { forbidden } => round.player(seat).hand.tiles().iter()
            .filter(|tile| !forbidden.contains(&tile.tile_type())).copied().map(Action::Discard).collect(),
    };
    ActionWindow { window_id, seat, options }
}

fn can_discard_after_call(
    hand: &Hand, offered: Tile, response: &Response, policy: KuikaeBan,
) -> bool {
    let spent = match response {
        Response::Chi { tiles } | Response::Pon { tiles } => tiles,
        _ => return false,
    };
    let forbidden = forbidden_after_call(policy, offered, response);
    hand.tiles().iter().any(|tile| !spent.contains(tile) && !forbidden.contains(&tile.tile_type()))
}

fn append_calls(
    options: &mut Vec<Response>, round: &RoundView<'_>, seat: Seat, source: Seat, offered: Tile,
) {
    let mode = round.mode();
    let player = round.player(seat);
    let hand = &player.hand;
    let kind = offered.tile_type();
    let policy = round.config.play.kuikae;
    let same: Vec<_> = hand.tiles().iter().copied().filter(|t| t.tile_type() == kind).collect();

    for (i, &a) in same.iter().enumerate() {
        for &b in &same[i + 1..] {
            let pon = Response::Pon { tiles: [a, b] };
            if can_discard_after_call(hand, offered, &pon, policy) {
                options.push(pon);
            }
        }
    }
    if let [a, b, c] = same.as_slice() {
        if can_declare_kan(round) {
            options.push(Response::Minkan { tiles: [*a, *b, *c] });
        }
    }

    if !mode.allows_chi() || seat != source.next_in(mode) || !kind.is_number() {
        return;
    }
    for (left, right) in [(-2, -1), (-1, 1), (1, 2)] {
        let (Some(a), Some(b)) = (kind.neighbor(left), kind.neighbor(right)) else { continue };
        for &first in hand.tiles().iter().filter(|tile| tile.tile_type() == a) {
            for &second in hand.tiles().iter().filter(|tile| tile.tile_type() == b) {
                let chi = Response::Chi { tiles: [first, second] };
                if can_discard_after_call(hand, offered, &chi, policy) {
                    options.push(chi);
                }
            }
        }
    }
}

/// These discards may still be robbed by ron, while chi/pon/kan calls can no longer redirect play.
fn abort_before_calls(round: &RoundView<'_>, source: &ResponseSource, offered: Tile) -> bool {
    let rules = &round.config.play.abortive_draw;
    if rules.four_wind_discards && offered.tile_type().suit() == crate::core::Suit::Wind
        && round.opening_uninterrupted()
        && round.players.values().all(|p| {
            matches!(p.discards.as_slice(), [d] if d.tile.tile_type() == offered.tile_type())
        })
    {
        return true;
    }
    if rules.four_kans && matches!(source, ResponseSource::Discard {
        origin: DiscardOrigin::AfterDraw { rinshan: true }, ..
    }) && round.kan_count() == 4 {
        return round.players.values().filter(|p| p.melds.as_slice().iter().any(Meld::is_kan)).count() > 1;
    }
    false
}

fn response_facts(
    round: &RoundView<'_>, seat: Seat, source: &ResponseSource, offered: Tile,
) -> ResponseFacts {
    let rob_ankan = matches!(source, ResponseSource::Kan { proposal: KanProposal::Ankan { .. }, .. });
    if rob_ankan && !round.config.agari.kokushi_rob_ankan {
        return ResponseFacts::default();
    }
    let player = round.player(seat);
    let Some(counts) = TileCounts::from_hand(&player.hand) else { return ResponseFacts::default() };
    let kind = offered.tile_type();
    if player.hand.len() + 3 * player.melds.len() != 13
        || !available_wait(&counts, &player.melds, &player.kita, kind, round.config.play.tenpai_tiles)
    {
        return ResponseFacts::default();
    }
    with_agari_context(round, seat, ron_method(round, seat, source), |ctx| {
        let (matches_wait, could_ron) = ron_agari_view(
            &player.hand, &player.melds, &counts, offered, ctx, &round.config.agari,
            player.furiten.is_furiten(),
        );
        ResponseFacts { matches_wait, could_ron }
    })
}

/// Returns `None` if the discard reference cannot be located in this round.
/// Seats without an open slot still retain their window facts for furiten tracking.
pub fn response_window(
    round: &RoundView<'_>, window_id: WindowId, source: &ResponseSource,
) -> Option<ResponseWindow> {
    let offered = source.offered_tile(round)?;
    let source_seat = source.seat();
    let mode = round.mode();
    let calls_allowed = matches!(source, ResponseSource::Discard { .. })
        && round.wall.live_remaining() > 0
        && !abort_before_calls(round, source, offered);

    let mut facts = SeatMap::filled(mode, ResponseFacts::default());
    let mut slots = SeatMap::from_fn(mode, |_| ResponseSlot::Ineligible);
    for &seat in mode.seats() {
        if seat == source_seat {
            continue;
        }
        facts[seat] = response_facts(round, seat, source, offered);
        let mut options = Vec::new();
        if facts[seat].could_ron {
            options.push(Response::Ron);
        }
        if calls_allowed && !round.player(seat).riichi.is_active() {
            append_calls(&mut options, round, seat, source_seat, offered);
        }
        if !options.is_empty() {
            options.push(Response::Pass);
            slots[seat] = ResponseSlot::Pending { options };
        }
    }
    Some(ResponseWindow { window_id, slots, facts })
}

/// Public table facts needed for wall-less legality checks (shared by [`EventTracker`] and [`Engine`]).
pub(super) struct LegalityTable<'a> {
    pub config: &'a GameConfig,
    pub points: &'a SeatMap<i32>,
    pub riichi_sticks: RiichiSticks,
    pub round_wind: TileType,
    pub dealer: Seat,
    pub live_remaining: usize,
    pub rinshan_remaining: usize,
    pub kan_count: usize,
    pub opening_uninterrupted: bool,
    pub dora_indicators: &'a [Tile],
}

pub(super) struct SeatHandView<'a> {
    pub hand: &'a Hand,
    pub melds: &'a Melds,
    pub discards: &'a Discards,
    pub kita: &'a KitaTiles,
    pub riichi: RiichiState,
    pub furiten: FuritenState,
}

pub(super) fn legal_draw_actions(
    table: &LegalityTable<'_>,
    seat: Seat,
    player: &SeatHandView<'_>,
    drawn: Tile,
    rinshan: bool,
) -> Vec<Action> {
    let mode = table.config.mode;
    let riichi = player.riichi.is_active();
    let mut tiles = player.hand.tiles().to_vec();
    tiles.push(drawn);
    tiles.sort_unstable();

    let mut options = if riichi {
        vec![Action::Discard(drawn)]
    } else {
        tiles.iter().copied().map(Action::Discard).collect()
    };
    let Some(mut complete) = TileCounts::from_hand(player.hand) else { return options };
    if complete.add(drawn.tile_type()).is_none() {
        return options;
    }

    let may_riichi = !riichi
        && !player.melds.as_slice().iter().any(Meld::is_open)
        && riichi_balances(table.points[seat], table.riichi_sticks).is_some()
        && table
            .config
            .play
            .riichi
            .min_points
            .is_none_or(|min| i64::from(table.points[seat]) >= i64::from(min))
        && match table.config.play.riichi.wall {
            RiichiWall::Any => true,
            RiichiWall::LiveTileRemaining => table.live_remaining >= 1,
            RiichiWall::OwnDrawRemaining => table.live_remaining >= mode.player_count(),
        };
    if may_riichi {
        let mut tenpai_after = [None; 34];
        for &tile in &tiles {
            let kind = tile.tile_type();
            let tenpai = tenpai_after[kind.index()].get_or_insert_with(|| {
                let mut after = complete;
                after.remove(kind).expect("discard is in the hand");
                counts_tenpai(
                    &after,
                    player.melds,
                    player.kita,
                    table.config.play.tenpai_tiles,
                    mode.tile_set(),
                )
            });
            if *tenpai {
                options.push(Action::Riichi(tile));
            }
        }
    }

    let first_turn = table.opening_uninterrupted && player.discards.as_slice().is_empty();
    let method = draw_method(first_turn, table.live_remaining, rinshan);
    let ctx = AgariContextView {
        mode,
        round_wind: table.round_wind,
        seat_wind: seat.seat_wind_in(table.dealer, mode),
        method,
        riichi: player.riichi.into(),
        kita: player.kita.as_slice(),
        dora_indicators: table.dora_indicators,
        ura_indicators: &[],
    };
    if can_agari_view(player.hand, player.melds, drawn, &ctx, &table.config.agari).unwrap_or(false)
    {
        options.push(Action::Tsumo);
    }

    let can_kan = table.kan_count < 4 && table.live_remaining > 0 && table.rinshan_remaining > 0;
    if can_kan {
        for kind in mode.tile_set().tile_types().filter(|&t| complete.get(t) == 4) {
            let allowed = !riichi || riichi_ankan_allowed_view(table, seat, player, drawn, kind);
            if allowed {
                options.push(Action::Ankan(kind));
            }
        }
        if !riichi {
            for (meld_index, meld) in player.melds.as_slice().iter().enumerate() {
                if let Meld::Pon { called, .. } = meld {
                    for &tile in tiles.iter().filter(|tile| tile.tile_type() == called.tile_type()) {
                        options.push(Action::Kakan { tile, meld_index });
                    }
                }
            }
        }
    }

    let can_kita =
        table.config.agari.kita && table.live_remaining > 0 && table.rinshan_remaining > 0;
    if can_kita {
        if riichi {
            if drawn.tile_type() == TileType::NORTH {
                options.push(Action::Kita(drawn));
            }
        } else {
            for &tile in tiles.iter().filter(|tile| tile.tile_type() == TileType::NORTH) {
                options.push(Action::Kita(tile));
            }
        }
    }

    if !rinshan
        && !riichi
        && table.config.play.abortive_draw.kyuushu_kyuuhai
        && first_turn
        && TileType::all().filter(|&kind| kind.is_terminal_or_honor() && complete.get(kind) > 0).count()
            >= 9
    {
        options.push(Action::KyuushuKyuuhai);
    }
    options
}

fn riichi_ankan_allowed_view(
    table: &LegalityTable<'_>,
    seat: Seat,
    player: &SeatHandView<'_>,
    drawn: Tile,
    kind: TileType,
) -> bool {
    let policy = table.config.play.riichi.ankan;
    let tenpai_tiles = table.config.play.tenpai_tiles;
    if policy == RiichiAnkan::Disabled || drawn.tile_type() != kind {
        return false;
    }
    let Some(before) = TileCounts::from_hand(player.hand) else { return false };
    if before.get(kind) != 3 {
        return false;
    }
    let mut after = before;
    for _ in 0..3 {
        after.remove(kind).expect("three concealed copies");
    }
    let tile_set = table.config.mode.tile_set();
    let old_waits = retained_waits(&before, player.melds, player.kita, tenpai_tiles, tile_set);
    let mut new_waits = retained_waits(&after, player.melds, player.kita, tenpai_tiles, tile_set);
    if tenpai_tiles == TenpaiTiles::IncludeOwnMelds {
        new_waits.remove(kind);
    }
    if old_waits.is_empty() || old_waits != new_waits {
        return false;
    }
    if policy == RiichiAnkan::KeepWaits {
        return true;
    }
    let context = (policy == RiichiAnkan::KeepYaku).then(|| AgariContext {
        mode: table.config.mode,
        round_wind: table.round_wind,
        seat_wind: seat.seat_wind_in(table.dealer, table.config.mode),
        method: AgariMethod::Ron,
        riichi: crate::algorithm::AgariRiichi::None,
        kita: player.kita.as_slice().to_vec(),
        dora_indicators: Vec::new(),
        ura_indicators: Vec::new(),
    });
    old_waits.iter().all(|win| {
        same_shapes(&before, &after, kind, win, |candidate| {
            context.as_ref().is_none_or(|ctx| {
                candidate.retains_ankan_yaku(
                    player.hand,
                    player.melds,
                    kind,
                    win,
                    ctx,
                    &table.config.agari,
                )
            })
        })
    })
}

pub(super) fn legal_call_actions(hand: &Hand, forbidden: &[TileType]) -> Vec<Action> {
    hand.tiles()
        .iter()
        .filter(|tile| !forbidden.contains(&tile.tile_type()))
        .copied()
        .map(Action::Discard)
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn legal_seat_responses(
    table: &LegalityTable<'_>,
    seat: Seat,
    player: &SeatHandView<'_>,
    source_seat: Seat,
    offered: Tile,
    method: AgariMethod,
    calls_allowed: bool,
    rob_ankan: bool,
) -> (ResponseFacts, Vec<Response>) {
    let mode = table.config.mode;
    let facts = if rob_ankan && !table.config.agari.kokushi_rob_ankan {
        ResponseFacts::default()
    } else if let Some(counts) = TileCounts::from_hand(player.hand) {
        let kind = offered.tile_type();
        if player.hand.len() + 3 * player.melds.len() == 13
            && available_wait(
                &counts,
                player.melds,
                player.kita,
                kind,
                table.config.play.tenpai_tiles,
            )
        {
            let ctx = AgariContextView {
                mode,
                round_wind: table.round_wind,
                seat_wind: seat.seat_wind_in(table.dealer, mode),
                method,
                riichi: player.riichi.into(),
                kita: player.kita.as_slice(),
                dora_indicators: table.dora_indicators,
                ura_indicators: &[],
            };
            let (matches_wait, could_ron) = ron_agari_view(
                player.hand,
                player.melds,
                &counts,
                offered,
                &ctx,
                &table.config.agari,
                player.furiten.is_furiten(),
            );
            ResponseFacts { matches_wait, could_ron }
        } else {
            ResponseFacts::default()
        }
    } else {
        ResponseFacts::default()
    };

    let mut options = Vec::new();
    if facts.could_ron {
        options.push(Response::Ron);
    }
    if calls_allowed && table.live_remaining > 0 && !player.riichi.is_active() {
        let hand = player.hand;
        let kind = offered.tile_type();
        let policy = table.config.play.kuikae;
        let same: Vec<_> = hand.tiles().iter().copied().filter(|t| t.tile_type() == kind).collect();
        for (i, &a) in same.iter().enumerate() {
            for &b in &same[i + 1..] {
                let pon = Response::Pon { tiles: [a, b] };
                if can_discard_after_call(hand, offered, &pon, policy) {
                    options.push(pon);
                }
            }
        }
        let can_kan = table.kan_count < 4 && table.live_remaining > 0 && table.rinshan_remaining > 0;
        if let [a, b, c] = same.as_slice() {
            if can_kan {
                options.push(Response::Minkan { tiles: [*a, *b, *c] });
            }
        }
        if mode.allows_chi() && seat == source_seat.next_in(mode) && kind.is_number() {
            for (left, right) in [(-2, -1), (-1, 1), (1, 2)] {
                let (Some(a), Some(b)) = (kind.neighbor(left), kind.neighbor(right)) else {
                    continue;
                };
                for &first in hand.tiles().iter().filter(|tile| tile.tile_type() == a) {
                    for &second in hand.tiles().iter().filter(|tile| tile.tile_type() == b) {
                        let chi = Response::Chi { tiles: [first, second] };
                        if can_discard_after_call(hand, offered, &chi, policy) {
                            options.push(chi);
                        }
                    }
                }
            }
        }
    }
    if !options.is_empty() {
        options.push(Response::Pass);
    }
    (facts, options)
}

#[derive(PartialEq, Eq)]
enum ActionSemanticKey {
    Discard { kind: TileType, aka: bool, tsumogiri: bool },
    Riichi { kind: TileType, aka: bool, tsumogiri: bool },
    Tsumo,
    Ankan(TileType),
    Kakan { meld_index: usize, aka: bool, tsumogiri: bool },
    Kita { aka: bool, tsumogiri: bool },
    KyuushuKyuuhai,
}

/// Deduplicates legal actions by semantic equivalence class for AI action spaces and UI menus.
///
/// Preserves distinctions between tile type, red-dora status (under `aka`), and tedashi vs. tsumogiri
/// (via `drawn`), keeping the lowest physical tile ID representative within each equivalence class.
pub fn deduplicate_actions(actions: &[Action], drawn: Option<Tile>, aka: AkaDora) -> Vec<Action> {
    let mut keys = Vec::with_capacity(actions.len());
    let mut out = Vec::with_capacity(actions.len());
    for action in actions {
        let key = match *action {
            Action::Discard(tile) => ActionSemanticKey::Discard {
                kind: tile.tile_type(),
                aka: aka.is_aka(tile),
                tsumogiri: drawn == Some(tile),
            },
            Action::Riichi(tile) => ActionSemanticKey::Riichi {
                kind: tile.tile_type(),
                aka: aka.is_aka(tile),
                tsumogiri: drawn == Some(tile),
            },
            Action::Tsumo => ActionSemanticKey::Tsumo,
            Action::Ankan(kind) => ActionSemanticKey::Ankan(kind),
            Action::Kakan { tile, meld_index } => ActionSemanticKey::Kakan {
                meld_index,
                aka: aka.is_aka(tile),
                tsumogiri: drawn == Some(tile),
            },
            Action::Kita(tile) => ActionSemanticKey::Kita {
                aka: aka.is_aka(tile),
                tsumogiri: drawn == Some(tile),
            },
            Action::KyuushuKyuuhai => ActionSemanticKey::KyuushuKyuuhai,
        };
        if !keys.contains(&key) {
            keys.push(key);
            out.push(action.clone());
        }
    }
    out
}

#[derive(PartialEq, Eq)]
enum ResponseSemanticKey {
    Pass,
    Ron,
    Chi([(TileType, bool); 2]),
    Pon([(TileType, bool); 2]),
    Minkan([(TileType, bool); 3]),
}

fn sorted_pair(tiles: [Tile; 2], aka: AkaDora) -> [(TileType, bool); 2] {
    let mut pair = tiles.map(|t| (t.tile_type(), aka.is_aka(t)));
    pair.sort_unstable();
    pair
}

fn sorted_triple(tiles: [Tile; 3], aka: AkaDora) -> [(TileType, bool); 3] {
    let mut triple = tiles.map(|t| (t.tile_type(), aka.is_aka(t)));
    triple.sort_unstable();
    triple
}

/// Deduplicates legal responses by semantic equivalence class, collapsing redundant Cartesian
/// combinations of indistinguishable non-red physical copies.
///
/// Distinct tile-type and red-dora combinations (for example chi/pon with vs. without a red 5p)
/// remain separate options.
pub fn deduplicate_responses(responses: &[Response], aka: AkaDora) -> Vec<Response> {
    let mut keys = Vec::with_capacity(responses.len());
    let mut out = Vec::with_capacity(responses.len());
    for response in responses {
        let key = match *response {
            Response::Pass => ResponseSemanticKey::Pass,
            Response::Ron => ResponseSemanticKey::Ron,
            Response::Chi { tiles } => ResponseSemanticKey::Chi(sorted_pair(tiles, aka)),
            Response::Pon { tiles } => ResponseSemanticKey::Pon(sorted_pair(tiles, aka)),
            Response::Minkan { tiles } => ResponseSemanticKey::Minkan(sorted_triple(tiles, aka)),
        };
        if !keys.contains(&key) {
            keys.push(key);
            out.push(response.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithm::waits;
    use crate::core::{Discard, DiscardKind, GameMode};
    use crate::engine::test_support::*;
    use crate::rules::KanRevealPoint;

    const ID: WindowId = WindowId::new(41);

    fn turn(drawn_tile: Tile) -> ActionTurn {
        ActionTurn::AfterDraw { drawn_tile, rinshan: false, rinshan_pao: None }
    }

    fn discard_source() -> ResponseSource {
        ResponseSource::Discard {
            seat: Seat::EAST, discard_index: 0,
            origin: DiscardOrigin::AfterDraw { rinshan: false }, pending_riichi: None,
        }
    }

    fn publish_discard(game: &mut GameState, offered: Tile) {
        set_player(game, Seat::EAST, player("", vec![], vec![Discard {
            tile: offered, kind: DiscardKind::Tedashi, called_by: None,
        }]));
    }

    fn choices(slot: &ResponseSlot) -> &[Response] {
        match slot {
            ResponseSlot::Pending { options } => options,
            _ => &[],
        }
    }

    #[test]
    fn tenpai_can_be_empty_in_own_ankan_pon_or_kita() {
        // 12m + 55p 唯一听 3m，四张都在自己的暗杠里。
        let p = player("12m55p", vec![
            ankan(TileType::MAN_3), ankan(TileType::EAST), ankan(TileType::SOUTH),
        ], vec![]);
        assert!(is_tenpai(GameMode::FourPlayer, &p.hand, &p.melds, &p.kita, TenpaiTiles::ConcealedOnly));
        assert!(!is_tenpai(GameMode::FourPlayer, &p.hand, &p.melds, &p.kita, TenpaiTiles::IncludeOwnMelds));

        let p = player("1111m", vec![
            ankan(TileType::EAST), ankan(TileType::SOUTH), ankan(TileType::WEST),
        ], vec![]);
        assert!(!is_tenpai(GameMode::FourPlayer, &p.hand, &p.melds, &p.kita, TenpaiTiles::ConcealedOnly));

        let pon = Meld::Pon {
            tiles: [tile(TileType::NORTH, 1), tile(TileType::NORTH, 2)],
            called: tile(TileType::NORTH, 3), from: Seat::EAST,
        };
        let p = player("4z", vec![
            pon, ankan(TileType::MAN_1), ankan(TileType::PIN_1), ankan(TileType::SOU_1),
        ], vec![]);
        assert!(is_tenpai(GameMode::FourPlayer, &p.hand, &p.melds, &p.kita, TenpaiTiles::ConcealedOnly));
        assert!(!is_tenpai(GameMode::FourPlayer, &p.hand, &p.melds, &p.kita, TenpaiTiles::IncludeOwnMelds));

        // 自己已拔三张北且单骑第四张北：IncludeOwnMelds 下无剩余待张。
        let mut p = player("111m999m123p456s4z", vec![], vec![]);
        p.kita = KitaTiles::new(vec![
            tile(TileType::NORTH, 1),
            tile(TileType::NORTH, 2),
            tile(TileType::NORTH, 3),
        ])
        .unwrap();
        assert!(is_tenpai(GameMode::ThreePlayer, &p.hand, &p.melds, &p.kita, TenpaiTiles::ConcealedOnly));
        assert!(!is_tenpai(GameMode::ThreePlayer, &p.hand, &p.melds, &p.kita, TenpaiTiles::IncludeOwnMelds));
        // 三麻下含 2m..=8m 的手牌不应被误判为听牌。
        let bad_sanma = player("123m456p789s111p2z", vec![], vec![]);
        assert!(is_tenpai(GameMode::FourPlayer, &bad_sanma.hand, &bad_sanma.melds, &bad_sanma.kita, TenpaiTiles::ConcealedOnly));
        assert!(!is_tenpai(GameMode::ThreePlayer, &bad_sanma.hand, &bad_sanma.melds, &bad_sanma.kita, TenpaiTiles::ConcealedOnly));
    }

    #[test]
    fn riichi_ankan_compares_waits_all_shapes_and_regular_hand_yaku() {
        let check = |p: &PlayerState, kind: TileType, policy| {
            let mut game = playing();
            game.config.play.riichi.ankan = policy;
            game.config.play.tenpai_tiles = TenpaiTiles::ConcealedOnly;
            set_player(&mut game, Seat::SOUTH, p.clone());
            riichi_ankan_allowed(&game.round_view().unwrap(), Seat::SOUTH, tile(kind, 3), kind)
        };
        let clean = player("111m456m789p123s7z", vec![], vec![]);
        assert!(!check(&clean, TileType::MAN_1, RiichiAnkan::Disabled));
        for policy in [RiichiAnkan::KeepWaits, RiichiAnkan::KeepShape, RiichiAnkan::KeepYaku] {
            assert!(check(&clean, TileType::MAN_1, policy));
        }
        // 既能拆为三个暗刻，也能拆为三个 123m。两侧都只听中。
        let ambiguous = player("111222333m456p7z", vec![], vec![]);
        assert!(check(&ambiguous, TileType::MAN_1, RiichiAnkan::KeepWaits));
        assert!(!check(&ambiguous, TileType::MAN_1, RiichiAnkan::KeepShape));
        assert!(!check(&ambiguous, TileType::MAN_1, RiichiAnkan::KeepYaku));
        let chuuren = player("1112345678999m", vec![], vec![]);
        assert!(!check(&chuuren, TileType::MAN_1, RiichiAnkan::KeepWaits));

        let three_kans = player("222m7z", vec![
            ankan(TileType::EAST), ankan(TileType::SOUTH), ankan(TileType::WEST),
        ], vec![]);
        assert!(check(&three_kans, TileType::MAN_2, RiichiAnkan::KeepShape));
        assert!(!check(&three_kans, TileType::MAN_2, RiichiAnkan::KeepYaku));
        let mut game = playing();
        game.config.play.riichi.ankan = RiichiAnkan::KeepWaits;
        set_player(&mut game, Seat::SOUTH, clean);
        assert!(!riichi_ankan_allowed(
            &game.round_view().unwrap(), Seat::SOUTH, tile(TileType::NORTH, 0), TileType::MAN_1,
        ));
    }

    #[test]
    fn keep_yaku_preserves_chuuren_on_each_wait_and_ignores_new_patterns() {
        let seat = Seat::SOUTH;
        let mut game = playing();
        let mut p = player("1112234567999m", vec![], vec![]);
        p.riichi = RiichiState::Active { kind: RiichiKind::Normal, ippatsu: false, declaration: 0 };
        let theoretical = waits(&TileCounts::from_hand(&p.hand).unwrap());
        let kinds: Vec<_> = TileType::all().filter(|t| theoretical[t.index()].is_some()).collect();
        assert_eq!(kinds, [TileType::MAN_2, TileType::MAN_3, TileType::MAN_5, TileType::MAN_8]);
        set_player(&mut game, seat, p);
        let drawn = tile(TileType::MAN_9, 3);
        for stacking in [false, true] {
            game.config.agari.stack_yakuman = stacking;
            for (policy, allowed) in [
                (RiichiAnkan::KeepWaits, true),
                (RiichiAnkan::KeepShape, true),
                (RiichiAnkan::KeepYaku, false),
            ] {
                game.config.play.riichi.ankan = policy;
                let window = action_window(&game.round_view().unwrap(), ID, seat, &turn(drawn));
                assert_eq!(window.options.contains(&Action::Ankan(TileType::MAN_9)), allowed);
            }
        }

        // 第三个暗杠新增三杠子，原有手役全部保留。
        let p = player("999m123s7z", vec![ankan(TileType::EAST), ankan(TileType::WEST)], vec![]);
        set_player(&mut game, seat, p);
        assert!(riichi_ankan_allowed(&game.round_view().unwrap(), seat, drawn, TileType::MAN_9));
    }

    #[test]
    fn riichi_options_require_two_representable_post_deposit_balances() {
        let seat = Seat::SOUTH;
        let mut game = playing();
        game.config.play.riichi.min_points = None;
        set_player(&mut game, seat, player("123m456m789p123s7z", vec![], vec![]));
        let drawn = tile(TileType::NORTH, 0);
        for (points, pot, allowed) in [
            (i32::MIN, RiichiSticks::ZERO, false),
            (i32::MIN + 999, RiichiSticks::ZERO, false),
            (i32::MIN + 1000, RiichiSticks::new(u16::MAX - 1), true),
            (0, RiichiSticks::new(u16::MAX), false),
            (-1, RiichiSticks::new(1), true),
        ] {
            game.points[seat] = points;
            game.riichi_sticks = pot;
            let w = action_window(&game.round_view().unwrap(), ID, seat, &turn(drawn));
            assert_eq!(w.options.contains(&Action::Riichi(drawn)), allowed);
            assert!(w.options.contains(&Action::Discard(drawn)));
        }
    }

    #[test]
    fn riichi_discard_points_wall_and_closed_hand() {
        let mut game = playing();
        let seat = Seat::SOUTH;
        set_player(&mut game, seat, player("123m456m789p123s7z", vec![], vec![]));
        let drawn = tile(TileType::NORTH, 0);
        let has_riichi = |g: &GameState| action_window(&g.round_view().unwrap(), ID, seat, &turn(drawn))
            .options.contains(&Action::Riichi(drawn));
        game.config.play.riichi.min_points = Some(1000);
        game.points[seat] = 999;
        assert!(!has_riichi(&game));
        game.points[seat] = 1000;
        for (rule, live, expected) in [
            (RiichiWall::Any, 0, true),
            (RiichiWall::LiveTileRemaining, 0, false),
            (RiichiWall::LiveTileRemaining, 1, true),
            (RiichiWall::OwnDrawRemaining, 3, false),
            (RiichiWall::OwnDrawRemaining, 4, true),
        ] {
            game.config.play.riichi.wall = rule;
            set_wall(&mut game, 122 - live, 135);
            assert_eq!(has_riichi(&game), expected);
        }
        let mut active = player("123m456m789p123s7z", vec![], vec![]);
        active.riichi = RiichiState::Active { kind: RiichiKind::Normal, ippatsu: false, declaration: 0 };
        set_player(&mut game, seat, active);
        let opts = action_window(&game.round_view().unwrap(), ID, seat, &turn(drawn)).options;
        assert_eq!(opts.iter().filter(|a| matches!(a, Action::Discard(_))).count(), 1);
        assert!(opts.contains(&Action::Discard(drawn)));
        assert!(!has_riichi(&game));

        let meld = Meld::Pon {
            tiles: [tile(TileType::EAST, 0), tile(TileType::EAST, 1)],
            called: tile(TileType::EAST, 2), from: Seat::WEST,
        };
        set_player(&mut game, seat, player("456m789p123s7z", vec![meld], vec![]));
        assert!(!has_riichi(&game));
    }

    #[test]
    fn sanma_riichi_own_draw_remaining_chi_disabled_and_kita_options() {
        let mut game = playing_sanma();
        let seat = Seat::SOUTH;
        set_player(&mut game, seat, player("111m999m123p456s4z", vec![], vec![]));
        let north_drawn = tile(TileType::NORTH, 1);
        let pin_drawn = tile(TileType::PIN_9, 0);

        // 三麻 OwnDrawRemaining 门槛为 3 张活牌。
        game.config.play.riichi.wall = RiichiWall::OwnDrawRemaining;
        set_wall(&mut game, 94 - 2, 107);
        assert!(
            !action_window(&game.round_view().unwrap(), ID, seat, &turn(pin_drawn))
                .options
                .contains(&Action::Riichi(pin_drawn))
        );
        set_wall(&mut game, 94 - 3, 107);
        assert!(
            action_window(&game.round_view().unwrap(), ID, seat, &turn(pin_drawn))
                .options
                .contains(&Action::Riichi(pin_drawn))
        );

        // 非立直：手牌里的北与摸入北均可拔北。
        let opts = action_window(&game.round_view().unwrap(), ID, seat, &turn(north_drawn)).options;
        assert!(opts.contains(&Action::Kita(tile(TileType::NORTH, 0))));
        assert!(opts.contains(&Action::Kita(north_drawn)));

        // 立直后：仅允许拔摸入的北，不能拔手牌里原有北。
        let mut riichi_p = player("111m999m123p456s4z", vec![], vec![]);
        riichi_p.riichi = RiichiState::Active { kind: RiichiKind::Normal, ippatsu: false, declaration: 0 };
        set_player(&mut game, seat, riichi_p);
        let opts = action_window(&game.round_view().unwrap(), ID, seat, &turn(north_drawn)).options;
        assert!(!opts.contains(&Action::Kita(tile(TileType::NORTH, 0))));
        assert!(opts.contains(&Action::Kita(north_drawn)));
        let opts_pin = action_window(&game.round_view().unwrap(), ID, seat, &turn(pin_drawn)).options;
        assert!(!opts_pin.iter().any(|a| matches!(a, Action::Kita(_))));

        // 海底（剩余 0 张活牌）不可拔北；但已开 4 杠后仍有 4 张岭上牌时仍可拔北。
        set_player(&mut game, seat, player("111m999m123p456s4z", vec![], vec![]));
        set_wall(&mut game, 94, 107);
        assert!(
            !action_window(&game.round_view().unwrap(), ID, seat, &turn(north_drawn))
                .options
                .iter()
                .any(|a| matches!(a, Action::Kita(_)))
        );
        set_player(
            &mut game,
            Seat::EAST,
            player(
                "1z",
                vec![
                    ankan(TileType::PIN_1),
                    ankan(TileType::PIN_2),
                    ankan(TileType::SOU_1),
                    ankan(TileType::SOU_2),
                ],
                vec![],
            ),
        );
        set_wall(&mut game, 50, 103); // 4 杠用掉 4 张岭上，仍余 4 张岭上
        let opts_after_4_kans =
            action_window(&game.round_view().unwrap(), ID, seat, &turn(north_drawn)).options;
        assert!(opts_after_4_kans.contains(&Action::Kita(north_drawn)));

        // 三麻禁吃、可碰。
        let offered = tile(TileType::PIN_4, 3);
        publish_discard(&mut game, offered);
        set_player(&mut game, Seat::SOUTH, player("2344p111m999m123s", vec![], vec![]));
        let w = response_window(&game.round_view().unwrap(), ID, &discard_source()).unwrap();
        let south_opts = choices(&w.slots[Seat::SOUTH]);
        assert!(!south_opts.iter().any(|r| matches!(r, Response::Chi { .. })));
        assert!(south_opts.iter().any(|r| matches!(r, Response::Pon { .. })));
    }

    #[test]
    fn nine_terminals_first_turn_and_interruption() {
        let mut game = playing();
        game.config.play.abortive_draw.kyuushu_kyuuhai = true;
        let seat = Seat::SOUTH;
        set_player(&mut game, seat, player("19m19p19s1234567z", vec![], vec![]));
        let drawn = tile(TileType::EAST, 3);
        let options = |g: &GameState| action_window(&g.round_view().unwrap(), ID, seat, &turn(drawn)).options;
        let first = options(&game);
        assert!(first.contains(&Action::KyuushuKyuuhai));
        assert!(first.contains(&Action::Tsumo));
        set_player(&mut game, Seat::WEST, player("", vec![ankan(TileType::SOU_5)], vec![]));
        assert!(!options(&game).contains(&Action::KyuushuKyuuhai));
        assert_eq!(turn(drawn).agari_method(&game.round_view().unwrap(), seat), Some(AgariMethod::Tsumo));
    }

    #[test]
    fn kuikae_policies_both_sides_middle_and_pon() {
        let called = tile(TileType::MAN_4, 3);
        let chi = |a, b| Response::Chi { tiles: [tile(a, 0), tile(b, 0)] };
        let high = chi(TileType::MAN_2, TileType::MAN_3);
        let low = chi(TileType::MAN_5, TileType::MAN_6);
        let middle = chi(TileType::MAN_3, TileType::MAN_5);
        assert!(forbidden_after_call(KuikaeBan::Disabled, called, &high).is_empty());
        assert_eq!(forbidden_after_call(KuikaeBan::SameTile, called, &high), vec![TileType::MAN_4]);
        assert_eq!(forbidden_after_call(KuikaeBan::SameTileAndSuji, called, &high), vec![TileType::MAN_1, TileType::MAN_4]);
        assert_eq!(forbidden_after_call(KuikaeBan::SameTileAndSuji, called, &low), vec![TileType::MAN_4, TileType::MAN_7]);
        assert_eq!(forbidden_after_call(KuikaeBan::SameTileAndSuji, called, &middle), vec![TileType::MAN_4]);
        let pon = Response::Pon { tiles: [tile(TileType::MAN_4, 0), tile(TileType::MAN_4, 1)] };
        assert_eq!(forbidden_after_call(KuikaeBan::SameTileAndSuji, called, &pon), vec![TileType::MAN_4]);
    }

    #[test]
    fn chi_requires_a_legal_discard_and_the_correct_seat() {
        let mut game = playing();
        let offered = tile(TileType::MAN_4, 3);
        publish_discard(&mut game, offered);
        let make_player = || player("1234m", vec![
            ankan(TileType::PIN_1), ankan(TileType::PIN_2), ankan(TileType::PIN_3),
        ], vec![]);
        set_player(&mut game, Seat::SOUTH, make_player());
        let get = |g: &GameState| response_window(&g.round_view().unwrap(), ID, &discard_source()).unwrap();
        let has_chi = |w: &ResponseWindow, seat: Seat| choices(&w.slots[seat])
            .iter().any(|r| matches!(r, Response::Chi { .. }));

        game.config.play.kuikae = KuikaeBan::SameTileAndSuji;
        assert!(!has_chi(&get(&game), Seat::SOUTH));
        game.config.play.kuikae = KuikaeBan::SameTile;
        assert!(has_chi(&get(&game), Seat::SOUTH));
        set_player(&mut game, Seat::SOUTH, player("", vec![], vec![]));
        set_player(&mut game, Seat::WEST, make_player());
        assert!(!has_chi(&get(&game), Seat::WEST));
        set_player(&mut game, Seat::WEST, player("", vec![], vec![]));
        set_player(&mut game, Seat::SOUTH, make_player());
        set_wall(&mut game, 122, 135);
        assert!(!has_chi(&get(&game), Seat::SOUTH));

        let forbidden = vec![TileType::MAN_1, TileType::MAN_4];
        let opts = action_window(&game.round_view().unwrap(), ID, Seat::SOUTH,
            &ActionTurn::AfterCall { forbidden }).options;
        assert_eq!(opts, vec![Action::Discard(tile(TileType::MAN_2, 0)), Action::Discard(tile(TileType::MAN_3, 0))]);
    }

    #[test]
    fn ordinary_wait_without_yaku_and_houtei_are_distinct() {
        let mut game = playing();
        publish_discard(&mut game, tile(TileType::MAN_5, 3));
        // 已有自己的舍牌，排除首巡人和。
        let own_discard = Discard {
            tile: tile(TileType::NORTH, 0), kind: DiscardKind::Tedashi, called_by: None,
        };
        set_player(&mut game, Seat::WEST, player("123m456p789s46m22p", vec![], vec![own_discard]));
        let get = |g: &GameState| response_window(&g.round_view().unwrap(), ID, &discard_source()).unwrap();
        assert_eq!(get(&game).facts[Seat::WEST], ResponseFacts { matches_wait: true, could_ron: false });
        set_wall(&mut game, 122, 135);
        let w = get(&game);
        assert_eq!(w.facts[Seat::WEST], ResponseFacts { matches_wait: true, could_ron: true });
        assert_eq!(choices(&w.slots[Seat::WEST]), &[Response::Ron, Response::Pass]);
    }

    #[test]
    fn robbing_a_kan_records_only_applicable_facts() {
        let mut game = playing();
        let offered = tile(TileType::CHUN, 3);
        let source = ResponseSource::Kan {
            seat: Seat::EAST, drawn_tile: offered, rinshan: false,
            proposal: KanProposal::Ankan {
                tiles: std::array::from_fn(|i| tile(TileType::CHUN, i as u8)), offered,
            },
        };
        set_player(&mut game, Seat::SOUTH, player("119m19p19s123456z", vec![], vec![]));
        set_player(&mut game, Seat::WEST, player("123m456m789p123s7z", vec![], vec![]));
        let get = |g: &GameState| response_window(&g.round_view().unwrap(), ID, &source).unwrap();

        game.config.agari.kokushi_rob_ankan = false;
        assert_eq!(get(&game).facts, SeatMap::filled(GameMode::FourPlayer, ResponseFacts::default()));
        game.config.agari.kokushi_rob_ankan = true;
        let w = get(&game);
        assert_eq!(w.facts[Seat::SOUTH], ResponseFacts { matches_wait: true, could_ron: true });
        assert_eq!(choices(&w.slots[Seat::SOUTH]), &[Response::Ron, Response::Pass]);
        assert_eq!(w.facts[Seat::WEST], ResponseFacts::default());

        let mut p = player("119m19p19s123456z", vec![], vec![]);
        p.furiten.temporary = true;
        set_player(&mut game, Seat::SOUTH, p);
        assert_eq!(get(&game).facts[Seat::SOUTH], ResponseFacts { matches_wait: true, could_ron: false });

        // 加杠者持有四张该牌种。换成西家不持有五万的嵌张听。
        let added = tile(TileType::MAN_5, 3);
        set_player(&mut game, Seat::WEST, player("123m456p789s46m22p", vec![], vec![]));
        let kakan = ResponseSource::Kan {
            seat: Seat::EAST, drawn_tile: added, rinshan: false,
            proposal: KanProposal::Kakan {
                tile: added,
                meld_index: 0,
                pon_tiles: [tile(TileType::MAN_5, 0), tile(TileType::MAN_5, 1)],
                pon_called: tile(TileType::MAN_5, 2),
            },
        };
        let w = response_window(&game.round_view().unwrap(), ID, &kakan).unwrap();
        assert_eq!(w.facts[Seat::WEST], ResponseFacts { matches_wait: true, could_ron: true });
    }

    #[test]
    fn kakan_uses_the_original_pon_index_and_requires_replacement_capacity() {
        let mut game = playing();
        let pon = Meld::Pon {
            tiles: [tile(TileType::MAN_5, 0), tile(TileType::MAN_5, 1)],
            called: tile(TileType::MAN_5, 2), from: Seat::NORTH,
        };
        let p = player("456p789s7z", vec![ankan(TileType::WEST), pon], vec![]);
        set_player(&mut game, Seat::SOUTH, p);
        let drawn = tile(TileType::MAN_5, 3);
        let kakan = Action::Kakan { tile: drawn, meld_index: 1 };
        let has = |g: &GameState| action_window(&g.round_view().unwrap(), ID, Seat::SOUTH, &turn(drawn)).options.contains(&kakan);
        assert!(has(&game));
        set_wall(&mut game, 121, 134);
        assert!(!has(&game));
        set_wall(&mut game, 52, 131);
        assert!(!has(&game));
        set_wall(&mut game, 52, 135);
        set_player(&mut game, Seat::NORTH, player("", vec![
            ankan(TileType::PIN_1), ankan(TileType::PIN_2), ankan(TileType::PIN_3),
        ], vec![]));
        assert!(!has(&game));
    }

    #[test]
    fn delayed_rinshan_win_preview_does_not_expose_the_indicator_early() {
        let mut game = playing();
        set_player(&mut game, Seat::SOUTH, player("123m456p789s7z", vec![ankan(TileType::WEST)], vec![]));
        for reveal in [false, true] {
            game.config.play.kan_dora = KanDora::DelayedOpen {
                reveal_on_tsumo: reveal, reveal_previous: KanRevealPoint::BeforeNextRinshan,
            };
            let view = game.round_view().unwrap();
            let ctx = agari_context(&view, Seat::SOUTH, AgariMethod::Rinshan);
            assert_eq!(ctx.dora_indicators.len(), if reveal { 2 } else { 1 });
            assert_eq!(view.revealed_indicator_count, 1);
            assert_eq!(agari_context(&view, Seat::SOUTH, AgariMethod::Ron).dora_indicators.len(), 1);
        }
    }

    #[test]
    fn semantic_deduplication_collapses_identical_copies_while_preserving_aka_and_tsumogiri() {
        let p4 = [tile(TileType::PIN_4, 0), tile(TileType::PIN_4, 1), tile(TileType::PIN_4, 2)];
        let p5_red = tile(TileType::PIN_5, 0);
        let p5_b1 = tile(TileType::PIN_5, 1);
        let p5_b2 = tile(TileType::PIN_5, 2);
        let p5_b3 = tile(TileType::PIN_5, 3);
        let p6 = [tile(TileType::PIN_6, 0), tile(TileType::PIN_6, 1), tile(TileType::PIN_6, 2)];

        // 3 张 4p × 3 张 6p 吃 5p：9 个物理组合折叠为 1 个语义选项。
        let mut nine_chis = Vec::new();
        for a in p4 {
            for b in p6 {
                nine_chis.push(Response::Chi { tiles: [a, b] });
            }
        }
        assert_eq!(deduplicate_responses(&nine_chis, AkaDora::STANDARD_FOUR_PLAYER).len(), 1);

        // 2 张 4p × (1 赤 5p + 2 黑 5p)：有赤规则保留 2 个，无赤规则折叠为 1 个。
        let mut red_chis = Vec::new();
        for a in [p4[0], p4[1]] {
            for b in [p5_red, p5_b1, p5_b2] {
                red_chis.push(Response::Chi { tiles: [a, b] });
            }
        }
        assert_eq!(deduplicate_responses(&red_chis, AkaDora::STANDARD_FOUR_PLAYER).len(), 2);
        assert_eq!(deduplicate_responses(&red_chis, AkaDora::Disabled).len(), 1);

        // 1 赤 5p + 2 黑 5p 碰：3 个物理组合折叠为 2 个（含赤 / 不含赤）。
        let pons = vec![
            Response::Pon { tiles: [p5_red, p5_b1] },
            Response::Pon { tiles: [p5_red, p5_b2] },
            Response::Pon { tiles: [p5_b1, p5_b2] },
        ];
        assert_eq!(deduplicate_responses(&pons, AkaDora::STANDARD_FOUR_PLAYER).len(), 2);
        assert_eq!(deduplicate_responses(&pons, AkaDora::Disabled).len(), 1);

        // 行动：手握赤 5p + 2 黑 5p，摸第 3 张黑 5p -> 保留赤手切、黑手切、黑摸切共 3 项。
        let actions = vec![
            Action::Discard(p5_red),
            Action::Discard(p5_b1),
            Action::Discard(p5_b2),
            Action::Discard(p5_b3),
        ];
        let dedup = deduplicate_actions(&actions, Some(p5_b3), AkaDora::STANDARD_FOUR_PLAYER);
        assert_eq!(dedup, vec![Action::Discard(p5_red), Action::Discard(p5_b1), Action::Discard(p5_b3)]);
        // 无赤规则下赤 5p 与黑 5p 手切等价，折叠为黑手切 + 摸切共 2 项。
        let dedup_no_aka = deduplicate_actions(&actions, Some(p5_b3), AkaDora::Disabled);
        assert_eq!(dedup_no_aka, vec![Action::Discard(p5_red), Action::Discard(p5_b3)]);
    }
}
