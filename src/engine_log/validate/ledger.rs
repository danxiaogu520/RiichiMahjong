use crate::core::{GameMode, SeatMap};
use crate::engine::TransferReason;
use crate::rules::{FinalRiichiSticks, GameConfig, MultiRonRiichiSticks, RiichiStickSplit};

use super::{Check, EndReason, EndResult, PointAccount, RoundContinuation, Seat};

fn win_awards(
    mode: GameMode,
    pot: i128,
    winners: &[Seat],
    riichi: SeatMap<bool>,
    policy: MultiRonRiichiSticks,
) -> Check<SeatMap<i128>> {
    let &nearest = winners.first().ok_or("no winner for riichi sticks")?;
    let mut awards = SeatMap::filled(mode, 0);
    let count = winners.len() as i128;
    match policy {
        MultiRonRiichiSticks::NearestWinner => awards[nearest] = pot,
        MultiRonRiichiSticks::SplitWholeSticks => {
            let sticks = pot / 1000;
            for (i, &seat) in winners.iter().enumerate() {
                awards[seat] = 1000 * (sticks / count + i128::from((i as i128) < sticks % count));
            }
        }
        MultiRonRiichiSticks::RefundThenNearest => {
            let mut remaining = pot;
            for &seat in winners {
                if riichi[seat] {
                    awards[seat] = 1000;
                    remaining -= 1000;
                }
            }
            if remaining < 0 {
                return Err("riichi sticks cannot cover winning riichi refunds");
            }
            awards[nearest] += remaining;
        }
    }
    Ok(awards)
}

/// Input balances are post-round and pre-uma; leftover stick remainders do not alter tie groups.
fn final_awards(
    points: SeatMap<i128>,
    pot: i128,
    policy: FinalRiichiSticks,
) -> (SeatMap<i128>, i128, i128) {
    let mode = points.mode();
    let mut awards = SeatMap::filled(mode, 0);
    let top = *points.values().max().expect("at least three seats");
    let leaders: Vec<_> = mode
        .seats()
        .iter()
        .copied()
        .filter(|&s| points[s] == top)
        .collect();
    let count = leaders.len() as i128;
    match policy {
        FinalRiichiSticks::LeaveOnTable => (awards, pot, 0),
        FinalRiichiSticks::FirstBySeat => {
            awards[leaders[0]] = pot;
            (awards, 0, 0)
        }
        FinalRiichiSticks::ShareFirst(RiichiStickSplit::RoundDown) => {
            for s in leaders {
                awards[s] = pot / count;
            }
            (awards, 0, pot % count)
        }
        FinalRiichiSticks::ShareFirst(RiichiStickSplit::ByStick) => {
            for (i, &s) in leaders.iter().enumerate() {
                let hundreds = 10 / count + i128::from((i as i128) < 10 % count);
                awards[s] = (pot / 1000) * hundreds * 100;
            }
            (awards, 0, 0)
        }
    }
}

pub(super) fn reconcile(
    mut points: SeatMap<i128>,
    pot: i128,
    reason: &EndReason,
    result: &EndResult,
    riichi: SeatMap<bool>,
    config: &GameConfig,
) -> Check<()> {
    let mode = config.mode;
    if points.mode() != mode || riichi.mode() != mode || result.points_after.mode() != mode {
        return Err("settlement mode mismatch");
    }
    if pot < 0 || pot % 1000 != 0 {
        return Err("invalid pot at start of settlement");
    }
    let winners: &[Seat] = match reason {
        EndReason::Tsumo { winner } => std::slice::from_ref(winner),
        EndReason::Ron { winners, .. } => winners,
        _ => &[],
    };
    if winners.iter().any(|&s| !mode.contains_seat(s)) {
        return Err("winner seat is inactive in this game mode");
    }
    if let EndReason::ExhaustiveDraw {
        tenpai,
        nagashi_mangan,
    } = reason
    {
        if tenpai.mode() != mode || nagashi_mangan.mode() != mode {
            return Err("exhaustive draw seat map mode mismatch");
        }
    }
    let mut recorded_awards = SeatMap::filled(mode, 0);
    for transfer in &result.transfers {
        let PointAccount::Seat(to) = transfer.to else {
            return Err("settlement credited the pot");
        };
        if !mode.contains_seat(to) {
            return Err("transfer recipient is inactive in this game mode");
        }
        if transfer.points == 0 || transfer.from == transfer.to {
            return Err("invalid point transfer");
        }
        let amount = i128::from(transfer.points);
        match (transfer.from, transfer.reason) {
            (PointAccount::RiichiSticks, TransferReason::RiichiSticks) => {
                recorded_awards[to] += amount
            }
            (PointAccount::RiichiSticks, _) | (_, TransferReason::RiichiSticks) => {
                return Err("riichi sticks account and transfer reason disagree");
            }
            (PointAccount::Seat(from), payment) => {
                if !mode.contains_seat(from) {
                    return Err("transfer payer is inactive in this game mode");
                }
                let allowed = match reason {
                    EndReason::Ron { .. } | EndReason::Tsumo { .. } => {
                        matches!(payment, TransferReason::Agari | TransferReason::Honba)
                            && winners.contains(&to)
                    }
                    EndReason::ExhaustiveDraw {
                        tenpai,
                        nagashi_mangan,
                    } => {
                        if nagashi_mangan.values().any(|&v| v) {
                            payment == TransferReason::NagashiMangan && nagashi_mangan[to]
                        } else {
                            payment == TransferReason::Noten && tenpai[to] && !tenpai[from]
                        }
                    }
                    EndReason::AbortiveDraw(_) => false,
                };
                if !allowed {
                    return Err("ordinary transfer does not belong to the round result");
                }
                points[from] -= amount;
                points[to] += amount;
            }
        }
    }

    let mut expected = SeatMap::filled(mode, 0);
    let mut retained = pot;
    if !winners.is_empty() {
        expected = win_awards(
            mode,
            pot,
            winners,
            riichi,
            config.settlement.multi_ron_riichi_sticks,
        )?;
        for &s in mode.seats() {
            points[s] += expected[s];
        }
        retained = 0;
    }
    if let RoundContinuation::Finished(game) = &result.continuation {
        if game.rankings.mode() != mode {
            return Err("final rankings mode mismatch");
        }
        let (awards, left, remainder) =
            final_awards(points, retained, config.end.final_riichi_sticks);
        for &s in mode.seats() {
            expected[s] += awards[s];
            points[s] += awards[s];
        }
        retained = left;
        if game.points != result.points_after
            || i128::from(game.unallocated_riichi_sticks.points()) != retained
            || i128::from(game.rounding_remainder) != remainder
        {
            return Err("final allocation, retained pot, or rounding remainder differs");
        }
    }
    if recorded_awards != expected
        || points != result.points_after.map(i128::from)
        || i128::from(result.riichi_sticks_after.points()) != retained
    {
        return Err("payments or riichi stick awards do not reconcile");
    }
    Ok(())
}
