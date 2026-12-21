//! Round settlement and final match ranking.
//!
//! Each round emits itemized transfers on a single integer ledger to derive post-round balances,
//! then evaluates dealer continuation and match end. Final ranking fixes placement groups before
//! awarding leftover riichi sticks, then selects floating-uma rows and computes exact rational scores.

use std::cmp::Reverse;
use std::num::NonZeroU32;

use crate::algorithm::{agari_info, AgariInfo, AgariMethod, HanResult, Yakuman};
use crate::core::{GameMode, Hand, Meld, Melds, Seat, SeatMap, Suit, Tile, TileType};
use crate::rules::{
    DealerRepeat, DealerStop, FinalRiichiSticks, GameConfig, GameLength, HonbaRules, MultiRonHonba,
    MultiRonRiichiSticks, PaoPriorSets, PaoRonPayment, PaoRules, PaoScope, PlacementBonus,
    RankTies, RiichiStickSplit, RonHonba, TieRemainder, Tobi, TsumoHonba,
};

use super::state::*;
use super::{agari_context, is_tenpai};

pub(super) fn exhaustive_reason(view: &RoundView<'_>) -> EndReason {
    let mode = view.mode();
    let tenpai = SeatMap::from_fn(mode, |seat| {
        let player = &view.players[seat];
        is_tenpai(
            mode,
            &player.hand,
            &player.melds,
            &player.kita,
            view.config.play.tenpai_tiles,
        )
    });
    let nagashi_mangan = SeatMap::from_fn(mode, |seat| {
        view.config.settlement.nagashi_mangan && is_nagashi(&view.players[seat].discards)
    });
    EndReason::ExhaustiveDraw {
        tenpai,
        nagashi_mangan,
    }
}

pub(super) fn is_nagashi(discards: &crate::core::Discards) -> bool {
    let river = discards.as_slice();
    !river.is_empty()
        && river.iter().all(|discard| {
            discard.tile.tile_type().is_terminal_or_honor() && discard.called_by.is_none()
        })
}

/// Finds the feeder of the final triggering meld in declaration order; kakan inherits its pon slot and feeder.
fn final_set_feeder(
    melds: &Melds,
    suit: Suit,
    required: usize,
    prior_sets: PaoPriorSets,
) -> Option<Seat> {
    let mut count = 0;
    for meld in melds.as_slice() {
        if meld.started_by().tile_type().suit() != suit {
            continue;
        }
        let feeder = match meld {
            Meld::Pon { from, .. } | Meld::Minkan { from, .. } | Meld::Kakan { from, .. } => {
                Some(*from)
            }
            Meld::Ankan { .. } if prior_sets == PaoPriorSets::IncludeAnkan => None,
            _ => continue,
        };
        count += 1;
        if count == required {
            return feeder;
        }
    }
    None
}

pub(super) fn liabilities(
    melds: &Melds,
    suukantsu_pao: Option<Seat>,
    info: &AgariInfo,
    method: AgariMethod,
    rinshan_pao: Option<Seat>,
    rules: &PaoRules,
) -> Vec<PaoLiability> {
    let mut result = Vec::new();
    if let HanResult::Yakuman { items } = &info.han {
        for item in items {
            let (seat, reason) = match item.yakuman {
                Yakuman::Daisangen if rules.daisangen => (
                    final_set_feeder(melds, Suit::Dragon, 3, rules.prior_sets),
                    PaoReason::Daisangen,
                ),
                Yakuman::Daisuushii if rules.daisuushii => (
                    final_set_feeder(melds, Suit::Wind, 4, rules.prior_sets),
                    PaoReason::Daisuushii,
                ),
                Yakuman::Suukantsu if rules.suukantsu_minkan => {
                    (suukantsu_pao, PaoReason::Suukantsu)
                }
                _ => continue,
            };
            if let Some(seat) = seat {
                result.push(PaoLiability { seat, reason });
            }
        }
    }
    if rules.minkan_rinshan && method == AgariMethod::Rinshan {
        if let Some(seat) = rinshan_pao {
            result.push(PaoLiability {
                seat,
                reason: PaoReason::MinkanRinshan,
            });
        }
    }
    result
}

pub(super) fn agari_details(
    view: &RoundView<'_>,
    source: AgariSource,
    winning_tile: Tile,
    methods: &[(Seat, AgariMethod)],
    rinshan_pao: Option<Seat>,
) -> AgariDetails {
    let mut winners = Vec::with_capacity(methods.len());
    let mut ura_indicators = Vec::new();
    for &(seat, method) in methods {
        let player = &view.players[seat];
        let context = agari_context(view, seat, method).expect("active winner");
        let info = agari_info(
            &player.hand,
            &player.melds,
            winning_tile,
            &context,
            &view.config.agari,
        )
        .expect("accepted winning choice must still be legal at settlement");

        // 各家从同一面牌山取里指示牌。合并为最长的实际揭示前缀。
        if context.ura_indicators.len() > ura_indicators.len() {
            ura_indicators = context.ura_indicators;
        }
        let pao = liabilities(
            &player.melds,
            player.suukantsu_pao,
            &info,
            method,
            rinshan_pao,
            &view.config.settlement.pao,
        );
        winners.push(WinnerDetails {
            seat,
            method,
            info,
            pao,
        });
    }
    AgariDetails {
        winning_tile,
        source,
        winners,
        ura_indicators,
    }
}

struct Ledger {
    points: SeatMap<i64>,
    riichi_stick_points: u32,
    transfers: Vec<PointTransfer>,
}

impl Ledger {
    fn new(points: SeatMap<i32>, riichi_sticks: RiichiSticks) -> Self {
        Self {
            points: points.map(i64::from),
            riichi_stick_points: riichi_sticks.points(),
            transfers: Vec::new(),
        }
    }

    fn riichi_sticks(&self) -> RiichiSticks {
        RiichiSticks::from_points(self.riichi_stick_points)
            .expect("retained live riichi sticks consist of whole sticks")
    }

    fn mode(&self) -> GameMode {
        self.points.mode()
    }

    fn balances(&self) -> SeatMap<i32> {
        self.points
            .map(|points| i32::try_from(points).expect("balance exceeds GameState range"))
    }

    #[cfg(feature = "record")]
    fn balances_fit(&self) -> bool {
        self.points
            .values()
            .all(|&points| i32::try_from(points).is_ok())
    }

    fn pay(&mut self, from: Seat, to: Seat, amount: u64, reason: TransferReason) {
        if amount == 0 {
            return;
        }
        assert_ne!(from, to, "self-payment");
        let points = u32::try_from(amount).expect("payment exceeds PointTransfer range");
        self.points[from] -= i64::from(points);
        self.points[to] += i64::from(points);
        self.transfers.push(PointTransfer {
            from: PointAccount::Seat(from),
            to: PointAccount::Seat(to),
            points,
            reason,
        });
    }

    fn collect_shares(&mut self, winner: Seat, shares: SeatMap<u64>, reason: TransferReason) {
        for &payer in self.mode().seats() {
            self.pay(payer, winner, shares[payer], reason);
        }
    }

    fn award_riichi_sticks(&mut self, to: Seat, points: u32) {
        if points == 0 {
            return;
        }
        self.riichi_stick_points = self
            .riichi_stick_points
            .checked_sub(points)
            .expect("funded riichi stick award");
        self.points[to] += i64::from(points);
        self.transfers.push(PointTransfer {
            from: PointAccount::RiichiSticks,
            to: PointAccount::Seat(to),
            points,
            reason: TransferReason::RiichiSticks,
        });
    }
}

fn ceil_hundred(points: u64) -> u64 {
    points.div_ceil(100) * 100
}

fn tsumo_shares(mode: GameMode, base: u32, dealer: Seat, winner: Seat) -> SeatMap<u64> {
    SeatMap::from_fn(mode, |payer| {
        if payer == winner {
            0
        } else {
            let multiplier = if winner == dealer || payer == dealer {
                2
            } else {
                1
            };
            ceil_hundred(u64::from(base) * multiplier)
        }
    })
}

fn ron_points(base: u32, dealer: Seat, winner: Seat) -> u64 {
    ceil_hundred(u64::from(base) * if winner == dealer { 6 } else { 4 })
}

fn triggering_base(info: &AgariInfo, reason: PaoReason) -> u32 {
    let HanResult::Yakuman { items } = &info.han else {
        return 0;
    };
    items
        .iter()
        .filter(|item| {
            matches!(
                (reason, item.yakuman),
                (PaoReason::Daisangen, Yakuman::Daisangen)
                    | (PaoReason::Daisuushii, Yakuman::Daisuushii)
                    | (PaoReason::Suukantsu, Yakuman::Suukantsu)
            )
        })
        .map(|item| 8000 * u32::from(item.multiplier))
        .sum()
}

#[derive(Clone, Copy)]
enum HonbaLiability {
    None,
    DirectRinshan(Seat),
    Yakuman(Seat),
}

/// Assigns each base point to either normal payment or a pao-liable seat; honba is settled separately once.
struct LiabilityParts {
    ordinary: u32,
    covered: SeatMap<u32>,
    honba_payer: HonbaLiability,
}

fn liability_parts(mode: GameMode, winner: &WinnerDetails, scope: PaoScope) -> LiabilityParts {
    let mut ordinary = winner.info.base_points();
    let mut covered = SeatMap::filled(mode, 0);
    let mut first_yakuman_payer = None;
    let mut direct_rinshan = None;

    for liability in &winner.pao {
        if liability.reason == PaoReason::MinkanRinshan {
            direct_rinshan = Some(liability.seat);
            continue;
        }
        let part = triggering_base(&winner.info, liability.reason);
        if part > 0 {
            first_yakuman_payer.get_or_insert(liability.seat);
            ordinary = ordinary
                .checked_sub(part)
                .expect("distinct liability components");
            covered[liability.seat] += part;
        }
    }

    // 自定义规则可让多个责任原因同时成立。先保留各役满自身的责任人。
    // 直接岭上责任承接剩余自摸本金。仅有整手役满包时，余项归第一项
    // 已计价的有责役满；需要单人支付的本场同样有固定归属。
    let residual_payer = direct_rinshan.or(match scope {
        PaoScope::EntireHand => first_yakuman_payer,
        PaoScope::TriggeringYakuman => None,
    });
    if let Some(seat) = residual_payer {
        covered[seat] += ordinary;
        ordinary = 0;
    }
    LiabilityParts {
        ordinary,
        covered,
        honba_payer: match (first_yakuman_payer, direct_rinshan) {
            (Some(seat), _) => HonbaLiability::Yakuman(seat),
            (None, Some(seat)) => HonbaLiability::DirectRinshan(seat),
            (None, None) => HonbaLiability::None,
        },
    }
}

