use crate::core::{Action, Tile};
use crate::engine::{PlayerView, VisibleRound};
use std::cmp::Reverse;

pub(super) fn threatened(v: &PlayerView, r: &VisibleRound) -> bool {
    r.players
        .iter()
        .any(|(s, p)| s != v.observer && p.riichi.is_active())
}

/// Fold only to a tile already discarded by every active riichi opponent.
/// If there is no such tile, keep the offensive choice.
pub(super) fn defend(
    v: &PlayerView,
    actions: &[Action],
    attack: Tile,
    threshold: i8,
) -> Option<Tile> {
    let r = v.round.as_ref()?;
    if r.players.get(v.observer)?.riichi.is_active() || !threatened(v, r) {
        return None;
    }
    let analysis = v.discard_analysis()?;
    if analysis.after_discard(attack.tile_type())?.shanten() < threshold {
        return None;
    }
    let unseen = v.remaining_invisible()?;
    actions
        .iter()
        .filter_map(|a| {
            let Action::Discard(t) = a else { return None };
            let safe = r
                .players
                .iter()
                .filter(|(s, p)| *s != v.observer && p.riichi.is_active())
                .all(|(_, p)| {
                    p.discards
                        .as_slice()
                        .iter()
                        .any(|d| d.tile.tile_type() == t.tile_type())
                });
            if !safe {
                return None;
            }
            let child = analysis.after_discard(t.tile_type())?;
            Some((
                (
                    child.shanten(),
                    Reverse(child.remaining_ukeire_count(&unseen)),
                    v.config.agari.is_aka(*t),
                ),
                *t,
            ))
        })
        .min_by_key(|x| x.0)
        .map(|x| x.1)
}

#[cfg(test)]
mod tests {
    use super::super::{tests::turn, EfficiencyBot, StrategyBot, StrategyConfig};
    use super::*;
    use crate::core::{Discard, DiscardKind, GameMode, Seat, TileType};
    use crate::engine::{Choice, RiichiKind, RiichiState};
    #[test]
    fn requires_common_genbutsu_and_honors_the_threshold() {
        let mut v = turn(GameMode::FourPlayer, "1357m2468p147s12z", TileType::WEST);
        let attack = EfficiencyBot.choose(&v).unwrap();
        let safe = TileType::MAN_1.with_copy(0).unwrap();
        assert_ne!(attack, Choice::Action(Action::Discard(safe)));
        let add = |v: &mut PlayerView, seat: Seat, kind: TileType| {
            let p = &mut v.round.as_mut().unwrap().players[seat];
            p.riichi = RiichiState::Active {
                kind: RiichiKind::Normal,
                ippatsu: true,
                declaration: 0,
            };
            p.discards
                .push(Discard {
                    tile: kind.with_copy(1).unwrap(),
                    kind: DiscardKind::Tedashi,
                    called_by: None,
                })
                .unwrap();
        };
        add(&mut v, Seat::SOUTH, TileType::MAN_1);
        let bot = StrategyBot::default();
        assert_eq!(bot.choose(&v), Some(Choice::Action(Action::Discard(safe))));
        let off = StrategyBot::new(StrategyConfig {
            defense: false,
            ..Default::default()
        });
        assert_eq!(off.choose(&v), EfficiencyBot.choose(&v));
        add(&mut v, Seat::WEST, TileType::SOU_9);
        assert_eq!(bot.choose(&v), EfficiencyBot.choose(&v));
    }
}
