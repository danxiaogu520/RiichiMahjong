use super::{defense, value};
use crate::algorithm::{DrawAnalysis, TileCounts};
use crate::core::{Action, Hand, Meld, Melds, Response, Tile, TileType};
use crate::engine::{forbidden_after_call, PlayerView, VisibleTurn};
use std::cmp::Reverse;

fn shape(v: &PlayerView, hand: &Hand) -> Option<(i8, u16)> {
    let d = DrawAnalysis::new(&TileCounts::from_hand(hand)?, v.config.mode.tile_set())?;
    Some((
        d.shanten(),
        d.remaining_ukeire_count(&v.remaining_invisible()?),
    ))
}

fn yaku_path(v: &PlayerView, hand: &Hand, melds: &Melds) -> bool {
    let Some(r) = &v.round else {
        return false;
    };
    let Some(wind) = v.observer.try_seat_wind_in(r.dealer, v.config.mode) else {
        return false;
    };
    let value = |t: TileType| t == wind || t == r.round_wind || t.index() >= TileType::HAKU.index();
    melds
        .as_slice()
        .iter()
        .any(|m| value(m.started_by().tile_type()))
        || hand.tiles().iter().any(|t| {
            value(t.tile_type())
                && hand
                    .tiles()
                    .iter()
                    .filter(|other| other.tile_type() == t.tile_type())
                    .count()
                    >= 3
        })
        || (v.config.agari.open_tanyao
            && hand
                .tiles()
                .iter()
                .copied()
                .chain(melds.as_slice().iter().flat_map(Meld::all_tiles))
                .all(|t| t.tile_type().is_simple()))
}

pub(super) fn response(v: &PlayerView, options: &[Response]) -> Option<Response> {
    let r = v.round.as_ref()?;
    let VisibleTurn::Discard {
        seat,
        index,
        pending_riichi: None,
    } = r.turn
    else {
        return None;
    };
    if defense::threatened(v, r) {
        return None;
    }
    let called = r.players.get(seat)?.discards.as_slice().get(index)?.tile;
    let original = r.hand.as_ref()?;
    let (before, outs) = shape(v, original)?;
    let unseen = v.unseen_tiles()?;
    let mut best = None;
    for option in options {
        let (meld, spent): (Meld, &[Tile]) = match option {
            Response::Chi { tiles } => (Meld::chi(*tiles, called, seat).ok()?, tiles),
            Response::Pon { tiles } => (Meld::pon(*tiles, called, seat).ok()?, tiles),
            Response::Minkan { tiles } => (Meld::minkan(*tiles, called, seat).ok()?, tiles),
            _ => continue,
        };
        let mut hand = original.clone();
        for &t in spent {
            hand.remove(t).ok()?;
        }
        let mut melds = r.players.get(v.observer)?.melds.clone();
        let kan = meld.is_kan();
        melds.push(meld).ok()?;
        let forbidden = forbidden_after_call(v.config.play.kuikae, called, option);
        // Open kan proceeds directly to the replacement draw.
        let cuts = if kan {
            vec![None]
        } else {
            hand.tiles()
                .iter()
                .copied()
                .filter(|t| !forbidden.contains(&t.tile_type()))
                .map(Some)
                .collect()
        };
        for cut in cuts {
            let mut after = hand.clone();
            if let Some(t) = cut {
                after.remove(t).ok()?;
            }
            let (distance, width) = shape(v, &after)?;
            if width == 0 || distance > before || (distance == before && (!kan || width < outs)) {
                continue;
            }
            let score = if distance == 0 {
                // The called tile is visible but is not a discard by the observer.
                let score = value::evaluate(v, &after, &melds, cut, false, &unseen)?;
                if score.ron == 0 {
                    continue;
                }
                score.quality()
            } else {
                if !yaku_path(v, &after, &melds) {
                    continue;
                }
                0
            };
            let key = (Reverse(distance), score, width, !kan);
            if best.as_ref().is_none_or(|(k, _)| key > *k) {
                best = Some((key, option.clone()));
            }
        }
    }
    best.map(|(_, choice)| choice)
}

pub(super) fn kan(v: &PlayerView, actions: &[Action], cut: Tile) -> Option<Action> {
    let r = v.round.as_ref()?;
    if defense::threatened(v, r) || r.players.get(v.observer)?.riichi.is_active() {
        return None;
    }
    if !actions
        .iter()
        .any(|a| matches!(a, Action::Ankan(_) | Action::Kakan { .. }))
    {
        return None;
    }
    let base = v.discard_analysis()?.after_discard(cut.tile_type())?;
    let required = (
        Reverse(base.shanten()),
        base.remaining_ukeire_count(&v.remaining_invisible()?),
    );
    actions
        .iter()
        .filter_map(|a| {
            let mut hand = r.hand.clone()?;
            if let Some(t) = r.drawn {
                hand.insert(t).ok()?;
            }
            match *a {
                Action::Ankan(kind) => {
                    for i in 0..4 {
                        hand.remove(kind.with_copy(i)?).ok()?;
                    }
                }
                Action::Kakan { tile, .. } => hand.remove(tile).ok()?,
                _ => return None,
            }
            let (distance, width) = shape(v, &hand)?;
            let key = (Reverse(distance), width);
            (width > 0 && key >= required).then_some((key, a))
        })
        .max_by_key(|(k, _)| *k)
        .map(|(_, a)| a.clone())
}