fn agari_shares(
    mode: GameMode,
    winner: Seat,
    dealer: Seat,
    source: Option<Seat>,
    parts: &LiabilityParts,
    payment: PaoRonPayment,
) -> SeatMap<u64> {
    if let Some(source) = source {
        let mut shares = SeatMap::filled(mode, 0);
        shares[source] = ron_points(parts.ordinary, dealer, winner);
        for &liable in mode.seats() {
            let amount = ron_points(parts.covered[liable], dealer, winner);
            if payment == PaoRonPayment::SplitWithSourceSeat && liable != source {
                // 荣和包牌本金来自天然役满，折半后仍是整百点。
                shares[source] += amount / 2;
                shares[liable] += amount - amount / 2;
            } else {
                shares[liable] += amount;
            }
        }
        shares
    } else {
        let mut shares = tsumo_shares(mode, parts.ordinary, dealer, winner);
        for &liable in mode.seats() {
            // 自摸包牌支付各他家分别进位后的自摸合计（三麻自动体现自摸损口径）。
            let covered = tsumo_shares(mode, parts.covered[liable], dealer, winner);
            shares[liable] += covered.values().sum::<u64>();
        }
        shares
    }
}

fn honba_shares(
    mode: GameMode,
    winner: &WinnerDetails,
    source: Option<Seat>,
    liable: HonbaLiability,
    honba: HonbaRules,
    count: u16,
    rules: &PaoRules,
) -> SeatMap<u64> {
    let mut shares = SeatMap::filled(mode, 0);
    let composite = matches!(&winner.info.han, HanResult::Yakuman { items } if items.len() > 1);
    let table = if composite {
        rules.honba.composite
    } else {
        rules.honba.single
    };
    let count = u64::from(count);
    let per_share = u64::from(honba.tsumo_per_payer) * count;

    let sole_payer = match (source, liable) {
        (None, HonbaLiability::DirectRinshan(seat)) => Some(seat),
        (None, HonbaLiability::Yakuman(seat)) if table.tsumo == TsumoHonba::Liable => Some(seat),
        (Some(_), HonbaLiability::Yakuman(seat)) if table.ron == RonHonba::Liable => Some(seat),
        (source, _) => source,
    };
    if let Some(seat) = sole_payer {
        shares[seat] = if source.is_some() {
            u64::from(honba.ron) * count
        } else {
            u64::from(mode.seat_count() - 1) * per_share
        };
    } else {
        for &seat in mode.seats() {
            if seat != winner.seat {
                shares[seat] = per_share;
            }
        }
    }
    shares
}

pub(super) struct SettlementTable<'a> {
    pub config: &'a GameConfig,
    pub dealer: Seat,
    pub honba: u16,
    pub riichi: SeatMap<bool>,
}

fn winning_riichi_sticks(
    ledger: &mut Ledger,
    winners: &[WinnerDetails],
    table: &SettlementTable<'_>,
) {
    let total = ledger.riichi_stick_points;
    if total == 0 {
        return;
    }
    let nearest = winners[0].seat;
    if winners.len() == 1 {
        ledger.award_riichi_sticks(nearest, total);
        return;
    }

    let mut awards = SeatMap::filled(table.config.mode, 0u32);
    match table.config.settlement.multi_ron_riichi_sticks {
        MultiRonRiichiSticks::NearestWinner => awards[nearest] = total,
        MultiRonRiichiSticks::SplitWholeSticks => {
            let sticks = u32::from(ledger.riichi_sticks().sticks());
            let count = winners.len() as u32;
            for (index, winner) in winners.iter().enumerate() {
                let extra = u32::from((index as u32) < sticks % count);
                awards[winner.seat] = RiichiSticks::POINTS_PER_STICK * (sticks / count + extra);
            }
        }
        MultiRonRiichiSticks::RefundThenNearest => {
            let mut remainder = total;
            for winner in winners {
                if table.riichi[winner.seat] {
                    awards[winner.seat] = 1000;
                    remainder = remainder
                        .checked_sub(1000)
                        .expect("established riichi deposit");
                }
            }
            awards[nearest] += remainder;
        }
    }
    for winner in winners {
        ledger.award_riichi_sticks(winner.seat, awards[winner.seat]);
    }
}

fn pay_agari(
    ledger: &mut Ledger,
    details: &AgariDetails,
    source: Option<Seat>,
    table: &SettlementTable<'_>,
) {
    let mode = table.config.mode;
    let rules = &table.config.settlement;
    let honba = table.honba;
    for (index, winner) in details.winners.iter().enumerate() {
        let parts = liability_parts(mode, winner, rules.pao.scope);
        let shares = agari_shares(
            mode,
            winner.seat,
            table.dealer,
            source,
            &parts,
            rules.pao.ron_payment,
        );
        ledger.collect_shares(winner.seat, shares, TransferReason::Agari);
        if honba > 0 && (index == 0 || rules.multi_ron_honba == MultiRonHonba::EachWinner) {
            if let Some(honba_rules) = rules.honba {
                let shares = honba_shares(
                    mode,
                    winner,
                    source,
                    parts.honba_payer,
                    honba_rules,
                    honba,
                    &rules.pao,
                );
                ledger.collect_shares(winner.seat, shares, TransferReason::Honba);
            }
        }
    }
    winning_riichi_sticks(ledger, &details.winners, table);
}

fn pay_noten(ledger: &mut Ledger, tenpai: &SeatMap<bool>, pool: u32) {
    let n = tenpai.len() as u32;
    let ready = tenpai.values().filter(|&&yes| yes).count() as u32;
    if ready == 0 || ready == n || pool == 0 {
        return;
    }
    // 先分别算准每家的应收、应付，再按座次配对。两听两不听时不产生
    // “每个不听者给每个听者 750 点”这样的中间转账。
    let mut credits = tenpai.map(|yes| if yes { pool / ready } else { 0 });
    for &payer in tenpai.seats().iter().filter(|&&seat| !tenpai[seat]) {
        let mut debt = pool / (n - ready);
        for &recipient in tenpai.seats() {
            let amount = debt.min(credits[recipient]);
            if amount > 0 {
                ledger.pay(payer, recipient, u64::from(amount), TransferReason::Noten);
                credits[recipient] -= amount;
                debt -= amount;
            }
        }
        debug_assert_eq!(debt, 0);
    }
}

fn pay_exhaustive(
    ledger: &mut Ledger,
    dealer: Seat,
    tenpai: &SeatMap<bool>,
    nagashi_mangan: &SeatMap<bool>,
    pool: u32,
) {
    let mode = tenpai.mode();
    if nagashi_mangan.values().any(|&yes| yes) {
        // 每位达成者分别收一份满贯自摸。此项替代听牌料，供托留桌。
        for &winner in mode.seats().iter().filter(|&&seat| nagashi_mangan[seat]) {
            ledger.collect_shares(
                winner,
                tsumo_shares(mode, 2000, dealer, winner),
                TransferReason::NagashiMangan,
            );
        }
    } else {
        pay_noten(ledger, tenpai, pool);
    }
}

fn order_by_points(points: &SeatMap<i32>) -> SeatMap<Seat> {
    let mut order = SeatMap::from_fn(points.mode(), |seat| seat);
    order
        .as_mut_slice()
        .sort_by_key(|&seat| (Reverse(points[seat]), seat.index()));
    order
}

fn dealer_first(dealer: Seat, points: &SeatMap<i32>, ties: RankTies) -> bool {
    let first = order_by_points(points).as_slice()[0];
    match ties {
        RankTies::SeatOrder => first == dealer,
        RankTies::Share(_) => points[dealer] == points[first],
    }
}

fn next_round(
    config: &GameConfig,
    (round_wind, kyoku, honba): (TileType, u8, u16),
    reason: &EndReason,
    points: &SeatMap<i32>,
) -> Option<(TileType, u8, u16)> {
    let mode = config.mode;
    let max_kyoku = mode.seat_count();
    let end = &config.end;
    let busted = points.values().any(|&p| match end.tobi {
        Tobi::Disabled => false,
        Tobi::BelowZero => p < 0,
        Tobi::ZeroOrBelow => p <= 0,
    });
    if busted {
        return None;
    }

    let dealer = mode.seats()[usize::from(kyoku - 1)];
    let (repeat, stop, draw) = match reason {
        EndReason::Tsumo { winner } => (
            end.repeat_on_dealer_agari && *winner == dealer,
            end.last_dealer.on_agari,
            false,
        ),
        EndReason::Ron { winners, .. } => (
            end.repeat_on_dealer_agari && winners.contains(&dealer),
            end.last_dealer.on_agari,
            false,
        ),
        EndReason::ExhaustiveDraw { tenpai, .. } => {
            let ready = tenpai[dealer];
            let repeat = match end.exhaustive_repeat {
                DealerRepeat::Disabled => false,
                DealerRepeat::IfTenpai => ready,
                DealerRepeat::Always => true,
            };
            (
                repeat,
                if ready {
                    end.last_dealer.on_tenpai
                } else {
                    DealerStop::Disabled
                },
                true,
            )
        }
        EndReason::AbortiveDraw(_) => (end.repeat_on_abortive_draw, DealerStop::Disabled, true),
    };

    let nominal_last = match config.length {
        GameLength::Tonpuu => TileType::EAST,
        GameLength::Hanchan => TileType::SOUTH,
    };
    let wind = round_wind.ordinal();
    let extension = wind > nominal_last.ordinal();
    let all_last = extension || (round_wind == nominal_last && kyoku == max_kyoku);
    let at_target = |p: i32| end.target_points.is_some_and(|target| p >= target);
    let reached = points.values().copied().any(at_target);

    // 先处理连庄权。延长场每局都按末局处理；中途流局不会触发和牌止或听牌止。
    if repeat && all_last && dealer_first(dealer, points, config.ranking.ties) {
        let stop_here = match stop {
            DealerStop::Disabled => false,
            DealerStop::First => true,
            DealerStop::FirstAtTarget => at_target(points[dealer]),
        };
        if stop_here {
            return None;
        }
    }

    // 仅在确实要建立下一局时增加本场。
    let next_honba = || {
        if config.settlement.honba.is_some() && (repeat || draw) {
            honba
                .checked_add(1)
                .expect("honba exceeds RoundState range")
        } else {
            0
        }
    };
    if repeat {
        return Some((round_wind, kyoku, next_honba()));
    }
    if extension && reached {
        return None;
    }
    if kyoku < max_kyoku {
        return Some((round_wind, kyoku + 1, next_honba()));
    }
    if extension || (round_wind == nominal_last && (!end.extend_one_wind || reached)) {
        return None;
    }

    let next_wind = TileType::from_suit_ordinal(Suit::Wind, wind + 1).expect("next scheduled wind");
    Some((next_wind, 1, next_honba()))
}

