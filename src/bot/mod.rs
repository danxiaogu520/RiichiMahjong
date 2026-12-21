//! Small synchronous policies for examples, tests and local games.
//! All inputs are already seat-filtered. Policies never submit or mutate the game.
use crate::core::{Action, Response};
use crate::engine::{Choice, LegalOptions, PlayerView};
use std::cmp::Reverse;

/// Pick one offered choice using a reproducible, local pseudo-random stream.
pub struct RandomBot(u64);
impl RandomBot {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }
    pub fn choose(&mut self, view: &PlayerView) -> Option<Choice> {
        let mut index = |n: usize| {
            // SplitMix64, for repeatable simulations only.
            self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^= z >> 31;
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
            let unseen = view.remaining_invisible()?;
            // Red and regular copies share a shape score but differ on ties.
            let mut scores = [None; 34];
            actions
                .iter()
                .filter_map(|action| {
                    let Action::Discard(tile) = action else {
                        return None;
                    };
                    let kind = tile.tile_type();
                    let score = match scores[kind.index()] {
                        Some(score) => score,
                        None => {
                            let child = analysis.after_discard(kind)?;
                            let score = (
                                child.shanten(),
                                Reverse(child.remaining_ukeire_count(&unseen)),
                            );
                            scores[kind.index()] = Some(score);
                            score
                        }
                    };
                    let key = (score, view.config.agari.aka_dora.is_aka(*tile));
                    Some((key, action))
                })
                .min_by_key(|(key, _)| *key)
                .map(|(_, a)| a)
        })
    }
}

fn simple<'a>(
    view: &'a PlayerView,
    discard: impl FnOnce(&'a [Action]) -> Option<&'a Action>,
) -> Option<Choice> {
    match &view.options {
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