#[cfg(test)]
mod tests {
    use super::super::{tests::turn, StrategyBot, StrategyConfig};
    use super::*;
    use crate::core::{Discard, DiscardKind, GameMode, Seat};
    use crate::engine::{Choice, LegalOptions};

    fn offered(hand: &str, called: Tile, call: Response) -> PlayerView {
        let mut v = turn(GameMode::FourPlayer, hand, TileType::NORTH);
        let r = v.round.as_mut().unwrap();
        r.hand = Some(hand.parse().unwrap());
        r.drawn = None;
        r.players[Seat::NORTH]
            .discards
            .push(Discard {
                tile: called,
                kind: DiscardKind::Tedashi,
                called_by: None,
            })
            .unwrap();
        r.turn = VisibleTurn::Discard {
            seat: Seat::NORTH,
            index: 0,
            pending_riichi: None,
        };
        v.options = LegalOptions::Responses(vec![Response::Pass, call]);
        v
    }
    #[test]
    fn pon_requires_yaku_and_never_overrides_ron() {
        let tile = |i| TileType::HAKU.with_copy(i).unwrap();
        let pon = Response::Pon {
            tiles: [tile(0), tile(1)],
        };
        let mut v = offered("123m456p68s11552z", tile(2), pon.clone());
        let bot = StrategyBot::default();
        assert_eq!(bot.choose(&v), Some(Choice::Response(pon)));
        let off = StrategyBot::new(StrategyConfig {
            calls: false,
            ..Default::default()
        });
        assert_eq!(off.choose(&v), Some(Choice::Response(Response::Pass)));
        if let LegalOptions::Responses(opts) = &mut v.options {
            opts.push(Response::Ron);
        }
        assert_eq!(bot.choose(&v), Some(Choice::Response(Response::Ron)));
        let tile = |i| TileType::WEST.with_copy(i).unwrap();
        let v = offered(
            "123m456p68s11332z",
            tile(2),
            Response::Pon {
                tiles: [tile(0), tile(1)],
            },
        );
        assert_eq!(bot.choose(&v), Some(Choice::Response(Response::Pass)));
    }
    #[test]
    fn open_tanyao_depends_on_rules() {
        let chi = Response::Chi {
            tiles: [
                TileType::MAN_2.with_copy(0).unwrap(),
                TileType::MAN_3.with_copy(0).unwrap(),
            ],
        };
        let mut v = offered(
            "23m34566p45678s1z",
            TileType::MAN_4.with_copy(0).unwrap(),
            chi.clone(),
        );
        let bot = StrategyBot::default();
        assert_eq!(bot.choose(&v), Some(Choice::Response(chi)));
        v.config.agari.open_tanyao = false;
        assert_eq!(bot.choose(&v), Some(Choice::Response(Response::Pass)));
    }
    #[test]
    fn keeps_the_wait_on_open_and_added_kan() {
        let t = |i| TileType::HAKU.with_copy(i).unwrap();
        let open = Response::Minkan {
            tiles: [t(0), t(1), t(2)],
        };
        let mut v = offered("123m456p68s11555z", t(3), open.clone());
        assert_eq!(
            StrategyBot::default().choose(&v),
            Some(Choice::Response(open))
        );
        let r = v.round.as_mut().unwrap();
        r.hand = Some("123m456p68s11z".parse().unwrap());
        r.players[Seat::EAST]
            .melds
            .push(Meld::pon([t(0), t(1)], t(3), Seat::NORTH).unwrap())
            .unwrap();
        r.drawn = Some(t(2));
        r.turn = VisibleTurn::Action(Seat::EAST);
        let added = Action::Kakan {
            tile: t(2),
            meld_index: 0,
        };
        assert_eq!(
            kan(&v, &[added.clone(), Action::Discard(t(2))], t(2)),
            Some(added)
        );
    }

    #[test]
    fn takes_an_isolated_ankan() {
        let v = turn(GameMode::FourPlayer, "123m456p68s11555z", TileType::HAKU);
        assert_eq!(
            StrategyBot::default().choose(&v),
            Some(Choice::Action(Action::Ankan(TileType::HAKU)))
        );
    }
}
