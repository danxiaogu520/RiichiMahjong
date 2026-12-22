use serde::{Deserialize, Serialize};

use crate::core::{GameMode, Response, Seat};
use crate::rules::{GameConfig, RonClaims};

use super::state::{RejectReason, ResponseSlot, ResponseWindow};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WindowResolution {
    TripleRon { claimants: [Seat; 3] },
    Ron { winners: Vec<Seat> },
    Call { seat: Seat, response: Response },
    None,
}

pub fn lock_response(
    window: &mut ResponseWindow,
    seat: Seat,
    response: Response,
) -> Result<(), RejectReason> {
    let Some(slot) = window.slots.get_mut(seat) else {
        return Err(RejectReason::IneligibleSeat);
    };
    match slot {
        ResponseSlot::Ineligible => Err(RejectReason::IneligibleSeat),
        ResponseSlot::Locked(_) => Err(RejectReason::AlreadyLocked),
        ResponseSlot::Pending { options } if !options.contains(&response) => {
            Err(RejectReason::IllegalChoice)
        }
        ResponseSlot::Pending { .. } => {
            *slot = ResponseSlot::Locked(response);
            Ok(())
        }
    }
}

fn call_priority(response: &Response) -> u8 {
    match response {
        Response::Pon { .. } | Response::Minkan { .. } => 2,
        Response::Chi { .. } => 1,
        Response::Pass | Response::Ron => 0,
    }
}

/// Equal-priority ties resolve in turn order from the source seat. In valid physical games at most one seat can pon/kan.
fn best_call(window: &ResponseWindow, source: Seat, mode: GameMode) -> Option<(Seat, &Response)> {
    let mut best = None;
    let mut priority = 0;
    for seat in mode.opponents_in_order(source) {
        if let ResponseSlot::Locked(response) = &window.slots[seat] {
            let rank = call_priority(response);
            if rank > priority {
                best = Some((seat, response));
                priority = rank;
            }
        }
    }
    best
}

pub fn can_close_early(window: &ResponseWindow, source_seat: Seat, config: &GameConfig) -> bool {
    let mode = config.mode;
    if !mode.contains_seat(source_seat)
        || window.slots.mode() != mode
        || window.facts.mode() != mode
    {
        return false;
    }
    let order = mode.opponents_in_order(source_seat);
    let mut nearest_ron = None;
    let mut locked_ron = 0;
    let mut pending_ron = 0;
    let mut first_pending_ron = None;

    for (distance, &seat) in order.as_slice().iter().enumerate() {
        match &window.slots[seat] {
            ResponseSlot::Locked(Response::Ron) => {
                nearest_ron.get_or_insert(distance);
                locked_ron += 1;
            }
            ResponseSlot::Pending { options } if options.contains(&Response::Ron) => {
                first_pending_ron.get_or_insert(distance);
                pending_ron += 1;
            }
            _ => {}
        }
    }

    if let Some(pending) = first_pending_ron {
        if config.play.abortive_draw.triple_ron && locked_ron + pending_ron == 3 {
            return false;
        }
        match (config.play.ron, nearest_ron) {
            (_, None) | (RonClaims::Multiple, _) => return false,
            (RonClaims::HeadBump, Some(locked)) if pending < locked => return false,
            _ => {}
        }
    }
    if nearest_ron.is_some() {
        return true;
    }

    let best = best_call(window, source_seat, mode);
    for &seat in order.as_slice() {
        let ResponseSlot::Pending { options } = &window.slots[seat] else {
            continue;
        };
        for option in options {
            let rank = call_priority(option);
            if rank == 0 {
                continue;
            }
            let Some((current_seat, current)) = best else {
                return false;
            };
            let current_rank = call_priority(current);
            if rank > current_rank
                || (rank == current_rank
                    && seat.distance_from_in(source_seat, mode)
                        < current_seat.distance_from_in(source_seat, mode))
            {
                return false;
            }
        }
    }
    true
}