fn exact(numerator: i64, denominator: u32) -> ExactPoints {
    let mut a = numerator.unsigned_abs();
    let mut b = u64::from(denominator);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    // 所有分母是 1..=4 的并列人数，最大公约数也在该范围内。
    ExactPoints {
        numerator: numerator / a as i64,
        denominator: NonZeroU32::new(denominator / a as u32).expect("positive denominator"),
    }
}

fn add_integer(value: ExactPoints, points: i64) -> ExactPoints {
    // 已约分的分数加上整数，仍为最简分数。
    ExactPoints {
        numerator: value.numerator + points * i64::from(value.denominator.get()),
        denominator: value.denominator,
    }
}

fn final_riichi_sticks(ledger: &mut Ledger, first: &[Seat], rule: FinalRiichiSticks) -> u32 {
    let pot = ledger.riichi_stick_points;
    let count = first.len() as u32;
    match rule {
        FinalRiichiSticks::LeaveOnTable => {}
        FinalRiichiSticks::FirstBySeat => ledger.award_riichi_sticks(first[0], pot),
        FinalRiichiSticks::ShareFirst(RiichiStickSplit::ByStick) => {
            let sticks = u32::from(ledger.riichi_sticks().sticks());
            for (index, &seat) in first.iter().enumerate() {
                let hundreds_per_stick = 10 / count + u32::from((index as u32) < 10 % count);
                ledger.award_riichi_sticks(seat, sticks * (100 * hundreds_per_stick));
            }
        }
        FinalRiichiSticks::ShareFirst(RiichiStickSplit::RoundDown) => {
            for &seat in first {
                ledger.award_riichi_sticks(seat, pot / count);
            }
            // 不足一点的各份合计成为尾差。账面上只记一次，不再作为留桌供托。
            return std::mem::take(&mut ledger.riichi_stick_points);
        }
    }
    0
}

fn placement_row<'a>(placement: &'a PlacementBonus, final_points: &SeatMap<i32>) -> &'a [i32] {
    match placement {
        PlacementBonus::Fixed(row) => row.as_slice(),
        PlacementBonus::ByFloatingCount {
            threshold,
            by_count,
        } => {
            let floating = final_points
                .values()
                .filter(|&&points| points >= *threshold)
                .count();
            by_count
                .row(floating)
                .expect("floating count within table bounds")
        }
    }
}

fn finish_game(ledger: &mut Ledger, config: &GameConfig) -> GameResult {
    let mode = config.mode;
    let before = ledger.balances();
    let order = order_by_points(&before);
    let order_slice = order.as_slice();
    let top = before[order_slice[0]];
    let first_count = order_slice
        .iter()
        .take_while(|&&seat| before[seat] == top)
        .count();

    let rounding_remainder = final_riichi_sticks(
        ledger,
        &order_slice[..first_count],
        config.end.final_riichi_sticks,
    );
    let points = ledger.balances();
    let row = placement_row(&config.ranking.placement, &points);
    let zero = exact(0, 1);
    let mut rankings = SeatMap::filled(
        mode,
        SeatRanking {
            place: 0,
            placement_bonus: zero,
            score: zero,
        },
    );

    let mut start = 0;
    while start < order_slice.len() {
        let mut end = start + 1;
        if matches!(config.ranking.ties, RankTies::Share(_)) {
            while end < order_slice.len() && before[order_slice[end]] == before[order_slice[start]]
            {
                end += 1;
            }
        }
        let count = (end - start) as u32;
        let total: i64 = row[start..end].iter().copied().map(i64::from).sum();

        for (offset, &seat) in order_slice[start..end].iter().enumerate() {
            let bonus = match config.ranking.ties {
                RankTies::SeatOrder => exact(i64::from(row[start]), 1),
                RankTies::Share(TieRemainder::Exact) => exact(total, count),
                RankTies::Share(TieRemainder::SeatOrder) => {
                    // 以百点为单位。含负数时仍让起家顺较早者得到较高的一份。
                    let units = total / 100;
                    let divisor = i64::from(count);
                    let extra = i64::from((offset as i64) < units.rem_euclid(divisor));
                    exact(100 * (units.div_euclid(divisor) + extra), 1)
                }
            };
            let raw_score = i64::from(points[seat]) - i64::from(config.ranking.return_points);
            rankings[seat] = SeatRanking {
                place: start as u8 + 1,
                placement_bonus: bonus,
                score: add_integer(bonus, raw_score),
            };
        }
        start = end;
    }

    GameResult {
        points,
        unallocated_riichi_sticks: ledger.riichi_sticks(),
        rounding_remainder,
        rankings,
    }
}

fn revealed_hands(view: &RoundView<'_>, reason: &EndReason) -> SeatMap<Option<Hand>> {
    let mode = view.mode();
    let mut hands = SeatMap::from_fn(mode, |_| None);
    match reason {
        EndReason::Tsumo { winner } => {
            hands[*winner] = Some(view.players[*winner].hand.clone());
        }
        EndReason::Ron { winners, .. } => {
            for &seat in winners {
                hands[seat] = Some(view.players[seat].hand.clone());
            }
        }
        EndReason::ExhaustiveDraw { tenpai, .. } => {
            for &seat in mode.seats() {
                if tenpai[seat] {
                    hands[seat] = Some(view.players[seat].hand.clone());
                }
            }
        }
        EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { seat }) => {
            let mut hand = view.players[*seat].hand.clone();
            if let Phase::Action(ActionPhase {
                turn: ActionTurn::AfterDraw { drawn_tile, .. },
                ..
            }) = view.phase
            {
                let _ = hand.insert(*drawn_tile);
            }
            hands[*seat] = Some(hand);
        }
        EndReason::AbortiveDraw(AbortReason::FourRiichi) => {
            for &seat in mode.seats() {
                hands[seat] = Some(view.players[seat].hand.clone());
            }
        }
        EndReason::AbortiveDraw(AbortReason::TripleRon { claimants }) => {
            for &seat in claimants {
                hands[seat] = Some(view.players[seat].hand.clone());
            }
        }
        EndReason::AbortiveDraw(AbortReason::FourWindDiscards | AbortReason::FourKans) => {}
    }
    hands
}

pub(super) fn settle(
    state: &GameState,
    reason: &EndReason,
    mut agari: Option<AgariDetails>,
) -> EndResult {
    let GameStage::InRound(round) = &state.stage else {
        unreachable!("round settlement")
    };
    let view = state
        .round_view()
        .expect("settlement requires an active table");
    let mode = state.config.mode;
    let revealed_hands = revealed_hands(&view, reason);
    let mut ledger = Ledger::new(state.points, state.riichi_sticks);

    let table = SettlementTable {
        config: &state.config,
        dealer: view.dealer,
        honba: round.honba,
        riichi: SeatMap::from_fn(mode, |seat| view.players[seat].riichi.is_active()),
    };
    settle_payments(&mut ledger, reason, agari.as_mut(), &table);
    let position = (round.round_wind, round.kyoku, round.honba);
    let continuation = round_continuation(&mut ledger, &state.config, position, reason);

    EndResult {
        agari,
        revealed_hands,
        points_after: ledger.balances(),
        riichi_sticks_after: ledger.riichi_sticks(),
        transfers: ledger.transfers,
        continuation,
    }
}

fn settle_payments(
    ledger: &mut Ledger,
    reason: &EndReason,
    agari: Option<&mut AgariDetails>,
    table: &SettlementTable<'_>,
) {
    match reason {
        EndReason::Tsumo { .. } => pay_agari(ledger, agari.expect("tsumo details"), None, table),
        EndReason::Ron { source_seat, .. } => {
            let details = agari.expect("ron details");
            details
                .winners
                .sort_by_key(|w| w.seat.distance_from_in(*source_seat, table.config.mode));
            pay_agari(ledger, details, Some(*source_seat), table);
        }
        EndReason::ExhaustiveDraw {
            tenpai,
            nagashi_mangan,
        } => {
            pay_exhaustive(
                ledger,
                table.dealer,
                tenpai,
                nagashi_mangan,
                table.config.settlement.noten_pool,
            );
        }
        EndReason::AbortiveDraw(_) => {}
    }
}

fn round_continuation(
    ledger: &mut Ledger,
    config: &GameConfig,
    position: (TileType, u8, u16),
    reason: &EndReason,
) -> RoundContinuation {
    match next_round(config, position, reason, &ledger.balances()) {
        Some((round_wind, kyoku, honba)) => RoundContinuation::NextRound {
            round_wind,
            kyoku,
            honba,
        },
        None => RoundContinuation::Finished(Box::new(finish_game(ledger, config))),
    }
}

#[cfg(feature = "record")]
pub(crate) struct RecalculatedSettlement {
    pub transfers: Vec<PointTransfer>,
    pub before_final_award: SeatMap<i32>,
    pub points_after: SeatMap<i32>,
    pub riichi_sticks_after: RiichiSticks,
    pub continuation: RoundContinuation,
    pub agari: Option<AgariDetails>,
}

