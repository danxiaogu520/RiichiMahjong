//! Repeatable, seat-rotating matches with observer-only policies.
use crate::core::{Seat, Wall};
use crate::engine::{
    Choice, EndReason, Engine, GameChange, GameMessage, NextStep, PlayerView, SubmitStatus,
};
use crate::rules::GameConfig;

/// Raw totals for one policy slot. Divide by matches for placements, rounds for wins and deal-ins.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BotStats {
    pub matches: u64,
    pub rounds: u64,
    pub wins: u64,
    pub deal_ins: u64,
    pub firsts: u64,
    pub lasts: u64,
    pub place_sum: u64,
    /// Final raw points minus starting points across matches.
    pub net_points: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EvaluationError {
    InvalidRules(crate::rules::RulesError),
    MissingChoice(usize),
    IllegalChoice(usize),
    RoundLimit,
}
impl std::fmt::Display for EvaluationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bot evaluation failed ({self:?})")
    }
}
impl std::error::Error for EvaluationError {}

// SplitMix64 for simulations. Keep the wall stream independent of bot decisions.
pub(super) struct Stream(pub u64);
impl Stream {
    pub(super) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    pub(super) fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = ((self.next() as u128 * (i + 1) as u128) >> 64) as usize;
            items.swap(i, j);
        }
    }
}

/// Each cycle plays one match per seat with the same seeded wall sequence.
/// Policy slot zero visits every starting seat, as do the other slots.
/// Supply a deterministic callback for reproducible results. Only the active
/// player's view is passed to it. Matches exceeding 512 rounds return an error.
///
/// ```
/// use riichi_mahjong::{bot::{evaluate, EfficiencyBot, TsumogiriBot}, rules::{GameConfig,GameLength,GameMode}};
/// let cfg=GameConfig::majsoul(GameMode::ThreePlayer,GameLength::Tonpuu);
/// let stats=evaluate(&cfg,42,1,|slot,v| if slot==0 {EfficiencyBot.choose(v)} else {TsumogiriBot.choose(v)}).unwrap();
/// assert_eq!(stats[0].matches,3);
/// ```
pub fn evaluate(
    config: &GameConfig,
    seed: u64,
    cycles: u32,
    mut choose: impl FnMut(usize, &PlayerView) -> Option<Choice>,
) -> Result<Vec<BotStats>, EvaluationError> {
    let mode = config.mode;
    let n = mode.player_count();
    let initial = Engine::new(config.clone()).map_err(EvaluationError::InvalidRules)?;
    let mut stats = vec![BotStats::default(); n];
    let mut changes = Vec::new();
    let mut seeds = Stream(seed);
    for _ in 0..cycles {
        let seed = seeds.next();
        for offset in 0..n {
            let slot = |seat: Seat| (seat.index() + offset) % n;
            let mut game = initial.clone();
            let mut rng = Stream(seed);
            let mut rounds = 0;
            'game: loop {
                let (msg, actor) = match game.next() {
                    NextStep::AwaitWall { window_id } => {
                        if rounds == 512 {
                            return Err(EvaluationError::RoundLimit);
                        }
                        rounds += 1;
                        let mut tiles = mode.tile_set().tiles().collect::<Vec<_>>();
                        rng.shuffle(&mut tiles);
                        (
                            GameMessage::Wall {
                                window_id,
                                wall: Wall::new(tiles).expect("complete shuffled tile set"),
                            },
                            None,
                        )
                    }
                    NextStep::Choose { window_id, pending } => {
                        let seat = *mode
                            .seats()
                            .iter()
                            .find(|&&s| pending[s])
                            .expect("pending seat");
                        let id = slot(seat);
                        let view = game.view_for(seat).expect("active seat");
                        let choice = choose(id, &view).ok_or(EvaluationError::MissingChoice(id))?;
                        (
                            GameMessage::Choose {
                                window_id,
                                seat,
                                choice,
                            },
                            Some(id),
                        )
                    }
                    NextStep::Finished => unreachable!("GameEnded terminates the match"),
                };
                if matches!(
                    game.submit_into(msg, &mut changes),
                    SubmitStatus::Rejected(_)
                ) {
                    return Err(EvaluationError::IllegalChoice(actor.expect("valid wall")));
                }
                for change in &changes {
                    match change {
                        GameChange::RoundEnded { reason, .. } => {
                            for s in &mut stats {
                                s.rounds += 1;
                            }
                            match reason {
                                EndReason::Tsumo { winner } => stats[slot(*winner)].wins += 1,
                                EndReason::Ron {
                                    winners,
                                    source_seat,
                                } => {
                                    stats[slot(*source_seat)].deal_ins += 1;
                                    for &seat in winners {
                                        stats[slot(seat)].wins += 1;
                                    }
                                }
                                _ => {}
                            }
                        }
                        GameChange::GameEnded { result } => {
                            for (seat, rank) in result.rankings.iter() {
                                let s = &mut stats[slot(seat)];
                                s.matches += 1;
                                s.place_sum += u64::from(rank.place);
                                s.firsts += u64::from(rank.place == 1);
                                s.lasts += u64::from(usize::from(rank.place) == n);
                                s.net_points += i64::from(result.points[seat])
                                    - i64::from(config.starting_points);
                            }
                            break 'game;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bot::TsumogiriBot,
        core::{GameMode, Response},
        rules::GameLength,
    };
    #[test]
    fn rotation_pairs_walls_and_balances_identical_policies() {
        for mode in [GameMode::FourPlayer, GameMode::ThreePlayer] {
            let cfg = GameConfig::majsoul(mode, GameLength::Tonpuu);
            let run = || evaluate(&cfg, 7, 1, |_, v| TsumogiriBot.choose(v)).unwrap();
            let stats = run();
            assert_eq!(stats, run());
            for s in &stats {
                assert_eq!(s, &stats[0]);
                assert_eq!(s.matches, mode.player_count() as u64);
                assert_eq!((s.firsts, s.lasts), (1, 1));
                assert!(s.rounds >= s.matches);
            }
        }
    }
    #[test]
    fn bad_callbacks_are_reported() {
        let cfg = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Tonpuu);
        assert_eq!(
            evaluate(&cfg, 0, 1, |_, _| None),
            Err(EvaluationError::MissingChoice(0))
        );
        assert_eq!(
            evaluate(&cfg, 0, 1, |_, _| Some(Choice::Response(Response::Pass))),
            Err(EvaluationError::IllegalChoice(0))
        );
    }
}