/// Returns `None` for a pending or mode-incompatible window.
/// `Some(WindowResolution::None)` means the window closed without a claim.
pub fn resolve_window(
    window: &ResponseWindow,
    source_seat: Seat,
    config: &GameConfig,
) -> Option<WindowResolution> {
    if !can_close_early(window, source_seat, config) {
        return None;
    }
    let mode = config.mode;
    let mut winners: Vec<_> = mode
        .opponents_in_order(source_seat)
        .into_iter()
        .filter(|&seat| matches!(window.slots[seat], ResponseSlot::Locked(Response::Ron)))
        .collect();

    if config.play.abortive_draw.triple_ron {
        if let [a, b, c] = winners.as_slice() {
            return Some(WindowResolution::TripleRon {
                claimants: [*a, *b, *c],
            });
        }
    }
    if !winners.is_empty() {
        if config.play.ron == RonClaims::HeadBump {
            winners.truncate(1);
        }
        return Some(WindowResolution::Ron { winners });
    }
    Some(match best_call(window, source_seat, mode) {
        Some((seat, response)) => WindowResolution::Call {
            seat,
            response: response.to_owned(),
        },
        None => WindowResolution::None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{SeatMap, TileType};
    use crate::engine::test_support::tile;
    use crate::engine::{ResponseFacts, WindowId};
    use crate::rules::GameLength;

    fn window(mode: GameMode) -> ResponseWindow {
        ResponseWindow {
            window_id: WindowId::new(13),
            slots: SeatMap::from_fn(mode, |_| ResponseSlot::Ineligible),
            facts: SeatMap::filled(mode, ResponseFacts::default()),
        }
    }

    fn pending(response: Response) -> ResponseSlot {
        ResponseSlot::Pending {
            options: vec![Response::Pass, response],
        }
    }

    fn pon() -> Response {
        Response::Pon {
            tiles: [tile(TileType::PIN_4, 0), tile(TileType::PIN_4, 1)],
        }
    }

    fn chi() -> Response {
        Response::Chi {
            tiles: [tile(TileType::PIN_2, 0), tile(TileType::PIN_3, 0)],
        }
    }

    #[test]
    fn first_legal_choice_locks_and_rejections_preserve_the_slot() {
        let mut w = window(GameMode::FourPlayer);
        w.slots[Seat::SOUTH] = pending(pon());
        let original = w.clone();
        assert_eq!(
            lock_response(&mut w, Seat::WEST, Response::Pass),
            Err(RejectReason::IneligibleSeat)
        );
        assert_eq!(
            lock_response(&mut w, Seat::SOUTH, Response::Ron),
            Err(RejectReason::IllegalChoice)
        );
        assert_eq!(w, original);
        lock_response(&mut w, Seat::SOUTH, pon()).unwrap();
        let locked = w.clone();
        assert_eq!(
            lock_response(&mut w, Seat::SOUTH, Response::Pass),
            Err(RejectReason::AlreadyLocked)
        );
        assert_eq!(w, locked);

        let mut w3 = window(GameMode::ThreePlayer);
        assert_eq!(
            lock_response(&mut w3, Seat::NORTH, Response::Pass),
            Err(RejectReason::IneligibleSeat)
        );
    }

    #[test]
    fn invalid_or_pending_windows_do_not_resolve() {
        let config = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
        let mut w = window(config.mode);
        assert_eq!(
            resolve_window(&w, Seat::EAST, &config),
            Some(WindowResolution::None)
        );
        assert_eq!(resolve_window(&w, Seat::NORTH, &config), None);
        assert_eq!(
            resolve_window(&window(GameMode::FourPlayer), Seat::EAST, &config),
            None
        );
        w.slots[Seat::SOUTH] = pending(Response::Ron);
        assert_eq!(resolve_window(&w, Seat::EAST, &config), None);
    }

    #[test]
    fn pon_can_ignore_chi_but_cannot_ignore_a_possible_ron() {
        let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
        let source = Seat::EAST;
        let mut w = window(GameMode::FourPlayer);
        w.slots[Seat::SOUTH] = pending(chi());
        w.slots[Seat::WEST] = ResponseSlot::Locked(pon());
        assert!(can_close_early(&w, source, &config));
        assert_eq!(
            resolve_window(&w, source, &config).unwrap(),
            WindowResolution::Call {
                seat: Seat::WEST,
                response: pon()
            }
        );
        w.slots[Seat::NORTH] = pending(Response::Ron);
        assert!(!can_close_early(&w, source, &config));
        lock_response(&mut w, Seat::NORTH, Response::Ron).unwrap();
        assert!(can_close_early(&w, source, &config));
        assert_eq!(
            resolve_window(&w, source, &config).unwrap(),
            WindowResolution::Ron {
                winners: vec![Seat::NORTH]
            }
        );
    }

    #[test]
    fn triple_ron_overrides_head_bump_and_uses_relative_order() {
        let mut config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Hanchan);
        config.play.ron = RonClaims::HeadBump;
        config.play.abortive_draw.triple_ron = true;
        let source = Seat::WEST;
        let mut w = window(GameMode::FourPlayer);
        for seat in config.mode.opponents_in_order(source) {
            w.slots[seat] = pending(Response::Ron);
        }
        lock_response(&mut w, Seat::NORTH, Response::Ron).unwrap();
        lock_response(&mut w, Seat::EAST, Response::Ron).unwrap();
        assert!(!can_close_early(&w, source, &config));
        lock_response(&mut w, Seat::SOUTH, Response::Ron).unwrap();
        assert_eq!(
            resolve_window(&w, source, &config).unwrap(),
            WindowResolution::TripleRon {
                claimants: [Seat::NORTH, Seat::EAST, Seat::SOUTH],
            }
        );
    }

    // 独立枚举待答座位的所有后续回答。全部结果相同才可提前关窗。
    fn completions(
        w: &mut ResponseWindow,
        source: Seat,
        config: &GameConfig,
        results: &mut Vec<WindowResolution>,
    ) {
        let next = config
            .mode
            .opponents_in_order(source)
            .into_iter()
            .find(|&s| matches!(w.slots[s], ResponseSlot::Pending { .. }));
        let Some(seat) = next else {
            results.push(resolve_window(w, source, config).unwrap());
            return;
        };
        let saved = w.slots[seat].clone();
        let ResponseSlot::Pending { options } = &saved else {
            unreachable!()
        };
        for option in options {
            w.slots[seat] = ResponseSlot::Locked(option.to_owned());
            completions(w, source, config, results);
        }
        w.slots[seat] = saved;
    }

    #[test]
    fn early_close_equals_unanimity_across_all_possible_completions() {
        let mut config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Hanchan);
        let source = Seat::NORTH;
        let slots = [
            ResponseSlot::Ineligible,
            ResponseSlot::Locked(Response::Pass),
            ResponseSlot::Locked(Response::Ron),
            pending(Response::Ron),
            ResponseSlot::Locked(pon()),
            pending(pon()),
            ResponseSlot::Locked(chi()),
            pending(chi()),
            ResponseSlot::Pending {
                options: vec![Response::Pass, Response::Ron, pon()],
            },
        ];
        for claims in [RonClaims::HeadBump, RonClaims::Multiple] {
            config.play.ron = claims;
            for triple in [false, true] {
                config.play.abortive_draw.triple_ron = triple;
                for a in &slots {
                    for b in &slots {
                        for c in &slots {
                            let mut w = window(GameMode::FourPlayer);
                            w.slots = SeatMap::new_four([
                                a.clone(),
                                b.clone(),
                                c.clone(),
                                ResponseSlot::Ineligible,
                            ]);
                            let mut results = Vec::new();
                            completions(&mut w, source, &config, &mut results);
                            let unanimous = results.iter().all(|r| r == &results[0]);
                            assert_eq!(can_close_early(&w, source, &config), unanimous, "{w:?}");
                            if unanimous {
                                assert_eq!(
                                    resolve_window(&w, source, &config).unwrap(),
                                    results[0]
                                );
                            }
                        }
                    }
                }
            }
        }

        // 三人局所有两对手组合同样精确符合全结果一致即提前关窗。
        let mut config3 = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
        let source3 = Seat::WEST;
        for claims in [RonClaims::HeadBump, RonClaims::Multiple] {
            config3.play.ron = claims;
            for a in &slots {
                for b in &slots {
                    let mut w = window(GameMode::ThreePlayer);
                    w.slots = SeatMap::new_three([a.clone(), b.clone(), ResponseSlot::Ineligible]);
                    let mut results = Vec::new();
                    completions(&mut w, source3, &config3, &mut results);
                    let unanimous = results.iter().all(|r| r == &results[0]);
                    assert_eq!(
                        can_close_early(&w, source3, &config3),
                        unanimous,
                        "3p {w:?}"
                    );
                    if unanimous {
                        assert_eq!(resolve_window(&w, source3, &config3).unwrap(), results[0]);
                    }
                }
            }
        }
    }
}
