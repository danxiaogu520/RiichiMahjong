mod calls;
mod defense;
mod lookahead;
mod placement;
mod rollout;
mod value;
use super::EfficiencyBot;
use crate::core::{Action, Response, Tile};
use crate::engine::{Choice, LegalOptions, PlayerView};
pub use placement::Objective;

/// Switches for independent policy comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrategyConfig {
    /// Declare with the selected discard when a declaration is offered.
    pub riichi: bool,
    /// Extract North only when the policy would otherwise discard that copy.
    pub kita: bool,
    /// Paired engine trials per candidate (up to three candidates). Zero disables simulation.
    pub samples: u16,
    /// Local seed for hidden-tile sampling.
    pub seed: u64,
    /// Placement or hand objective for risk and scoring decisions.
    pub objective: Objective,
    /// Open only for a supported yaku path, or take a shape-preserving kan.
    pub calls: bool,
    /// Explore both effective draws and shape improvements over two draws.
    pub lookahead: bool,
    /// Re-evaluate tenpai discards for furiten, yaku and base points.
    pub hand_value: bool,
    /// Prioritize common genbutsu at two shanten or worse against riichi.
    pub defense: bool,
}
impl Default for StrategyConfig {
    fn default() -> Self {
        Self {
            riichi: true,
            kita: true,
            samples: 0,
            seed: 0,
            objective: Objective::FirstPlace,
            calls: true,
            lookahead: false,
            hand_value: true,
            defense: true,
        }
    }
}

/// A synchronous policy restricted to the observer's current legal options.
#[derive(Debug, Default, Clone, Copy)]
pub struct StrategyBot {
    pub config: StrategyConfig,
}
impl StrategyBot {
    pub fn new(config: StrategyConfig) -> Self {
        Self { config }
    }

    /// Returns no choice when the observer is idle or the prompt is unknown.
    pub fn choose(&self, view: &PlayerView) -> Option<Choice> {
        let baseline = EfficiencyBot.choose(view)?;
        match (&view.options, &baseline) {
            (LegalOptions::Actions(actions), Choice::Action(Action::Discard(tile)))
                if actions.len() > 1 =>
            {
                let tile = self
                    .config
                    .lookahead
                    .then(|| lookahead::best(view, actions, *tile))
                    .flatten()
                    .unwrap_or(*tile);
                let plan = self.config.objective.plan(view);
                let (discard, riichi) = self
                    .config
                    .hand_value
                    .then(|| value::best(view, actions, tile, self.config.riichi, plan.target))
                    .flatten()
                    .unwrap_or((tile, self.config.riichi));
                if self.config.defense {
                    if let Some(safe) = defense::defend(view, actions, discard, plan.fold_at) {
                        return Some(Choice::Action(Action::Discard(safe)));
                    }
                }
                if self.config.calls {
                    if let Some(kan) = calls::kan(view, actions, discard) {
                        return Some(Choice::Action(kan));
                    }
                }
                let base = self.declare(actions, discard, riichi);
                Some(Choice::Action(
                    rollout::best(view, actions, &base, self.config).unwrap_or(base),
                ))
            }
            (LegalOptions::Responses(options), Choice::Response(Response::Pass))
                if self.config.calls && options.len() > 1 =>
            {
                Some(
                    calls::response(view, options)
                        .map(Choice::Response)
                        .unwrap_or(baseline),
                )
            }
            _ => Some(baseline),
        }
    }

    fn declare(&self, actions: &[Action], discard: Tile, riichi: bool) -> Action {
        if self.config.kita && actions.contains(&Action::Kita(discard)) {
            return Action::Kita(discard);
        }
        if riichi && actions.contains(&Action::Riichi(discard)) {
            return Action::Riichi(discard);
        }
        Action::Discard(discard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{GameMode, Hand, Seat, SeatMap, TileType};
    use crate::engine::{EventTracker, GameChange, RiichiSticks};
    use crate::rules::{GameConfig, GameLength};

    pub(super) fn turn(mode: GameMode, hand: &str, draw: TileType) -> PlayerView {
        let config = GameConfig::majsoul(mode, GameLength::Hanchan);
        let mut tracker = EventTracker::for_seat(config.clone(), Seat::EAST).unwrap();
        let mut hands = SeatMap::from_fn(mode, |_| Hand::default());
        hands[Seat::EAST] = hand.parse().unwrap();
        let tile = (0..4)
            .filter_map(|i| draw.with_copy(i))
            .find(|t| !hands[Seat::EAST].contains(*t))
            .unwrap();
        tracker
            .apply_game_change(&GameChange::RoundStarted {
                round_wind: TileType::EAST,
                kyoku: 1,
                honba: 0,
                points: SeatMap::filled(mode, config.starting_points),
                riichi_sticks: RiichiSticks::ZERO,
                initial_hands: hands,
                initial_dora_indicator: TileType::CHUN.with_copy(3).unwrap(),
            })
            .unwrap();
        tracker
            .apply_game_change(&GameChange::TileDrawn {
                seat: Seat::EAST,
                tile,
                rinshan: false,
            })
            .unwrap();
        tracker.view_for(Seat::EAST).unwrap()
    }

    #[test]
    fn declares_only_when_offered_and_preserves_wins() {
        let bot = StrategyBot::default();
        let mut v = turn(GameMode::FourPlayer, "123m456p789s1122z", TileType::WEST);
        let Some(Choice::Action(Action::Discard(d))) = EfficiencyBot.choose(&v) else {
            panic!()
        };
        assert_eq!(bot.choose(&v), Some(Choice::Action(Action::Riichi(d))));
        let off = StrategyBot::new(StrategyConfig {
            riichi: false,
            ..Default::default()
        });
        assert_eq!(off.choose(&v), EfficiencyBot.choose(&v));
        v.options = LegalOptions::Actions(vec![Action::Discard(d)]);
        assert_eq!(bot.choose(&v), EfficiencyBot.choose(&v));
        v.options = LegalOptions::Unknown;
        assert_eq!(bot.choose(&v), None);
        let win = turn(GameMode::FourPlayer, "123m456p789s1122z", TileType::EAST);
        assert_eq!(bot.choose(&win), Some(Choice::Action(Action::Tsumo)));
    }
    #[test]
    fn extracts_a_discarded_north_but_keeps_a_pair() {
        let bot = StrategyBot::default();
        let v = turn(GameMode::ThreePlayer, "123456p789s1122z", TileType::NORTH);
        let north = TileType::NORTH.with_copy(0).unwrap();
        assert_eq!(bot.choose(&v), Some(Choice::Action(Action::Kita(north))));
        let keep = turn(GameMode::ThreePlayer, "123456p789s1144z", TileType::WEST);
        assert!(!matches!(
            bot.choose(&keep),
            Some(Choice::Action(Action::Kita(_)))
        ));
    }
}
