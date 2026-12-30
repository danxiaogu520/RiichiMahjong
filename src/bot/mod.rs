//! Small synchronous policies for examples, tests and local games.
//! All inputs are already seat-filtered. Policies never submit or mutate the game.
use crate::algorithm::TileMask;
use crate::core::{Action, Response};
use crate::engine::{Choice, LegalOptions, PlayerView};
use std::cmp::Reverse;
mod arena;
mod strategy;
pub use arena::{evaluate, BotStats, EvaluationError};
pub use strategy::{Objective, StrategyBot, StrategyConfig};

/// Pick one offered choice using a reproducible, local pseudo-random stream.
pub struct RandomBot(u64);
impl RandomBot {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }
    pub fn choose(&mut self, view: &PlayerView) -> Option<Choice> {
        let mut index = |n: usize| {
            let mut rng = arena::Stream(self.0);
            let z = rng.next();
            self.0 = rng.0;
            ((z as u128 * n as u128) >> 64) as usize
        };

        match &view.options {
            LegalOptions::Actions(a) => a.get(index(a.len())).cloned().map(Choice::Action),
            LegalOptions::Responses(r) => r.get(index(r.len())).cloned().map(Choice::Response),
            _ => None,
        }
    }
}

/// Win when possible, otherwise discard the draw or the first legal discard after a call.
pub struct TsumogiriBot;
impl TsumogiriBot {
    pub fn choose(&self, view: &PlayerView) -> Option<Choice> {
        let drawn = view.round.as_ref().and_then(|r| r.drawn);
        simple(view, |a| {
            a.iter()
                .find(|a| matches!(a,Action::Discard(t) if Some(*t)==drawn))
        })
    }
}

/// Minimize shanten, then maximize unseen effective copies, preserving red fives on ties.
/// This baseline does not evaluate defense, scoring or voluntary calls.
pub struct EfficiencyBot;
impl EfficiencyBot {
    pub fn choose(&self, view: &PlayerView) -> Option<Choice> {
        simple(view, |actions| {
            let analysis = view.discard_analysis()?;
            let best = analysis.best_discards(offered_discards(actions));
            // Only different kinds need a comparison of unseen copies.
            let mut widths = [0; 34];
            if best.len() > 1 {
                let unseen = view.remaining_invisible()?;
                for kind in best {
                    widths[kind.index()] = analysis
                        .after_discard(kind)?
                        .remaining_ukeire_count(&unseen);
                }
            }
            actions
                .iter()
                .filter_map(|action| {
                    let Action::Discard(tile) = action else {
                        return None;
                    };
                    let kind = tile.tile_type();
                    if !best.contains(kind) {
                        return None;
                    }
                    let key = (
                        Reverse(widths[kind.index()]),
                        view.config.agari.is_aka(*tile),
                    );
                    Some((key, action))
                })
                .min_by_key(|(key, _)| *key)
                .map(|(_, a)| a)
        })
    }
}

fn offered_discards(actions: &[Action]) -> TileMask {
    let mut offered = TileMask::EMPTY;
    for action in actions {
        if let Action::Discard(tile) = action {
            offered.insert(tile.tile_type());
        }
    }
    offered
}

fn simple<'a>(
    view: &'a PlayerView,
    discard: impl FnOnce(&'a [Action]) -> Option<&'a Action>,
) -> Option<Choice> {
    match &view.options {
        LegalOptions::Actions(a) if a.len() == 1 => Some(Choice::Action(a[0].clone())),
        LegalOptions::Actions(a) => a
            .iter()
            .find(|a| matches!(a, Action::Tsumo))
            .or_else(|| discard(a))
            .or_else(|| a.iter().find(|a| matches!(a, Action::Discard(_))))
            .or_else(|| a.first())
            .cloned()
            .map(Choice::Action),
        LegalOptions::Responses(r) => r
            .iter()
            .find(|r| matches!(r, Response::Ron))
            .or_else(|| r.iter().find(|r| matches!(r, Response::Pass)))
            .or_else(|| r.first())
            .cloned()
            .map(Choice::Response),
        LegalOptions::Idle | LegalOptions::Unknown => None,
    }
}
