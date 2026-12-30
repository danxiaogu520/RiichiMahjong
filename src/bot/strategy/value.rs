use crate::algorithm::{agari_base_points, AgariContext, AgariMethod, AgariRiichi, TileCounts};
use crate::core::{Action, Hand, Melds, Tile};
use crate::engine::{retained_waits, PlayerView, VisibleTiles};

/// Weighted totals across all unseen physical copies of the waits.
#[derive(Default, Debug)]
pub(super) struct Value {
    pub ron: u32,
    pub tsumo: u32,
    pub ron_sum: u64,
    tsumo_sum: u64,
    min_ron: Option<u64>,
}

impl Value {
    pub fn quality(&self) -> u64 {
        // An opportunity has a fixed speed component and a hand-value component.
        // No assumptions about hidden ura or the likelihood of a particular discard.
        1000 * u64::from(self.ron + self.tsumo) + self.ron_sum + self.tsumo_sum
    }
    pub fn average_ron(&self) -> u64 {
        self.ron_sum.checked_div(u64::from(self.ron)).unwrap_or(0)
    }
}

pub(super) fn evaluate(
    v: &PlayerView,
    hand: &Hand,
    melds: &Melds,
    cut: Option<Tile>,
    declare: bool,
    visible: &VisibleTiles,
) -> Option<Value> {
    let r = v.round.as_ref()?;
    let p = r.players.get(v.observer)?;
    let waits = retained_waits(
        &TileCounts::from_hand(hand)?,
        melds,
        &p.kita,
        v.config.play.tenpai_tiles,
        v.config.mode.tile_set(),
    );
    let furiten = cut.is_some_and(|t| waits.contains(t.tile_type()))
        || p.discards
            .as_slice()
            .iter()
            .any(|d| waits.contains(d.tile.tile_type()))
        || r.furiten.is_some_and(|f| f.riichi);
    let mut ctx = AgariContext {
        mode: v.config.mode,
        round_wind: r.round_wind,
        seat_wind: v.observer.try_seat_wind_in(r.dealer, v.config.mode)?,
        method: AgariMethod::Tsumo,
        riichi: if declare {
            AgariRiichi::Normal { ippatsu: false }
        } else {
            p.riichi.into()
        },
        kita: p.kita.as_slice().to_vec(),
        dora_indicators: r.dora_indicators.clone(),
        ura_indicators: vec![],
    };
    let mut result = Value::default();
    // All unseen copies with the same kind and red status have the same
    // score. They are disjoint from the hand, melds, kita and indicators.
    for kind in waits {
        let mut groups = [None; 2];
        for copy in 0..4 {
            let tile = kind.with_copy(copy)?;
            if !visible.contains(tile) {
                let red = v.config.agari.is_aka(tile);
                groups[usize::from(red)].get_or_insert((tile, 0u32)).1 += 1;
            }
        }
        for (tile, n) in groups.into_iter().flatten() {
            ctx.method = AgariMethod::Tsumo;
            if let Ok(base) = agari_base_points(hand, melds, tile, &ctx, &v.config.agari) {
                result.tsumo += n;
                result.tsumo_sum += u64::from(base) * u64::from(n);
            }
            if !furiten {
                ctx.method = AgariMethod::Ron;
                if let Ok(base) = agari_base_points(hand, melds, tile, &ctx, &v.config.agari) {
                    result.ron += n;
                    result.ron_sum += u64::from(base) * u64::from(n);
                    result.min_ron = Some(result.min_ron.unwrap_or(u64::MAX).min(u64::from(base)));
                }
            }
        }
    }
    Some(result)
}

pub(super) fn best(
    v: &PlayerView,
    actions: &[Action],
    baseline: Tile,
    riichi: bool,
    target: Option<u64>,
) -> Option<(Tile, bool)> {
    let r = v.round.as_ref()?;
    let p = r.players.get(v.observer)?;
    if p.riichi.is_active() {
        return None;
    }
    let analysis = v.discard_analysis()?;
    if analysis.shanten() > 0 || analysis.after_discard(baseline.tile_type())?.shanten() != 0 {
        return None;
    }
    let visible = v.visible_set()?;
    let mut hand = r.hand.clone()?;
    if let Some(t) = r.drawn {
        hand.insert(t).ok()?
    }
    let mut best = None;
    for action in actions {
        let Action::Discard(tile) = *action else {
            continue;
        };
        if analysis.after_discard(tile.tile_type())?.shanten() != 0 {
            continue;
        }
        hand.remove(tile).ok()?;
        let dama = evaluate(v, &hand, &p.melds, Some(tile), false, &visible)?;
        let can_declare = riichi && actions.contains(&Action::Riichi(tile));
        // A placement target must be met by even the cheapest legal ron.
        let mut declare = can_declare
            && !(dama.ron > 0
                && dama.ron == dama.tsumo
                && target.map_or_else(
                    || dama.average_ron() >= 2000,
                    |goal| dama.min_ron.is_some_and(|base| base >= goal),
                ));
        let value = if declare {
            evaluate(v, &hand, &p.melds, Some(tile), true, &visible)?
        } else {
            dama
        };
        hand.insert(tile).ok()?;
        declare &= value.ron > 0;
        let key = (
            value.ron > 0,
            target.is_some_and(|goal| value.min_ron.is_some_and(|base| base >= goal)),
            value.quality(),
            !v.config.agari.is_aka(tile),
            tile == baseline,
        );
        if best.as_ref().is_none_or(|(k, _)| key > *k) {
            best = Some((key, (tile, declare)))
        }
    }
    best.map(|(_, decision)| decision)
}

