use crate::core::{Seat, SeatMap, TileType};
use crate::engine::PlayerView;
use crate::rules::{GameLength, RankTies};

/// The target used when comparing risk and endgame points.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Objective {
    #[default]
    FirstPlace,
    AveragePlace,
    AvoidLast,
    WinHand,
}

pub(super) struct Plan {
    pub fold_at: i8,
    /// Minimum base points for an ordinary ron from an uninvolved player.
    pub target: Option<u64>,
}

pub(super) fn ahead(v: &PlayerView, points: &SeatMap<i32>, s: Seat) -> bool {
    points[s] > points[v.observer]
        || (points[s] == points[v.observer]
            && matches!(v.config.ranking.ties, RankTies::SeatOrder)
            && s.index() < v.observer.index())
}

impl Objective {
    pub(super) fn plan(self, v: &PlayerView) -> Plan {
        if self == Self::WinHand {
            return Plan {
                fold_at: i8::MAX,
                target: Some(0),
            };
        }
        let normal = Plan {
            fold_at: if self == Self::AvoidLast { 1 } else { 2 },
            target: None,
        };
        let (Some(r), Some(points)) = (&v.round, &v.points) else {
            return normal;
        };
        let last = match v.config.length {
            GameLength::Tonpuu => TileType::EAST,
            GameLength::Hanchan => TileType::SOUTH,
        };
        let mode = v.config.mode;
        if points.mode() != mode
            || !mode.contains_seat(v.observer)
            || r.round_wind.index() < last.index()
            || (r.round_wind == last && r.kyoku < mode.seat_count())
        {
            return normal;
        }
        let gaps: Vec<_> = points
            .iter()
            .filter(|(seat, _)| ahead(v, points, *seat))
            .map(|(seat, p)| {
                let tie_loses = matches!(v.config.ranking.ties, RankTies::SeatOrder)
                    && seat.index() < v.observer.index();
                i64::from(*p) - i64::from(points[v.observer]) + i64::from(tie_loses)
            })
            .collect();
        if gaps.is_empty() || (self == Self::AvoidLast && gaps.len() < mode.player_count() - 1) {
            return Plan {
                fold_at: 1,
                target: Some(0),
            };
        }
        let gap = if self == Self::FirstPlace {
            gaps.iter().max()
        } else {
            gaps.iter().min()
        }
        .copied()
        .unwrap_or(0);
        let bonus = i64::from(v.riichi_sticks.points())
            + i64::from(r.honba) * i64::from(v.config.settlement.honba.map_or(0, |h| h.ron));
        let factor = if r.dealer == v.observer { 6 } else { 4 };
        // Payment rounds up to hundreds. Direct hits can close larger gaps.
        let target = if gap <= bonus {
            0
        } else {
            ((gap - bonus - 1) / 100 * 100 / factor + 1) as u64
        };
        Plan {
            fold_at: if self == Self::AveragePlace {
                2
            } else {
                i8::MAX
            },
            target: Some(target),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{tests::turn, StrategyBot};
    use super::*;
    use crate::core::{Action, GameMode};
    use crate::engine::Choice;
    #[test]
    fn targets_depend_on_placement_and_bonus_points() {
        let mut v = turn(GameMode::FourPlayer, "123m456p789s1122z", TileType::WEST);
        v.points.as_mut().unwrap()[Seat::SOUTH] = 33000;
        v.points.as_mut().unwrap()[Seat::WEST] = 26400;
        assert_eq!(Objective::FirstPlace.plan(&v).target, None);
        v.config.length = GameLength::Tonpuu;
        let r = v.round.as_mut().unwrap();
        r.kyoku = 4;
        r.dealer = Seat::NORTH;
        assert_eq!(Objective::FirstPlace.plan(&v).target, Some(1976));
        assert_eq!(Objective::AveragePlace.plan(&v).target, Some(326));
        assert_eq!(Objective::AvoidLast.plan(&v).fold_at, 1);
        v.round.as_mut().unwrap().honba = 2;
        assert_eq!(Objective::AveragePlace.plan(&v).target, Some(176));
        v.points.as_mut().unwrap()[Seat::NORTH] = 25800;
        assert_eq!(Objective::AvoidLast.plan(&v).fold_at, i8::MAX);
        v.points = None;
        assert_eq!(Objective::FirstPlace.plan(&v).fold_at, 2);
    }
    #[test]
    fn leading_in_extension_preserves_a_cheap_dama_win() {
        let mut v = turn(GameMode::FourPlayer, "123m234p68s11666z", TileType::WEST);
        let bot = StrategyBot::default();
        assert!(matches!(
            bot.choose(&v),
            Some(Choice::Action(Action::Riichi(_)))
        ));
        v.round.as_mut().unwrap().round_wind = TileType::WEST;
        v.points.as_mut().unwrap()[Seat::EAST] = 38000;
        assert!(matches!(
            bot.choose(&v),
            Some(Choice::Action(Action::Discard(_)))
        ));
    }
}