#[cfg(feature = "record")]
pub(super) fn recalculate(
    table: &SettlementTable<'_>,
    position: (TileType, u8, u16),
    points: SeatMap<i32>,
    riichi_sticks: RiichiSticks,
    reason: &EndReason,
    mut agari: Option<AgariDetails>,
) -> Option<RecalculatedSettlement> {
    if position.1 == 0
        || usize::from(position.1) > table.config.mode.player_count()
        || position.2 == u16::MAX
        || table.config.mode.seats()[usize::from(position.1 - 1)] != table.dealer
        || table.config.settlement.honba.is_some_and(|honba| {
            let largest_payment = u64::from(honba.ron).max(
                u64::from(honba.tsumo_per_payer) * u64::from(table.config.mode.seat_count() - 1),
            );
            largest_payment * u64::from(table.honba) > u64::from(u32::MAX)
        })
        || (table.config.settlement.multi_ron_riichi_sticks
            == MultiRonRiichiSticks::RefundThenNearest
            && agari.as_ref().is_some_and(|a| {
                a.winners.len() > 1
                    && a.winners.iter().filter(|w| table.riichi[w.seat]).count()
                        > usize::from(riichi_sticks.sticks())
            }))
    {
        return None;
    }

    let mut ledger = Ledger::new(points, riichi_sticks);
    settle_payments(&mut ledger, reason, agari.as_mut(), table);
    if !ledger.balances_fit() {
        return None;
    }
    let before_final_award = ledger.balances();
    let continuation = match next_round(table.config, position, reason, &before_final_award) {
        Some((round_wind, kyoku, honba)) => RoundContinuation::NextRound {
            round_wind,
            kyoku,
            honba,
        },
        None => {
            if table.config.end.final_riichi_sticks != FinalRiichiSticks::LeaveOnTable
                && ledger
                    .points
                    .values()
                    .any(|&p| p + i64::from(ledger.riichi_stick_points) > i64::from(i32::MAX))
            {
                return None;
            }
            RoundContinuation::Finished(Box::new(finish_game(&mut ledger, table.config)))
        }
    };
    Some(RecalculatedSettlement {
        before_final_award,
        points_after: ledger.balances(),
        riichi_sticks_after: ledger.riichi_sticks(),
        transfers: ledger.transfers,
        agari,
        continuation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithm::{
        AgariCandidate, AgariShape, AgariTilePlacement, ClosedGroup, DoraHan, FuResult, Yaku,
        YakuItem, YakumanItem,
    };
    use crate::core::{Discard, DiscardKind, MeldRef};
    use crate::engine::test_support::{ankan, player, playing, playing_sanma, set_player, tile};
    use crate::rules::{FloatingBonus, HonbaPayers, PlacementRow, TenpaiTiles, UraDora};

    const EAST: Seat = Seat::EAST;
    const SOUTH: Seat = Seat::SOUTH;
    const WEST: Seat = Seat::WEST;
    const NORTH: Seat = Seat::NORTH;

    fn round(state: &GameState) -> &RoundState {
        let GameStage::InRound(round) = &state.stage else {
            unreachable!()
        };
        round
    }

    fn position(state: &mut GameState, wind: TileType, kyoku: u8, honba: u16) {
        let GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        round.round_wind = wind;
        round.kyoku = kyoku;
        round.honba = honba;
    }

    fn pon(kind: TileType, from: Seat) -> Meld {
        Meld::Pon {
            tiles: [tile(kind, 0), tile(kind, 1)],
            called: tile(kind, 2),
            from,
        }
    }

    fn kakan(kind: TileType, from: Seat) -> Meld {
        Meld::Kakan {
            tiles: [tile(kind, 0), tile(kind, 1)],
            called: tile(kind, 2),
            from,
            added: tile(kind, 3),
        }
    }

    fn minkan(kind: TileType, from: Seat) -> Meld {
        Meld::Minkan {
            tiles: [tile(kind, 0), tile(kind, 1), tile(kind, 2)],
            called: tile(kind, 3),
            from,
        }
    }

    // 支付单测以 algorithm 已确认的基本点作为输入。下方另有从实体牌
    // 调用 agari_details、再把同一份结果交给 settle 的集成测试。
    fn ordinary_info() -> AgariInfo {
        AgariInfo {
            candidate: AgariCandidate {
                shape: AgariShape::Standard {
                    pair: TileType::WEST,
                    groups: vec![
                        ClosedGroup::Sequence(TileType::MAN_1),
                        ClosedGroup::Sequence(TileType::MAN_4),
                        ClosedGroup::Sequence(TileType::PIN_2),
                        ClosedGroup::Sequence(TileType::SOU_6),
                    ],
                },
                placement: AgariTilePlacement::Group(3),
            },
            scoring_tile: None,
            han: HanResult::Regular {
                yaku: vec![YakuItem {
                    yaku: Yaku::Pinfu,
                    han: 1,
                }],
                dora: DoraHan::default(),
            },
            fu: FuResult::Calculated {
                items: vec![],
                raw: 30,
                rounded: 30,
            },
            base_points: 240,
        }
    }

    fn mangan_info() -> AgariInfo {
        AgariInfo {
            base_points: 2000,
            ..ordinary_info()
        }
    }

    fn natural(items: &[(Yakuman, u8)]) -> AgariInfo {
        AgariInfo {
            base_points: items.iter().map(|&(_, n)| 8000 * u32::from(n)).sum(),
            han: HanResult::Yakuman {
                items: items
                    .iter()
                    .map(|&(yakuman, multiplier)| YakumanItem {
                        yakuman,
                        multiplier,
                    })
                    .collect(),
            },
            fu: FuResult::NotApplicable,
            ..ordinary_info()
        }
    }

    fn winner(seat: Seat, info: AgariInfo, pao: Vec<PaoLiability>) -> WinnerDetails {
        WinnerDetails {
            seat,
            method: AgariMethod::Ron,
            info,
            pao,
        }
    }

    fn liable(seat: Seat, reason: PaoReason) -> PaoLiability {
        PaoLiability { seat, reason }
    }

    fn ron(state: &GameState, source: Seat, winners: Vec<WinnerDetails>) -> EndResult {
        let seats = winners.iter().map(|w| w.seat).collect();
        settle(
            state,
            &EndReason::Ron {
                winners: seats,
                source_seat: source,
            },
            Some(AgariDetails {
                winning_tile: tile(TileType::SOU_8, 2),
                source: AgariSource::Discard(super::super::DiscardRef {
                    seat: source,
                    discard_index: 0,
                }),
                winners,
                ura_indicators: vec![],
            }),
        )
    }

    fn tsumo(state: &GameState, mut w: WinnerDetails) -> EndResult {
        w.method = if w.pao.iter().any(|p| p.reason == PaoReason::MinkanRinshan) {
            AgariMethod::Rinshan
        } else {
            AgariMethod::Tsumo
        };
        let seat = w.seat;
        settle(
            state,
            &EndReason::Tsumo { winner: seat },
            Some(AgariDetails {
                winning_tile: tile(TileType::SOU_8, 2),
                source: AgariSource::Draw { seat },
                winners: vec![w],
                ura_indicators: vec![],
            }),
        )
    }

    fn sum_from(result: &EndResult, reason: TransferReason, from: Seat) -> u32 {
        result
            .transfers
            .iter()
            .filter(|t| t.reason == reason && t.from == PointAccount::Seat(from))
            .map(|t| t.points)
            .sum()
    }

    fn shares(result: &EndResult, reason: TransferReason) -> SeatMap<u32> {
        SeatMap::from_fn(result.points_after.mode(), |seat| {
            sum_from(result, reason, seat)
        })
    }

    fn awards(result: &EndResult) -> SeatMap<u32> {
        SeatMap::from_fn(result.points_after.mode(), |seat| {
            result
                .transfers
                .iter()
                .filter(|t| {
                    t.from == PointAccount::RiichiSticks && t.to == PointAccount::Seat(seat)
                })
                .map(|t| t.points)
                .sum()
        })
    }

    fn assert_conserved(state: &GameState, result: &EndResult) {
        let total = |points: SeatMap<i32>, pot: RiichiSticks| {
            points.values().copied().map(i64::from).sum::<i64>() + i64::from(pot.points())
        };
        let remainder = match &result.continuation {
            RoundContinuation::Finished(g) => {
                assert_eq!(g.points, result.points_after);
                assert_eq!(g.unallocated_riichi_sticks, result.riichi_sticks_after);
                g.rounding_remainder
            }
            _ => 0,
        };
        assert_eq!(
            total(state.points, state.riichi_sticks),
            total(result.points_after, result.riichi_sticks_after) + i64::from(remainder)
        );

        let mut points = state.points.map(i64::from);
        let mut pot = i64::from(state.riichi_sticks.points());
        for t in &result.transfers {
            assert!(t.points > 0);
            assert_ne!(t.from, t.to);
            match t.from {
                PointAccount::Seat(s) => points[s] -= i64::from(t.points),
                PointAccount::RiichiSticks => pot -= i64::from(t.points),
            }
            match t.to {
                PointAccount::Seat(s) => points[s] += i64::from(t.points),
                PointAccount::RiichiSticks => pot += i64::from(t.points),
            }
        }
        assert_eq!(points, result.points_after.map(i64::from));
        assert_eq!(
            pot,
            i64::from(result.riichi_sticks_after.points()) + i64::from(remainder)
        );
    }

    fn solvent_state() -> GameState {
        let mut state = playing();
        state.points = SeatMap::filled(GameMode::FourPlayer, 200_000);
        state.config.end.tobi = Tobi::Disabled;
        state
    }

    #[test]
    fn hundred_point_rounding_and_honba_are_separate_transfers() {
        let mut state = solvent_state();
        position(&mut state, TileType::EAST, 1, 2);
        state.config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);

        let result = tsumo(&state, winner(SOUTH, ordinary_info(), vec![]));
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_four([500, 0, 300, 300])
        );
        assert_eq!(
            shares(&result, TransferReason::Honba),
            SeatMap::new_four([200, 0, 200, 200])
        );
        assert_conserved(&state, &result);

        let result = tsumo(&state, winner(EAST, ordinary_info(), vec![]));
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_four([0, 500, 500, 500])
        );
        assert_eq!(
            shares(&result, TransferReason::Honba),
            SeatMap::new_four([0, 200, 200, 200])
        );

        for (seat, expected) in [(SOUTH, 1000), (EAST, 1500)] {
            let result = ron(&state, NORTH, vec![winner(seat, ordinary_info(), vec![])]);
            assert_eq!(
                shares(&result, TransferReason::Agari),
                SeatMap::new_four([0, 0, 0, expected])
            );
            assert_eq!(
                shares(&result, TransferReason::Honba),
                SeatMap::new_four([0, 0, 0, 600])
            );
            assert_conserved(&state, &result);
        }
    }

    #[test]
    fn sanma_tsumo_loss_honba_noten_pao_and_three_kyoku_rotation() {
        let mut state = playing_sanma();
        state.points = SeatMap::filled(GameMode::ThreePlayer, 100_000);
        state.config.end.tobi = Tobi::Disabled;
        position(&mut state, TileType::EAST, 1, 2);

        // 子家满贯自摸：亲 4000 / 子 2000（合计 6000，自摸损），本场各 200（合计 400）。
        let result = tsumo(&state, winner(SOUTH, mangan_info(), vec![]));
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_three([4000, 0, 2000])
        );
        assert_eq!(
            shares(&result, TransferReason::Honba),
            SeatMap::new_three([200, 0, 200])
        );
        assert_conserved(&state, &result);

        // 亲家满贯自摸：两子各 4000（合计 8000）。
        let result = tsumo(&state, winner(EAST, mangan_info(), vec![]));
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_three([0, 4000, 4000])
        );
        assert_eq!(
            shares(&result, TransferReason::Honba),
            SeatMap::new_three([0, 200, 200])
        );
        assert_conserved(&state, &result);

        // 三麻荣和本场：每本场 200（2 本场 = 400）。
        let result = ron(&state, WEST, vec![winner(SOUTH, mangan_info(), vec![])]);
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_three([0, 0, 8000])
        );
        assert_eq!(
            shares(&result, TransferReason::Honba),
            SeatMap::new_three([0, 0, 400])
        );
        assert_conserved(&state, &result);

        // 三麻役满包牌自摸：子家自摸损总计 24000，亲家自摸损总计 32000，本场全包 400。
        let pao_child = tsumo(
            &state,
            winner(
                SOUTH,
                natural(&[(Yakuman::Daisangen, 1)]),
                vec![liable(WEST, PaoReason::Daisangen)],
            ),
        );
        assert_eq!(
            shares(&pao_child, TransferReason::Agari),
            SeatMap::new_three([0, 0, 24_000])
        );
        assert_eq!(
            shares(&pao_child, TransferReason::Honba),
            SeatMap::new_three([0, 0, 400])
        );
        assert_conserved(&state, &pao_child);

        let pao_dealer = tsumo(
            &state,
            winner(
                EAST,
                natural(&[(Yakuman::Daisangen, 1)]),
                vec![liable(WEST, PaoReason::Daisangen)],
            ),
        );
        assert_eq!(
            shares(&pao_dealer, TransferReason::Agari),
            SeatMap::new_three([0, 0, 32_000])
        );
        assert_conserved(&state, &pao_dealer);

        // 三麻 2000 点听牌料覆盖全部 8 种听牌掩码，以及流局满贯（自摸损）。
        for mask in 0u8..8 {
            let tenpai = SeatMap::new_three([mask & 1 != 0, mask & 2 != 0, mask & 4 != 0]);
            let reason = EndReason::ExhaustiveDraw {
                tenpai,
                nagashi_mangan: SeatMap::filled(GameMode::ThreePlayer, false),
            };
            let result = settle(&state, &reason, None);
            let count = mask.count_ones() as i32;
            for &seat in GameMode::ThreePlayer.seats() {
                let delta = if count == 0 || count == 3 {
                    0
                } else if tenpai[seat] {
                    2000 / count
                } else {
                    -2000 / (3 - count)
                };
                assert_eq!(result.points_after[seat] - state.points[seat], delta);
            }
            assert_conserved(&state, &result);
        }

        // 三麻三局一风场：南三局无人达 40000 进入西一局，西三局结束。
        let mut ext = playing_sanma();
        ext.points = SeatMap::new_three([39_900, 35_100, 30_000]);
        ext.config.end.exhaustive_repeat = DealerRepeat::Disabled;
        let draw = EndReason::ExhaustiveDraw {
            tenpai: SeatMap::filled(GameMode::ThreePlayer, false),
            nagashi_mangan: SeatMap::filled(GameMode::ThreePlayer, false),
        };
        position(&mut ext, TileType::SOUTH, 3, 0);
        assert_eq!(
            settle(&ext, &draw, None).continuation,
            RoundContinuation::NextRound {
                round_wind: TileType::WEST,
                kyoku: 1,
                honba: 1
            }
        );
        position(&mut ext, TileType::WEST, 3, 0);
        let ended = settle(&ext, &draw, None);
        let RoundContinuation::Finished(game) = &ended.continuation else {
            panic!("finished")
        };
        assert_eq!(
            game.rankings.map(|r| r.place),
            SeatMap::new_three([1, 2, 3])
        );
        assert_eq!(
            game.rankings[EAST].score,
            exact(39_900 - 35_000 + 15_000, 1)
        );
    }

    #[test]
    fn dragons_and_winds_use_original_call_order_and_the_final_feeder() {
        let dragons = [TileType::HAKU, TileType::HATSU, TileType::CHUN];
        let p = player(
            "",
            vec![
                ankan(dragons[0]),
                kakan(dragons[1], EAST),
                minkan(dragons[2], WEST),
            ],
            vec![],
        );
        assert_eq!(
            final_set_feeder(&p.melds, Suit::Dragon, 3, PaoPriorSets::CalledOnly),
            None
        );
        assert_eq!(
            final_set_feeder(&p.melds, Suit::Dragon, 3, PaoPriorSets::IncludeAnkan),
            Some(WEST)
        );
        let p = player(
            "",
            vec![
                pon(dragons[0], NORTH),
                kakan(dragons[1], EAST),
                pon(dragons[2], WEST),
            ],
            vec![],
        );
        assert_eq!(
            final_set_feeder(&p.melds, Suit::Dragon, 3, PaoPriorSets::CalledOnly),
            Some(WEST)
        );

        let p = player(
            "",
            vec![
                ankan(TileType::EAST),
                pon(TileType::SOUTH, EAST),
                kakan(TileType::WEST, SOUTH),
                minkan(TileType::NORTH, NORTH),
            ],
            vec![],
        );
        assert_eq!(
            final_set_feeder(&p.melds, Suit::Wind, 4, PaoPriorSets::CalledOnly),
            None
        );
        assert_eq!(
            final_set_feeder(&p.melds, Suit::Wind, 4, PaoPriorSets::IncludeAnkan),
            Some(NORTH)
        );
        let p = player(
            "",
            vec![
                pon(TileType::EAST, WEST),
                kakan(TileType::SOUTH, EAST),
                minkan(TileType::WEST, SOUTH),
                ankan(TileType::NORTH),
            ],
            vec![],
        );
        assert_eq!(
            final_set_feeder(&p.melds, Suit::Wind, 4, PaoPriorSets::IncludeAnkan),
            None
        );
    }

    #[test]
    fn real_tiles_flow_through_agari_details_and_settlement() {
        let mut state = solvent_state();
        // 保留發的原位加杠及其来源。把不在和家手中的实体牌换入首张指示牌位置。
        let crate::engine::GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        let crate::engine::RoundPlay::Playing { wall, .. } = &mut round.play else {
            unreachable!()
        };
        let mut wire = serde_json::to_value(&*wall).unwrap();
        wire["tiles"].as_array_mut().unwrap().swap(89, 131);
        *wall = serde_json::from_value(wire).unwrap();
        state.config.agari.stack_yakuman = true;
        state.config.settlement.pao.daisangen = true;
        state.config.settlement.pao.prior_sets = PaoPriorSets::CalledOnly;
        state.config.settlement.pao.ron_payment = PaoRonPayment::SplitWithSourceSeat;
        set_player(
            &mut state,
            SOUTH,
            player(
                "123m1p",
                vec![
                    pon(TileType::HAKU, EAST),
                    kakan(TileType::HATSU, NORTH),
                    pon(TileType::CHUN, WEST),
                ],
                vec![],
            ),
        );
        let source = AgariSource::Discard(super::super::DiscardRef {
            seat: NORTH,
            discard_index: 7,
        });
        let tile = tile(TileType::PIN_1, 3);
        let details = agari_details(
            &state.round_view().unwrap(),
            source,
            tile,
            &[(SOUTH, AgariMethod::Ron)],
            None,
        );
        assert_eq!(details.winning_tile, tile);
        assert_eq!(details.source, source);
        assert_eq!(details.winners[0].info.base_points(), 8000);
        assert_eq!(
            details.winners[0].pao,
            vec![liable(WEST, PaoReason::Daisangen)]
        );
        let result = settle(
            &state,
            &EndReason::Ron {
                winners: vec![SOUTH],
                source_seat: NORTH,
            },
            Some(details),
        );
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_four([0, 0, 16_000, 16_000])
        );
        assert_conserved(&state, &result);
    }

    #[test]
    fn multi_ron_reveals_one_shared_ura_prefix_including_a_miss() {
        let mut state = solvent_state();
        state.config.agari.ura_dora = UraDora::AllRevealed;
        let mut p = player("123m456m789m46p11z", vec![], vec![]);
        p.riichi = RiichiState::Active {
            kind: RiichiKind::Normal,
            ippatsu: false,
            declaration: 0,
        };
        set_player(&mut state, SOUTH, p);
        set_player(
            &mut state,
            WEST,
            player("123s456s789s34p22z", vec![], vec![]),
        );
        let view = state.round_view().unwrap();
        let expected = view.wall.ura_indicator(0).unwrap();
        let details = agari_details(
            &view,
            AgariSource::Discard(super::super::DiscardRef {
                seat: EAST,
                discard_index: 2,
            }),
            tile(TileType::PIN_5, 3),
            &[(SOUTH, AgariMethod::Ron), (WEST, AgariMethod::Ron)],
            None,
        );
        assert_eq!(details.ura_indicators, vec![expected]);
        assert_eq!(details.winners.len(), 2);
        for w in details.winners {
            let HanResult::Regular { dora, .. } = w.info.han else {
                unreachable!()
            };
            assert_eq!(dora.ura, 0);
        }
    }

    #[test]
    fn yakuman_scope_ron_split_and_same_source_are_accounted_per_winner() {
        let mut state = solvent_state();
        let w = || {
            winner(
                SOUTH,
                natural(&[(Yakuman::Daisangen, 1), (Yakuman::Tsuuiisou, 1)]),
                vec![liable(WEST, PaoReason::Daisangen)],
            )
        };
        state.config.settlement.pao = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Hanchan)
            .settlement
            .pao;
        assert_eq!(state.config.settlement.pao.scope, PaoScope::EntireHand);
        state.config.settlement.pao.ron_payment = PaoRonPayment::SplitWithSourceSeat;
        assert_eq!(
            shares(&ron(&state, NORTH, vec![w()]), TransferReason::Agari),
            SeatMap::new_four([0, 0, 32_000, 32_000])
        );

        state.config.settlement.pao = GameConfig::m_league().settlement.pao;
        assert_eq!(
            state.config.settlement.pao.scope,
            PaoScope::TriggeringYakuman
        );
        state.config.settlement.pao.ron_payment = PaoRonPayment::SplitWithSourceSeat;
        let result = ron(&state, NORTH, vec![w()]);
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_four([0, 0, 16_000, 48_000])
        );
        assert_conserved(&state, &result);
        let result = tsumo(&state, w());
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_four([16_000, 0, 40_000, 8000])
        );

        state.config.settlement.pao.ron_payment = PaoRonPayment::LiablePaysAll;
        assert_eq!(
            shares(&ron(&state, NORTH, vec![w()]), TransferReason::Agari),
            SeatMap::new_four([0, 0, 32_000, 32_000])
        );
        for method in [
            PaoRonPayment::LiablePaysAll,
            PaoRonPayment::SplitWithSourceSeat,
        ] {
            state.config.settlement.pao.ron_payment = method;
            let result = ron(&state, WEST, vec![w()]);
            assert_eq!(
                shares(&result, TransferReason::Agari),
                SeatMap::new_four([0, 0, 64_000, 0])
            );
            assert_eq!(
                result
                    .transfers
                    .iter()
                    .filter(|t| t.reason == TransferReason::Agari)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn one_double_yakuman_uses_single_honba_and_composites_use_configured_table() {
        let mut state = solvent_state();
        position(&mut state, TileType::EAST, 1, 2);
        state.config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);
        let single = || {
            winner(
                SOUTH,
                natural(&[(Yakuman::Daisuushii, 2)]),
                vec![liable(WEST, PaoReason::Daisuushii)],
            )
        };
        let composite = || {
            winner(
                SOUTH,
                natural(&[(Yakuman::Daisuushii, 1), (Yakuman::Tsuuiisou, 1)]),
                vec![liable(WEST, PaoReason::Daisuushii)],
            )
        };

        state.config.settlement.pao.honba.single = HonbaPayers {
            tsumo: TsumoHonba::Liable,
            ron: RonHonba::SourceSeat,
        };
        state.config.settlement.pao.honba.composite = HonbaPayers {
            tsumo: TsumoHonba::AllOpponents,
            ron: RonHonba::Liable,
        };
        assert_eq!(
            shares(&tsumo(&state, single()), TransferReason::Honba),
            SeatMap::new_four([0, 0, 600, 0])
        );
        assert_eq!(
            shares(&ron(&state, NORTH, vec![single()]), TransferReason::Honba),
            SeatMap::new_four([0, 0, 0, 600])
        );
        assert_eq!(
            shares(&tsumo(&state, composite()), TransferReason::Honba),
            SeatMap::new_four([200, 0, 200, 200])
        );
        assert_eq!(
            shares(
                &ron(&state, NORTH, vec![composite()]),
                TransferReason::Honba
            ),
            SeatMap::new_four([0, 0, 600, 0])
        );

        state.config.settlement.pao = GameConfig::jpml_official().settlement.pao;
        assert_eq!(
            shares(&tsumo(&state, composite()), TransferReason::Honba),
            SeatMap::new_four([200, 0, 200, 200])
        );
        assert_eq!(
            shares(
                &ron(&state, NORTH, vec![composite()]),
                TransferReason::Honba
            ),
            SeatMap::new_four([0, 0, 600, 0])
        );

        let wrc = GameConfig::wrc().settlement.pao;
        state.config.settlement.pao = wrc;
        let expected_tsumo = match wrc.honba.composite.tsumo {
            TsumoHonba::Liable => SeatMap::new_four([0, 0, 600, 0]),
            TsumoHonba::AllOpponents => SeatMap::new_four([200, 0, 200, 200]),
        };
        let expected_ron = match wrc.honba.composite.ron {
            RonHonba::Liable => SeatMap::new_four([0, 0, 600, 0]),
            RonHonba::SourceSeat => SeatMap::new_four([0, 0, 0, 600]),
        };
        assert_eq!(
            shares(&tsumo(&state, composite()), TransferReason::Honba),
            expected_tsumo
        );
        assert_eq!(
            shares(
                &ron(&state, NORTH, vec![composite()]),
                TransferReason::Honba
            ),
            expected_ron
        );
    }

    #[test]
    fn suukantsu_uses_saved_responsibility_and_rinshan_only_uses_this_draw() {
        let mut state = solvent_state();
        state.config.settlement.pao.suukantsu_minkan = true;
        state.config.settlement.pao.minkan_rinshan = true;
        state.config.settlement.pao.scope = PaoScope::TriggeringYakuman;
        let mut p = player(
            "7z",
            vec![
                ankan(TileType::MAN_1),
                ankan(TileType::SOU_1),
                minkan(TileType::WEST, NORTH),
                kakan(TileType::PIN_3, EAST),
            ],
            vec![],
        );
        let info = natural(&[(Yakuman::Suukantsu, 1)]);
        let config = state.config.settlement.pao;
        assert!(liabilities(
            &p.melds,
            p.suukantsu_pao,
            &info,
            AgariMethod::Rinshan,
            None,
            &config
        )
        .is_empty());
        p.suukantsu_pao = Some(NORTH);
        assert_eq!(
            liabilities(
                &p.melds,
                p.suukantsu_pao,
                &info,
                AgariMethod::Tsumo,
                None,
                &config
            ),
            vec![liable(NORTH, PaoReason::Suukantsu)]
        );
        let both = liabilities(
            &p.melds,
            p.suukantsu_pao,
            &info,
            AgariMethod::Rinshan,
            Some(NORTH),
            &config,
        );
        assert_eq!(
            both,
            vec![
                liable(NORTH, PaoReason::Suukantsu),
                liable(NORTH, PaoReason::MinkanRinshan)
            ]
        );
        let result = tsumo(&state, winner(SOUTH, info, both));
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_four([0, 0, 0, 32_000])
        );
        assert_conserved(&state, &result);

        let normal = ordinary_info();
        let direct = liabilities(
            &p.melds,
            p.suukantsu_pao,
            &normal,
            AgariMethod::Rinshan,
            Some(WEST),
            &config,
        );
        assert_eq!(direct, vec![liable(WEST, PaoReason::MinkanRinshan)]);
        let result = tsumo(&state, winner(SOUTH, normal, direct));
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_four([0, 0, 1100, 0])
        );
        assert!(liabilities(
            &p.melds,
            p.suukantsu_pao,
            &ordinary_info(),
            AgariMethod::Rinshan,
            None,
            &config
        )
        .is_empty());
    }

    #[test]
    fn overlapping_responsibilities_cover_each_component_once() {
        let mut state = solvent_state();
        position(&mut state, TileType::EAST, 1, 1);
        state.config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);
        state.config.settlement.pao.scope = PaoScope::TriggeringYakuman;
        state.config.settlement.pao.honba.composite.tsumo = TsumoHonba::Liable;
        let w = winner(
            SOUTH,
            natural(&[
                (Yakuman::Daisangen, 1),
                (Yakuman::Suukantsu, 1),
                (Yakuman::Tsuuiisou, 1),
            ]),
            vec![
                liable(WEST, PaoReason::Daisangen),
                liable(NORTH, PaoReason::Suukantsu),
                liable(NORTH, PaoReason::MinkanRinshan),
            ],
        );
        let result = tsumo(&state, w);
        assert_eq!(
            shares(&result, TransferReason::Agari),
            SeatMap::new_four([0, 0, 32_000, 64_000])
        );
        assert_eq!(
            shares(&result, TransferReason::Honba),
            SeatMap::new_four([0, 0, 300, 0])
        );
        assert_conserved(&state, &result);
    }

    #[test]
    fn direct_rinshan_covers_honba_until_a_priced_yakuman_liability_applies() {
        let mut state = solvent_state();
        position(&mut state, TileType::EAST, 1, 2);
        state.config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);
        let pao = &mut state.config.settlement.pao;
        pao.minkan_rinshan = true;
        pao.daisangen = true;
        pao.scope = PaoScope::TriggeringYakuman;
        pao.honba.single.tsumo = TsumoHonba::AllOpponents;
        pao.honba.composite.tsumo = TsumoHonba::AllOpponents;

        let direct = liable(NORTH, PaoReason::MinkanRinshan);
        let ordinary = tsumo(&state, winner(SOUTH, ordinary_info(), vec![direct]));
        assert_eq!(
            shares(&ordinary, TransferReason::Honba),
            SeatMap::new_four([0, 0, 0, 600])
        );
        let principal = shares(&ordinary, TransferReason::Agari);
        assert_eq!(principal.as_slice()[..3], [0, 0, 0]);
        assert!(principal[NORTH] > 0);
        assert_conserved(&state, &ordinary);

        let mut info = ordinary_info();
        info.han = HanResult::Yakuman {
            items: vec![
                crate::algorithm::YakumanItem {
                    yakuman: Yakuman::Daisangen,
                    multiplier: 1,
                },
                crate::algorithm::YakumanItem {
                    yakuman: Yakuman::Tsuuiisou,
                    multiplier: 1,
                },
            ],
        };
        info.base_points = 16_000;

        // 有天然役满，但没有计价的役满包牌时，直接岭上仍是唯一责任。
        let direct_only = tsumo(&state, winner(SOUTH, info.clone(), vec![direct]));
        assert_eq!(
            shares(&direct_only, TransferReason::Agari),
            SeatMap::new_four([0, 0, 0, 64_000])
        );
        assert_eq!(
            shares(&direct_only, TransferReason::Honba),
            SeatMap::new_four([0, 0, 0, 600])
        );

        let w = winner(
            SOUTH,
            info,
            vec![direct, liable(WEST, PaoReason::Daisangen)],
        );
        let shared = tsumo(&state, w.clone());
        assert_eq!(
            shares(&shared, TransferReason::Agari),
            SeatMap::new_four([0, 0, 32_000, 32_000])
        );
        assert_eq!(
            shares(&shared, TransferReason::Honba),
            SeatMap::new_four([200, 0, 200, 200])
        );
        assert_conserved(&state, &shared);

        state.config.settlement.pao.honba.composite.tsumo = TsumoHonba::Liable;
        let single_payer = tsumo(&state, w);
        assert_eq!(
            shares(&single_payer, TransferReason::Agari),
            SeatMap::new_four([0, 0, 32_000, 32_000])
        );
        assert_eq!(
            shares(&single_payer, TransferReason::Honba),
            SeatMap::new_four([0, 0, 600, 0])
        );
        assert_conserved(&state, &single_payer);
    }

    #[test]
    fn multi_ron_honba_and_all_kyotaku_modes_use_relative_seat_order() {
        let mut state = solvent_state();
        position(&mut state, TileType::EAST, 1, 2);
        state.riichi_sticks = RiichiSticks::new(5);
        state.config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);
        for seat in [NORTH, SOUTH] {
            let mut p = player("", vec![], vec![]);
            p.riichi = RiichiState::Active {
                kind: RiichiKind::Normal,
                ippatsu: false,
                declaration: 0,
            };
            set_player(&mut state, seat, p);
        }
        let winners = || {
            vec![
                winner(SOUTH, ordinary_info(), vec![]),
                winner(NORTH, ordinary_info(), vec![]),
            ]
        };
        // 西放铳，北比南近。
        for (mode, expected) in [
            (
                MultiRonRiichiSticks::NearestWinner,
                SeatMap::new_four([0, 0, 0, 5000]),
            ),
            (
                MultiRonRiichiSticks::SplitWholeSticks,
                SeatMap::new_four([0, 2000, 0, 3000]),
            ),
            (
                MultiRonRiichiSticks::RefundThenNearest,
                SeatMap::new_four([0, 1000, 0, 4000]),
            ),
        ] {
            state.config.settlement.multi_ron_riichi_sticks = mode;
            state.config.settlement.multi_ron_honba = MultiRonHonba::NearestWinner;
            let result = ron(&state, WEST, winners());
            assert_eq!(awards(&result), expected);
            assert_eq!(result.riichi_sticks_after, RiichiSticks::ZERO);
            let honba: Vec<_> = result
                .transfers
                .iter()
                .filter(|t| t.reason == TransferReason::Honba)
                .collect();
            assert_eq!(honba.len(), 1);
            assert_eq!(
                (honba[0].to, honba[0].points),
                (PointAccount::Seat(NORTH), 600)
            );
            assert_conserved(&state, &result);
        }

        state.config.settlement = GameConfig::ema().settlement;
        let result = ron(&state, WEST, winners());
        assert_eq!(awards(&result), SeatMap::new_four([0, 1000, 0, 4000]));
        assert_eq!(sum_from(&result, TransferReason::Honba, WEST), 1200);
        for seat in [SOUTH, NORTH] {
            assert!(result.transfers.iter().any(|t| {
                t.to == PointAccount::Seat(seat)
                    && t.reason == TransferReason::Honba
                    && t.points == 600
            }));
        }
        set_player(&mut state, SOUTH, player("", vec![], vec![]));
        assert_eq!(
            awards(&ron(&state, WEST, winners())),
            SeatMap::new_four([0, 0, 0, 5000])
        );
    }

    #[test]
    fn exhaustive_reason_uses_own_meld_policy_and_full_discard_history() {
        let mut state = solvent_state();
        let river = Discard {
            tile: tile(TileType::NORTH, 1),
            kind: crate::core::DiscardKind::Tedashi,
            called_by: None,
        };
        let melds = vec![
            ankan(TileType::MAN_3),
            pon(TileType::EAST, WEST),
            pon(TileType::SOUTH, NORTH),
        ];
        let make = |discard| player("12m55p", melds.clone(), vec![discard]);
        set_player(&mut state, SOUTH, make(river.to_owned()));
        state.config.settlement.nagashi_mangan = true;
        for (policy, expected) in [
            (TenpaiTiles::ConcealedOnly, true),
            (TenpaiTiles::IncludeOwnMelds, false),
        ] {
            state.config.play.tenpai_tiles = policy;
            let EndReason::ExhaustiveDraw {
                tenpai,
                nagashi_mangan,
            } = exhaustive_reason(&state.round_view().unwrap())
            else {
                unreachable!()
            };
            assert_eq!(tenpai[SOUTH], expected);
            assert_eq!(
                nagashi_mangan,
                SeatMap::new_four([false, true, false, false])
            );
        }
        let mut called = river;
        called.called_by = Some(MeldRef {
            seat: NORTH,
            meld_index: 0,
        });
        set_player(&mut state, SOUTH, make(called));
        let EndReason::ExhaustiveDraw { nagashi_mangan, .. } =
            exhaustive_reason(&state.round_view().unwrap())
        else {
            unreachable!()
        };
        assert_eq!(nagashi_mangan, SeatMap::filled(GameMode::FourPlayer, false));

        set_player(
            &mut state,
            SOUTH,
            make(Discard {
                tile: tile(TileType::MAN_2, 3),
                kind: DiscardKind::Tsumogiri,
                called_by: None,
            }),
        );
        let EndReason::ExhaustiveDraw { nagashi_mangan, .. } =
            exhaustive_reason(&state.round_view().unwrap())
        else {
            unreachable!()
        };
        assert_eq!(nagashi_mangan, SeatMap::filled(GameMode::FourPlayer, false));
    }

    #[test]
    fn noten_conserves_every_mask_and_nagashi_replaces_it() {
        let mut state = solvent_state();
        state.config.settlement.noten_pool = 3000;
        state.config.end.exhaustive_repeat = DealerRepeat::IfTenpai;
        state.config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);
        state.riichi_sticks = RiichiSticks::new(2);
        for mask in 0u8..16 {
            let tenpai =
                SeatMap::from_fn(GameMode::FourPlayer, |seat| mask & (1 << seat.index()) != 0);
            let reason = EndReason::ExhaustiveDraw {
                tenpai,
                nagashi_mangan: SeatMap::filled(GameMode::FourPlayer, false),
            };
            let result = settle(&state, &reason, None);
            let count = mask.count_ones() as i32;
            for &seat in GameMode::FourPlayer.seats() {
                let delta = if count == 0 || count == 4 {
                    0
                } else if tenpai[seat] {
                    3000 / count
                } else {
                    -3000 / (4 - count)
                };
                assert_eq!(result.points_after[seat] - state.points[seat], delta);
            }
            assert!(result
                .transfers
                .iter()
                .all(|t| t.points % 100 == 0 && t.reason == TransferReason::Noten));
            assert_eq!(result.riichi_sticks_after, RiichiSticks::new(2));
            assert_conserved(&state, &result);
        }
        let reason = EndReason::ExhaustiveDraw {
            tenpai: SeatMap::new_four([false, false, true, false]),
            nagashi_mangan: SeatMap::new_four([true, true, false, false]),
        };
        let result = settle(&state, &reason, None);
        assert!(result
            .transfers
            .iter()
            .all(|t| t.reason == TransferReason::NagashiMangan));
        assert_eq!(
            result.points_after,
            SeatMap::new_four([208_000, 204_000, 194_000, 194_000])
        );
        assert_eq!(result.riichi_sticks_after, RiichiSticks::new(2));
        assert_eq!(
            result.continuation,
            RoundContinuation::NextRound {
                round_wind: TileType::EAST,
                kyoku: 2,
                honba: 1,
            }
        );
        assert_conserved(&state, &result);
    }

    #[test]
    fn classic_and_mu_distinguish_noten_payments_from_honba() {
        let reason = EndReason::ExhaustiveDraw {
            tenpai: SeatMap::new_four([true, false, false, false]),
            nagashi_mangan: SeatMap::filled(GameMode::FourPlayer, false),
        };
        let mut state = solvent_state();
        state.config = GameConfig::saikouisen_classic();
        position(&mut state, TileType::EAST, 1, 2);
        let result = settle(&state, &reason, None);
        assert!(result.transfers.is_empty());
        assert!(matches!(
            result.continuation,
            RoundContinuation::NextRound { honba: 3, .. }
        ));
        for config in [GameConfig::mu_league(), GameConfig::mu_cup()] {
            state.config = config;
            position(&mut state, TileType::EAST, 1, 0);
            for reason in [
                reason.clone(),
                EndReason::AbortiveDraw(AbortReason::FourKans),
            ] {
                let result = settle(&state, &reason, None);
                assert!(matches!(
                    result.continuation,
                    RoundContinuation::NextRound { honba: 0, .. }
                ));
            }
            let result = tsumo(&state, winner(EAST, ordinary_info(), vec![]));
            assert!(result
                .transfers
                .iter()
                .all(|t| t.reason != TransferReason::Honba));
            assert!(matches!(
                result.continuation,
                RoundContinuation::NextRound { honba: 0, .. }
            ));
        }
    }

    #[test]
    fn all_abort_reasons_share_the_draw_accounting_and_keep_established_sticks() {
        let mut state = solvent_state();
        position(&mut state, TileType::EAST, 2, 3);
        state.riichi_sticks = RiichiSticks::new(4);
        state.config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);
        for repeat in [false, true] {
            state.config.end.repeat_on_abortive_draw = repeat;
            for abort in [
                AbortReason::KyuushuKyuuhai { seat: WEST },
                AbortReason::FourWindDiscards,
                AbortReason::FourRiichi,
                AbortReason::FourKans,
                AbortReason::TripleRon {
                    claimants: [NORTH, EAST, SOUTH],
                },
            ] {
                let result = settle(&state, &EndReason::AbortiveDraw(abort), None);
                assert!(result.transfers.is_empty());
                assert_eq!(result.riichi_sticks_after, RiichiSticks::new(4));
                assert_eq!(result.points_after, state.points);
                assert_eq!(
                    result.continuation,
                    RoundContinuation::NextRound {
                        round_wind: TileType::EAST,
                        kyoku: if repeat { 2 } else { 3 },
                        honba: 4,
                    }
                );
            }
        }
    }

    #[test]
    fn tobi_is_checked_after_payment_and_before_final_kyotaku() {
        let mut state = solvent_state();
        state.config.end.tobi = Tobi::BelowZero;
        state.points = SeatMap::new_four([40_000, 30_000, 29_000, 1000]);
        let hit = |s: &GameState| ron(s, NORTH, vec![winner(SOUTH, ordinary_info(), vec![])]);
        let result = hit(&state);
        assert_eq!(result.points_after[NORTH], 0);
        assert!(matches!(
            result.continuation,
            RoundContinuation::NextRound { .. }
        ));
        state.config.end.tobi = Tobi::ZeroOrBelow;
        assert!(matches!(
            hit(&state).continuation,
            RoundContinuation::Finished(_)
        ));
        state.config.end.tobi = Tobi::BelowZero;
        state.points[NORTH] = 900;
        assert!(matches!(
            hit(&state).continuation,
            RoundContinuation::Finished(_)
        ));
        state.config.end.tobi = Tobi::Disabled;
        assert!(matches!(
            hit(&state).continuation,
            RoundContinuation::NextRound { .. }
        ));
    }

    #[test]
    fn both_lengths_extend_only_one_wind_and_only_without_a_target_holder() {
        let mut state = solvent_state();
        state.config.end.target_points = Some(30_000);
        state.config.end.extend_one_wind = true;
        state.config.end.exhaustive_repeat = DealerRepeat::Disabled;
        state.config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);
        state.config.end.final_riichi_sticks = FinalRiichiSticks::LeaveOnTable;
        state.riichi_sticks = RiichiSticks::new(3);
        let draw = EndReason::ExhaustiveDraw {
            tenpai: SeatMap::filled(GameMode::FourPlayer, false),
            nagashi_mangan: SeatMap::filled(GameMode::FourPlayer, false),
        };
        for (length, last, extra) in [
            (GameLength::Tonpuu, TileType::EAST, TileType::SOUTH),
            (GameLength::Hanchan, TileType::SOUTH, TileType::WEST),
        ] {
            state.config.length = length;
            state.points = SeatMap::new_four([29_900, 24_000, 23_000, 20_100]);
            position(&mut state, last, 4, 1);
            assert_eq!(
                settle(&state, &draw, None).continuation,
                RoundContinuation::NextRound {
                    round_wind: extra,
                    kyoku: 1,
                    honba: 2,
                }
            );
            state.points[EAST] = 30_000;
            assert!(matches!(
                settle(&state, &draw, None).continuation,
                RoundContinuation::Finished(_)
            ));
            position(&mut state, extra, 1, 0);
            assert!(matches!(
                settle(&state, &draw, None).continuation,
                RoundContinuation::Finished(_)
            ));
            state.points[EAST] = 29_900;
            assert_eq!(
                settle(&state, &draw, None).continuation,
                RoundContinuation::NextRound {
                    round_wind: extra,
                    kyoku: 2,
                    honba: 1,
                }
            );
            position(&mut state, extra, 4, 0);
            assert!(matches!(
                settle(&state, &draw, None).continuation,
                RoundContinuation::Finished(_)
            ));
        }
    }

    #[test]
    fn last_dealer_stops_only_on_the_applicable_result_and_place() {
        let mut state = solvent_state();
        state.config.length = GameLength::Hanchan;
        state.config.end.repeat_on_dealer_agari = true;
        state.config.end.exhaustive_repeat = DealerRepeat::Always;
        state.config.end.repeat_on_abortive_draw = true;
        state.config.end.target_points = Some(30_000);
        state.config.end.last_dealer.on_agari = DealerStop::FirstAtTarget;
        state.config.end.last_dealer.on_tenpai = DealerStop::First;
        state.config.ranking.ties = RankTies::SeatOrder;
        position(&mut state, TileType::SOUTH, 4, 1);
        let multi = EndReason::Ron {
            winners: vec![SOUTH, NORTH],
            source_seat: EAST,
        };
        let next = |s: &GameState, r: &EndReason, pts: [i32; 4]| {
            next_round(
                &s.config,
                (round(s).round_wind, round(s).kyoku, round(s).honba),
                r,
                &SeatMap::new_four(pts),
            )
        };
        assert!(next(&state, &multi, [22_000, 25_000, 27_000, 29_900]).is_some());
        assert!(next(&state, &multi, [22_000, 25_000, 27_000, 30_000]).is_none());
        assert!(next(&state, &multi, [30_000, 25_000, 27_000, 30_000]).is_some());
        state.config.ranking.ties = RankTies::Share(TieRemainder::Exact);
        assert!(next(&state, &multi, [30_000, 25_000, 27_000, 30_000]).is_none());

        let pts = [22_000, 25_000, 27_000, 29_900];
        let draw = |ready| EndReason::ExhaustiveDraw {
            tenpai: SeatMap::new_four([false, false, false, ready]),
            nagashi_mangan: SeatMap::filled(GameMode::FourPlayer, false),
        };
        assert!(next(&state, &draw(true), pts).is_none());
        assert!(next(&state, &draw(false), pts).is_some());
        assert!(next(&state, &EndReason::AbortiveDraw(AbortReason::FourKans), pts).is_some());
        state.config.end.last_dealer.on_tenpai = DealerStop::Disabled;
        assert!(next(&state, &draw(true), pts).is_some());
    }

    #[test]
    fn final_pot_uses_preaward_groups_for_m_league_and_ema() {
        let mut state = solvent_state();
        state.points = SeatMap::new_four([30_000, 30_000, 30_000, 8000]);
        state.riichi_sticks = RiichiSticks::new(2);
        let reason = EndReason::ExhaustiveDraw {
            tenpai: SeatMap::filled(GameMode::FourPlayer, false),
            nagashi_mangan: SeatMap::filled(GameMode::FourPlayer, false),
        };
        for (preset, expected, remainder) in [
            (
                GameConfig::m_league(),
                SeatMap::new_four([800, 600, 600, 0]),
                0,
            ),
            (GameConfig::ema(), SeatMap::new_four([666, 666, 666, 0]), 2),
        ] {
            state.config = preset;
            state.config.length = GameLength::Hanchan;
            state.config.end.extend_one_wind = false;
            state.config.end.exhaustive_repeat = DealerRepeat::Disabled;
            // 三个名次合计 1000 点，另行检查不可整除的精确顺位成绩。
            state.config.ranking.placement =
                PlacementBonus::Fixed(PlacementRow::Four([2000, 1000, -2000, -1000]));
            state.config.ranking.ties = RankTies::Share(TieRemainder::Exact);
            position(&mut state, TileType::SOUTH, 4, 0);

            let result = settle(&state, &reason, None);
            assert_eq!(awards(&result), expected);
            assert_eq!(result.riichi_sticks_after, RiichiSticks::ZERO);
            assert_conserved(&state, &result);
            let RoundContinuation::Finished(game) = &result.continuation else {
                unreachable!()
            };
            assert_eq!(game.rounding_remainder, remainder);
            assert_eq!(
                game.rankings.map(|r| r.place),
                SeatMap::new_four([1, 1, 1, 4])
            );
            for seat in [EAST, SOUTH, WEST] {
                let rank = game.rankings[seat];
                assert_eq!(rank.placement_bonus, exact(1000, 3));
                let raw =
                    i64::from(game.points[seat]) - i64::from(state.config.ranking.return_points);
                assert_eq!(rank.score, exact(raw * 3 + 1000, 3));
            }
        }
    }

    #[test]
    fn left_on_table_first_by_seat_and_signed_hundred_point_sharing() {
        let mut config = GameConfig::m_league();
        config.ranking.return_points = 30_000;
        config.ranking.placement =
            PlacementBonus::Fixed(PlacementRow::Four([1000, 0, -1000, -1000]));
        config.ranking.ties = RankTies::Share(TieRemainder::SeatOrder);
        config.end.final_riichi_sticks = FinalRiichiSticks::LeaveOnTable;
        let mut ledger = Ledger::new(
            SeatMap::new_four([40_000, 20_000, 20_000, 20_000]),
            RiichiSticks::new(3),
        );
        let result = finish_game(&mut ledger, &config);
        assert_eq!(result.unallocated_riichi_sticks, RiichiSticks::new(3));
        assert_eq!(result.rounding_remainder, 0);
        assert!(ledger.transfers.is_empty());
        // 末三家合计 -2000 点，起家顺最早者得到较高的一份。
        assert_eq!(
            result.rankings.map(|r| r.placement_bonus),
            SeatMap::new_four([
                exact(1000, 1),
                exact(-600, 1),
                exact(-700, 1),
                exact(-700, 1)
            ])
        );

        config.ranking.ties = RankTies::SeatOrder;
        config.end.final_riichi_sticks = FinalRiichiSticks::FirstBySeat;
        let mut ledger = Ledger::new(
            SeatMap::new_four([10_000, 30_000, 30_000, 30_000]),
            RiichiSticks::new(2),
        );
        let result = finish_game(&mut ledger, &config);
        assert_eq!(
            result.points,
            SeatMap::new_four([10_000, 32_000, 30_000, 30_000])
        );
        assert_eq!(
            result.rankings.map(|r| r.place),
            SeatMap::new_four([4, 1, 2, 3])
        );
        assert_eq!(result.unallocated_riichi_sticks, RiichiSticks::ZERO);
        assert_eq!(result.rankings[SOUTH].score, exact(3000, 1));
    }

    #[test]
    fn jpml_all_five_floating_rows_include_threshold_equality() {
        let mut config = GameConfig::jpml_official();
        let PlacementBonus::ByFloatingCount {
            threshold,
            by_count: FloatingBonus::Four(rows),
        } = config.ranking.placement
        else {
            panic!("JPML official uses 4-player floating placement bonuses");
        };
        config.ranking.ties = RankTies::SeatOrder;
        config.end.final_riichi_sticks = FinalRiichiSticks::LeaveOnTable;
        for (floating, row) in rows.into_iter().enumerate() {
            // 分数严格递减；最后一名浮家恰好达到阈值。
            let points = SeatMap::from_fn(GameMode::FourPlayer, |seat| {
                threshold + 100 * (floating as i32 - 1 - seat.index() as i32)
            });
            let mut ledger = Ledger::new(points, RiichiSticks::ZERO);
            let game = finish_game(&mut ledger, &config);
            for (i, bonus) in row.into_iter().enumerate() {
                let seat = Seat::from_index(i).unwrap();
                let rank = game.rankings[seat];
                assert_eq!(rank.place, i as u8 + 1);
                assert_eq!(rank.placement_bonus, exact(i64::from(bonus), 1));
                assert_eq!(
                    rank.score,
                    exact(
                        i64::from(points[seat]) - i64::from(config.ranking.return_points)
                            + i64::from(bonus),
                        1,
                    )
                );
            }
        }
    }

    #[test]
    fn floating_count_uses_postaward_points_and_oka_is_not_added_twice() {
        let mut config = GameConfig::jpml_official();
        config.starting_points = 25_000;
        config.ranking.return_points = 30_000;
        config.end.final_riichi_sticks = FinalRiichiSticks::FirstBySeat;
        config.ranking.ties = RankTies::SeatOrder;
        let mut rows = [[0; 4]; 5];
        rows[1] = [20_000, 0, 0, 0];
        config.ranking.placement = PlacementBonus::ByFloatingCount {
            threshold: 30_000,
            by_count: FloatingBonus::Four(rows),
        };

        let mut ledger = Ledger::new(
            SeatMap::new_four([29_000, 25_000, 24_000, 21_000]),
            RiichiSticks::new(1),
        );
        let game = finish_game(&mut ledger, &config);
        assert_eq!(game.points[EAST], 30_000);
        assert_eq!(game.rankings[EAST].score, exact(20_000, 1));
        assert_eq!(game.rankings[SOUTH].score, exact(-5000, 1));
        assert_eq!(exact(-2000, 4), exact(-500, 1));
        assert_eq!(exact(0, 3), exact(0, 1));
    }

    #[test]
    fn decoupled_honba_supports_asymmetric_sanma_ron_and_tsumo_rates() {
        let mut state = playing_sanma();
        position(&mut state, TileType::EAST, 1, 2);
        state.config.settlement.honba = Some(HonbaRules::THREE_PLAYER_RON_300_TSUMO_100);

        let tsumo_res = tsumo(&state, winner(SOUTH, ordinary_info(), vec![]));
        assert_eq!(
            shares(&tsumo_res, TransferReason::Honba),
            SeatMap::new_three([200, 0, 200])
        );
        assert_conserved(&state, &tsumo_res);

        let ron_res = ron(&state, WEST, vec![winner(SOUTH, ordinary_info(), vec![])]);
        assert_eq!(
            shares(&ron_res, TransferReason::Honba),
            SeatMap::new_three([0, 0, 600])
        );
        assert_conserved(&state, &ron_res);

        state.config.settlement.honba = Some(HonbaRules::THREE_PLAYER_1000);
        let tsumo_res = tsumo(&state, winner(SOUTH, ordinary_info(), vec![]));
        assert_eq!(
            shares(&tsumo_res, TransferReason::Honba),
            SeatMap::new_three([1000, 0, 1000])
        );
        let ron_res = ron(&state, WEST, vec![winner(SOUTH, ordinary_info(), vec![])]);
        assert_eq!(
            shares(&ron_res, TransferReason::Honba),
            SeatMap::new_three([0, 0, 2000])
        );
    }
}