#[cfg(test)]
mod tests {
    use super::super::{tests::turn, StrategyBot};
    use super::*;
    use crate::core::{Discard, DiscardKind, GameMode, Seat, TileType};
    use crate::engine::Choice;

    #[test]
    fn grouped_scores_match_every_unseen_copy_including_custom_red_tiles() {
        use crate::rules::{AkaDora, AkaTileSet};

        let notation = "123m34p456789s22z";
        let mut v = turn(GameMode::FourPlayer, notation, TileType::WEST);
        let r = v.round.as_ref().unwrap();
        let hand = notation.parse::<Hand>().unwrap();
        let cut = TileType::WEST.with_copy(0);
        let mut ctx = AgariContext {
            mode: v.config.mode,
            round_wind: r.round_wind,
            seat_wind: TileType::EAST,
            method: AgariMethod::Tsumo,
            riichi: AgariRiichi::Normal { ippatsu: false },
            kita: vec![],
            dora_indicators: r.dora_indicators.clone(),
            ura_indicators: vec![],
        };
        let custom = AkaTileSet::EMPTY
            .with(TileType::PIN_2.with_copy(1).unwrap())
            .with(TileType::PIN_2.with_copy(3).unwrap());
        let melds = Melds::default();
        for aka in [
            AkaDora::Disabled,
            AkaDora::STANDARD_FOUR_PLAYER,
            AkaDora::Custom(custom),
        ] {
            v.config.agari.aka_dora = aka;
            let value = evaluate(&v, &hand, &melds, cut, true, &v.visible_set().unwrap()).unwrap();
            for method in [AgariMethod::Tsumo, AgariMethod::Ron] {
                ctx.method = method;
                let scores: Vec<_> = v
                    .unseen_tiles()
                    .unwrap()
                    .into_iter()
                    .filter_map(|tile| {
                        agari_base_points(&hand, &melds, tile, &ctx, &v.config.agari).ok()
                    })
                    .map(u64::from)
                    .collect();
                assert_eq!(scores.len(), 8);
                let expected = (scores.len() as u32, scores.iter().sum::<u64>());
                if method == AgariMethod::Tsumo {
                    assert_eq!((value.tsumo, value.tsumo_sum), expected);
                } else {
                    assert_eq!((value.ron, value.ron_sum), expected);
                    assert_eq!(value.min_ron, scores.into_iter().min());
                }
            }
        }
    }

    #[test]
    fn own_river_blocks_all_ron_on_a_multi_wait() {
        let mut v = turn(GameMode::FourPlayer, "123m456p789s1122z", TileType::WEST);
        let hand: Hand = "123m456p789s1122z".parse().unwrap();
        let cut = TileType::WEST.with_copy(0).unwrap();
        let score = |v: &PlayerView| {
            evaluate(
                v,
                &hand,
                &Melds::default(),
                Some(cut),
                true,
                &v.visible_set().unwrap(),
            )
            .unwrap()
        };
        assert_eq!(score(&v).ron, 4);
        v.round.as_mut().unwrap().players[Seat::EAST]
            .discards
            .push(Discard {
                tile: TileType::EAST.with_copy(2).unwrap(),
                kind: DiscardKind::Tedashi,
                called_by: None,
            })
            .unwrap();
        assert_eq!(score(&v).ron, 0);
        assert_eq!(score(&v).tsumo, 3);
        assert_eq!(
            StrategyBot::default().choose(&v),
            Some(Choice::Action(Action::Discard(cut)))
        );
    }
    #[test]
    fn a_no_yaku_wait_needs_riichi_to_ron() {
        let v = turn(GameMode::FourPlayer, "123m456p789s1122z", TileType::WEST);
        let hand: Hand = "123m456p789s1122z".parse().unwrap();
        let cut = TileType::WEST.with_copy(0).unwrap();
        let visible = v.visible_set().unwrap();
        let plain = evaluate(&v, &hand, &Melds::default(), Some(cut), false, &visible).unwrap();
        assert_eq!(plain.ron, 2);
        let declared = evaluate(&v, &hand, &Melds::default(), Some(cut), true, &visible).unwrap();
        assert_eq!(declared.ron, 4);
        assert!(declared.ron_sum > plain.ron_sum);
    }
}
